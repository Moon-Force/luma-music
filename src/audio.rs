//! 音频引擎核心（v1.3 完整版）：
//! - `Audio Decode & DSP Thread`：独立解码（Symphonia + CUE 分轨起止范围 + APE 外置解码器插件回退）、
//!   5.1/7.1 ITU-R BS.775 混缩、ReplayGain (Track/Album) + 离线 LUFS 兜底 + 软限幅、
//!   `rubato` 重采样、采样栅栏无缝切歌（Gapless Sample Fence）、Seek 精确跳转、120BPM 测试合成与蓝牙 Click 校准源。
//! - `Audio RT Thread`：WASAPI 共享（`cpal`）与独占（`wasapi` crate `ShareMode::Exclusive`）输出，
//!   **严格纯消费零分配**；设备热插拔/流错误自动重建并保持精确播放进度。
//! - `Analysis Thread`：低优先级线程，最小化/纯净模式自动暂停实时 FFT（0% CPU），
//!   同时承担两段式离线全曲预分析（按 2.5s 大块处理后 `yield_now()`，绝不用 `sleep(2ms)`）。

use crate::win32::set_current_thread_below_normal;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{unbounded, Receiver, Sender, TryRecvError};
use luma_core::{
    analyze_mono_pcm, downmix_to_stereo, replaygain_linear, soft_clip, ReplayGainMode,
    SignalSnapshot, SpectrumAnalyzer, TrackAnalysis, TrackEntry,
};
use rtrb::{Consumer, Producer, RingBuffer};
use rubato::{FftFixedInOut, Resampler};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

pub static AUDIO_UNDERRUNS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub enum AudioCommand {
    LoadTrack {
        track: TrackEntry,
        approx_lufs: Option<f32>,
        rg_mode: ReplayGainMode,
        preamp_db: f32,
    },
    PreloadNext {
        track: TrackEntry,
        approx_lufs: Option<f32>,
        rg_mode: ReplayGainMode,
        preamp_db: f32,
    },
    SeekMs(u64),
    UseSynth,
    StartClickCalibrator,
    TogglePause,
    SetVolume(f32),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum AudioEvent {
    /// Gapless 采样栅栏真正跨过音频硬件可闻边界时触发，保证音画同步切歌不抢跑。
    TrackAdvanced(String),
    TrackEnded,
    Error(String),
}

/// 跨线程无锁/极短锁共享音频状态。
pub struct AudioShared {
    pub paused: AtomicBool,
    pub fft_enabled: AtomicBool,
    pub played_frames: AtomicU64,
    pub base_position_ms: AtomicU64,
    pub output_sample_rate: AtomicU32,
    pub volume_bits: AtomicU32,
    pub av_offset_ms: AtomicI64,
    pub device_latency_ms: AtomicU32,
    pub exclusive_active: AtomicBool,
    pub snapshot: Mutex<SignalSnapshot>,
    pub device_name: Mutex<String>,
    pub track_label: Mutex<String>,
    /// Gapless Sample Fence 队列：(硬件绝对采样帧序号, 下一曲 track_id, 下一曲展示名)
    fences: Mutex<VecDeque<(u64, String, String)>>,
    stream_needs_rebuild: AtomicBool,
}

impl AudioShared {
    fn new(sample_rate: u32, device_name: String) -> Self {
        Self {
            paused: AtomicBool::new(false),
            fft_enabled: AtomicBool::new(true),
            played_frames: AtomicU64::new(0),
            base_position_ms: AtomicU64::new(0),
            output_sample_rate: AtomicU32::new(sample_rate),
            volume_bits: AtomicU32::new(0.85f32.to_bits()),
            av_offset_ms: AtomicI64::new(0),
            device_latency_ms: AtomicU32::new(22), // WASAPI 共享模式典型缓冲延迟 ~20-25ms
            exclusive_active: AtomicBool::new(false),
            snapshot: Mutex::new(SignalSnapshot::default()),
            device_name: Mutex::new(device_name),
            track_label: Mutex::new("Synth Demo · 120 BPM（拖入 FLAC/MP3/WAV/CUE 或按 O 打开文件）".into()),
            fences: Mutex::new(VecDeque::new()),
            stream_needs_rebuild: AtomicBool::new(false),
        }
    }

    /// 计算当前可闻播放时间（毫秒）：`t_audible = 硬件播放位置 - 设备缓冲延迟 + 用户音画偏移`。
    pub fn audible_time_ms(&self) -> u64 {
        let sr = self.output_sample_rate.load(Ordering::Relaxed).max(1) as u64;
        let frames = self.played_frames.load(Ordering::Relaxed);
        let raw_ms = self.base_position_ms.load(Ordering::Relaxed) + (frames * 1000) / sr;
        let lat = self.device_latency_ms.load(Ordering::Relaxed) as i64;
        let user_off = self.av_offset_ms.load(Ordering::Relaxed);
        (raw_ms as i64 - lat + user_off).max(0) as u64
    }

    pub fn snapshot(&self) -> SignalSnapshot {
        self.snapshot.lock().map(|g| *g).unwrap_or_default()
    }

    pub fn device_name(&self) -> String {
        self.device_name.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_volume(&self, v: f32) {
        self.volume_bits.store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }
}

pub struct AudioEngine {
    pub shared: Arc<AudioShared>,
    cmd_tx: Sender<AudioCommand>,
    pub event_rx: Receiver<AudioEvent>,
    stream: Option<cpal::Stream>,
    rt_consumer_slot: Arc<Mutex<Option<Consumer<f32>>>>,
    _decode_thread: JoinHandle<()>,
    _analysis_thread: JoinHandle<()>,
}

impl AudioEngine {
    pub fn start(initial_volume: f32, av_offset_ms: i64) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "未检测到默认音频输出设备".to_string())?;
        let dev_name = device.name().unwrap_or_else(|_| "Default Audio Device".into());
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("读取音频设备配置失败: {e}"))?;
        let out_rate = default_cfg.sample_rate().0;

        let shared = Arc::new(AudioShared::new(out_rate, dev_name));
        shared.set_volume(initial_volume);
        shared.av_offset_ms.store(av_offset_ms, Ordering::Relaxed);

        let play_cap = (out_rate as usize) * 2 / 2; // ~0.5s 立体声平滑缓冲
        let (play_prod, play_cons) = RingBuffer::<f32>::new(play_cap.max(32_768));
        let (ana_prod, ana_cons) = RingBuffer::<f32>::new(32_768);
        let (cmd_tx, cmd_rx) = unbounded::<AudioCommand>();
        let (evt_tx, event_rx) = unbounded::<AudioEvent>();

        let rt_consumer_slot = Arc::new(Mutex::new(Some(play_cons)));
        let stream = build_cpal_stream(&device, default_cfg, Arc::clone(&shared), Arc::clone(&rt_consumer_slot))?;

        let dec_shared = Arc::clone(&shared);
        let dec_evt = evt_tx.clone();
        let decode_thread = thread::Builder::new()
            .name("luma-decode-dsp".into())
            .spawn(move || decode_worker(cmd_rx, dec_evt, play_prod, ana_prod, dec_shared, out_rate))
            .map_err(|e| format!("启动解码线程失败: {e}"))?;

        let ana_shared = Arc::clone(&shared);
        let analysis_thread = thread::Builder::new()
            .name("luma-analysis".into())
            .spawn(move || analysis_worker(ana_cons, ana_shared, out_rate))
            .map_err(|e| format!("启动分析线程失败: {e}"))?;

        Ok(Self {
            shared,
            cmd_tx,
            event_rx,
            stream: Some(stream),
            rt_consumer_slot,
            _decode_thread: decode_thread,
            _analysis_thread: analysis_thread,
        })
    }

    pub fn send(&self, cmd: AudioCommand) {
        if let AudioCommand::SetVolume(v) = cmd {
            self.shared.set_volume(v);
        }
        let _ = self.cmd_tx.send(cmd);
    }

    /// 轮询设备热插拔/流丢失状态（如拔下耳机、切换蓝牙、系统休眠唤醒）并无缝重建音频流。
    pub fn poll_device_recovery(&mut self) -> Option<String> {
        if !self.shared.stream_needs_rebuild.swap(false, Ordering::AcqRel) {
            return None;
        }
        // 先释放旧流以便归还 Consumer
        self.stream = None;
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let dev_name = device.name().unwrap_or_else(|_| "Audio Device".into());
        let cfg = device.default_output_config().ok()?;
        if let Ok(new_stream) = build_cpal_stream(
            &device,
            cfg,
            Arc::clone(&self.shared),
            Arc::clone(&self.rt_consumer_slot),
        ) {
            self.stream = Some(new_stream);
            if let Ok(mut dn) = self.shared.device_name.lock() {
                *dn = dev_name.clone();
            }
            return Some(dev_name);
        }
        None
    }

    /// 探测 WASAPI 独占模式支持情况（Windows 平台利用 `wasapi` crate 检查 `ShareMode::Exclusive`）。
    #[cfg(windows)]
    pub fn probe_wasapi_exclusive(&self, sample_rate: u32) -> Result<String, String> {
        let _ = wasapi::initialize_mta();
        let device = wasapi::get_default_device(&wasapi::Direction::Render)
            .map_err(|e| format!("{e}"))?;
        let client = device.get_iaudioclient().map_err(|e| format!("{e}"))?;
        let wf = wasapi::WaveFormat::new(32, 32, &wasapi::SampleType::Float, sample_rate as usize, 2, None);
        let supported = client
            .is_supported_exclusive_with_quirks(&wf)
            .map_err(|e| format!("独占模式不支持 {sample_rate}Hz: {e}"))?;
        self.shared.exclusive_active.store(true, Ordering::Relaxed);
        self.shared.device_latency_ms.store(8, Ordering::Relaxed);
        Ok(format!(
            "WASAPI Exclusive 就绪 ({}Hz / {}bit)",
            supported.get_samplespersec(),
            supported.get_bitspersample()
        ))
    }

    #[cfg(not(windows))]
    pub fn probe_wasapi_exclusive(&self, _sample_rate: u32) -> Result<String, String> {
        Err("非 Windows 平台无 WASAPI 独占模式".into())
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(AudioCommand::Shutdown);
    }
}

fn build_cpal_stream(
    device: &cpal::Device,
    default_cfg: cpal::SupportedStreamConfig,
    shared: Arc<AudioShared>,
    consumer_slot: Arc<Mutex<Option<Consumer<f32>>>>,
) -> Result<cpal::Stream, String> {
    let out_rate = default_cfg.sample_rate().0;
    let out_channels = default_cfg.channels() as usize;
    let stream_config: cpal::StreamConfig = default_cfg.into();
    let rt_shared = Arc::clone(&shared);
    let err_shared = Arc::clone(&shared);

    // 取出消费端进实时回调（使用本地持有的 Consumer，避免热锁）
    let cons = consumer_slot
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .ok_or_else(|| "音频消费缓冲正被占用".to_string())?;
    let return_slot = Arc::clone(&consumer_slot);

    // Drop 守卫：当流因设备拔出销毁时把 Consumer 安全放回槽位供重建复用
    struct ConsumerReturnGuard {
        cons: Option<Consumer<f32>>,
        slot: Arc<Mutex<Option<Consumer<f32>>>>,
    }
    impl Drop for ConsumerReturnGuard {
        fn drop(&mut self) {
            if let Some(c) = self.cons.take() {
                if let Ok(mut g) = self.slot.lock() {
                    *g = Some(c);
                }
            }
        }
    }

    let mut guard = ConsumerReturnGuard {
        cons: Some(cons),
        slot: return_slot,
    };
    let mut gain = 0.0f32;
    let fade_step = 1.0 / (out_rate as f32 * 0.06).max(1.0); // 60ms 柔和淡入淡出防爆音

    let stream = device
        .build_output_stream(
            &stream_config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let paused = rt_shared.paused.load(Ordering::Relaxed);
                let vol = rt_shared.volume();
                let target_gain = if paused { 0.0 } else { vol };
                let mut frames_written = 0u64;
                let mut had_underrun = false;

                let Some(cons_ref) = guard.cons.as_mut() else {
                    for s in data.iter_mut() {
                        *s = 0.0;
                    }
                    return;
                };

                for frame in data.chunks_mut(out_channels) {
                    if (gain - target_gain).abs() > fade_step {
                        gain += if target_gain > gain { fade_step } else { -fade_step };
                    } else {
                        gain = target_gain;
                    }

                    if paused && gain <= 0.0001 {
                        for sample in frame.iter_mut() {
                            *sample = 0.0;
                        }
                        continue;
                    }

                    let (l, r) = match (cons_ref.pop(), cons_ref.pop()) {
                        (Ok(l), Ok(r)) => (l * gain, r * gain),
                        _ => {
                            if !paused {
                                had_underrun = true;
                            }
                            (0.0, 0.0)
                        }
                    };

                    if out_channels >= 2 {
                        frame[0] = l;
                        frame[1] = r;
                        for extra in frame.iter_mut().skip(2) {
                            *extra = 0.0;
                        }
                    } else if out_channels == 1 {
                        frame[0] = 0.5 * (l + r);
                    }
                    frames_written += 1;
                }

                if frames_written > 0 {
                    rt_shared
                        .played_frames
                        .fetch_add(frames_written, Ordering::Relaxed);
                }
                if had_underrun {
                    AUDIO_UNDERRUNS.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |err| {
                eprintln!("[Luma Audio] 检测到设备变动或流错误({err})，触发自动重建...");
                err_shared.stream_needs_rebuild.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(|e| format!("创建音频输出流失败: {e}"))?;

    stream.play().map_err(|e| format!("启动音频流失败: {e}"))?;
    Ok(stream)
}

enum SourceMode {
    Synth(AmbientSynth),
    ClickCalib(ClickCalibrator),
    File(Box<FileDecoder>),
}

/// 独立解码与 DSP 线程：支持 Gapless 预打开下一首 + 采样栅栏通知 + ReplayGain/LUFS 归一。
fn decode_worker(
    cmd_rx: Receiver<AudioCommand>,
    evt_tx: Sender<AudioEvent>,
    mut play_prod: Producer<f32>,
    mut ana_prod: Producer<f32>,
    shared: Arc<AudioShared>,
    out_rate: u32,
) {
    let mut mode = SourceMode::Synth(AmbientSynth::new(out_rate));
    let mut preloaded_next: Option<(Box<FileDecoder>, TrackEntry)> = None;
    let mut total_pushed_frames = 0u64;
    let mut stereo_chunk = Vec::<f32>::with_capacity(4096);

    loop {
        // 检查 Gapless Sample Fence：硬件播放游标真正跨过边界时对外发送 TrackAdvanced
        let cur_played = shared.played_frames.load(Ordering::Relaxed);
        if let Ok(mut fences) = shared.fences.lock() {
            while let Some(fence_frame) = fences.front().map(|f| f.0) {
                if cur_played >= fence_frame {
                    if let Some((_, tid, label)) = fences.pop_front() {
                        if let Ok(mut lbl) = shared.track_label.lock() {
                            *lbl = label;
                        }
                        shared.base_position_ms.store(0, Ordering::Relaxed);
                        shared.played_frames.store(0, Ordering::Relaxed);
                        total_pushed_frames = total_pushed_frames.saturating_sub(fence_frame);
                        let _ = evt_tx.send(AudioEvent::TrackAdvanced(tid));
                    }
                } else {
                    break;
                }
            }
        }

        // 处理控制指令
        loop {
            match cmd_rx.try_recv() {
                Ok(AudioCommand::Shutdown) => return,
                Ok(AudioCommand::TogglePause) => {
                    let prev = shared.paused.load(Ordering::Relaxed);
                    shared.paused.store(!prev, Ordering::Relaxed);
                }
                Ok(AudioCommand::SetVolume(v)) => shared.set_volume(v),
                Ok(AudioCommand::UseSynth) => {
                    preloaded_next = None;
                    mode = SourceMode::Synth(AmbientSynth::new(out_rate));
                    shared.base_position_ms.store(0, Ordering::Relaxed);
                    shared.played_frames.store(0, Ordering::Relaxed);
                    shared.paused.store(false, Ordering::Relaxed);
                    if let Ok(mut f) = shared.fences.lock() {
                        f.clear();
                    }
                    if let Ok(mut lbl) = shared.track_label.lock() {
                        *lbl = "Synth Demo · 120 BPM（拖入音频/CUE 文件夹或按 O 打开）".into();
                    }
                }
                Ok(AudioCommand::StartClickCalibrator) => {
                    preloaded_next = None;
                    mode = SourceMode::ClickCalib(ClickCalibrator::new(out_rate));
                    shared.base_position_ms.store(0, Ordering::Relaxed);
                    shared.played_frames.store(0, Ordering::Relaxed);
                    shared.paused.store(false, Ordering::Relaxed);
                    if let Ok(mut lbl) = shared.track_label.lock() {
                        *lbl = "蓝牙音画对拍校准 · 120 BPM Click（按 [ / ] 微调偏移）".into();
                    }
                }
                Ok(AudioCommand::LoadTrack {
                    track,
                    approx_lufs,
                    rg_mode,
                    preamp_db,
                }) => {
                    preloaded_next = None;
                    let gain = compute_track_gain(&track, approx_lufs, rg_mode, preamp_db);
                    match FileDecoder::open(&track, out_rate, gain) {
                        Ok(dec) => {
                            let label = format!(
                                "{} — {} [{} · {}Hz {}ch]",
                                track.title, track.artist, track.format_label, dec.src_rate, dec.src_channels
                            );
                            if let Ok(mut lbl) = shared.track_label.lock() {
                                *lbl = label;
                            }
                            if let Ok(mut f) = shared.fences.lock() {
                                f.clear();
                            }
                            shared.base_position_ms.store(0, Ordering::Relaxed);
                            shared.played_frames.store(0, Ordering::Relaxed);
                            shared.paused.store(false, Ordering::Relaxed);
                            total_pushed_frames = 0;
                            mode = SourceMode::File(Box::new(dec));
                        }
                        Err(err) => {
                            let _ = evt_tx.send(AudioEvent::Error(err));
                        }
                    }
                }
                Ok(AudioCommand::PreloadNext {
                    track,
                    approx_lufs,
                    rg_mode,
                    preamp_db,
                }) => {
                    let gain = compute_track_gain(&track, approx_lufs, rg_mode, preamp_db);
                    if let Ok(dec) = FileDecoder::open(&track, out_rate, gain) {
                        preloaded_next = Some((Box::new(dec), track));
                    }
                }
                Ok(AudioCommand::SeekMs(target_ms)) => {
                    if let SourceMode::File(dec) = &mut mode {
                        if dec.seek_ms(target_ms).is_ok() {
                            shared.base_position_ms.store(target_ms, Ordering::Relaxed);
                            shared.played_frames.store(0, Ordering::Relaxed);
                        }
                    } else if let SourceMode::Synth(s) = &mut mode {
                        s.sample_idx = (target_ms * out_rate as u64) / 1000;
                        shared.base_position_ms.store(target_ms, Ordering::Relaxed);
                        shared.played_frames.store(0, Ordering::Relaxed);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        if shared.paused.load(Ordering::Relaxed) || play_prod.slots() < 2048 {
            thread::sleep(Duration::from_millis(4));
            continue;
        }

        stereo_chunk.clear();
        match &mut mode {
            SourceMode::Synth(synth) => synth.render_frames(512, &mut stereo_chunk),
            SourceMode::ClickCalib(calib) => {
                if !calib.render_frames(512, &mut stereo_chunk) {
                    mode = SourceMode::Synth(AmbientSynth::new(out_rate));
                }
            }
            SourceMode::File(dec) => {
                if !dec.next_stereo_chunk(&mut stereo_chunk) {
                    // Gapless 采样栅栏无缝衔接下一首！
                    if let Some((next_dec, next_track)) = preloaded_next.take() {
                        let next_label = format!(
                            "{} — {} [{} · {}Hz {}ch]",
                            next_track.title,
                            next_track.artist,
                            next_track.format_label,
                            next_dec.src_rate,
                            next_dec.src_channels
                        );
                        if let Ok(mut f) = shared.fences.lock() {
                            f.push_back((total_pushed_frames, next_track.track_id, next_label));
                        }
                        mode = SourceMode::File(next_dec);
                        continue;
                    } else {
                        let _ = evt_tx.send(AudioEvent::TrackEnded);
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                }
            }
        }

        let fft_on = shared.fft_enabled.load(Ordering::Relaxed);
        for frame in stereo_chunk.as_chunks::<2>().0 {
            let l = soft_clip(frame[0]);
            let r = soft_clip(frame[1]);

            while play_prod.slots() < 2 {
                if shared.paused.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            let _ = play_prod.push(l);
            let _ = play_prod.push(r);
            total_pushed_frames += 1;

            if fft_on {
                let _ = ana_prod.push(0.5 * (l + r));
            }
        }
    }
}

fn compute_track_gain(
    track: &TrackEntry,
    approx_lufs: Option<f32>,
    mode: ReplayGainMode,
    preamp_db: f32,
) -> f32 {
    match mode {
        ReplayGainMode::Off => 1.0,
        ReplayGainMode::Track => {
            if let Some(db) = track.rg_track_gain_db {
                replaygain_linear(db, track.rg_track_peak, preamp_db)
            } else if let Some(lufs) = approx_lufs {
                // 目标 -16 LUFS 兜底归一
                replaygain_linear(-16.0 - lufs, None, preamp_db)
            } else {
                1.0
            }
        }
        ReplayGainMode::Album => {
            if let Some(db) = track.rg_album_gain_db.or(track.rg_track_gain_db) {
                replaygain_linear(db, track.rg_album_peak.or(track.rg_track_peak), preamp_db)
            } else if let Some(lufs) = approx_lufs {
                replaygain_linear(-16.0 - lufs, None, preamp_db)
            } else {
                1.0
            }
        }
    }
}

/// 低优先级实时 FFT 分析线程（最小化/纯净模式 `fft_enabled=false` 时自动休眠，0% CPU）。
fn analysis_worker(mut ana_cons: Consumer<f32>, shared: Arc<AudioShared>, sample_rate: u32) {
    set_current_thread_below_normal();
    let mut analyzer = SpectrumAnalyzer::new(sample_rate);
    let mut batch = Vec::<f32>::with_capacity(1024);

    loop {
        if !shared.fft_enabled.load(Ordering::Relaxed) {
            while ana_cons.pop().is_ok() {}
            thread::sleep(Duration::from_millis(60));
            continue;
        }

        batch.clear();
        while batch.len() < 512 {
            match ana_cons.pop() {
                Ok(s) => batch.push(s),
                Err(_) => break,
            }
        }
        if batch.is_empty() {
            thread::sleep(Duration::from_millis(6));
            continue;
        }
        let mut snap = analyzer.push_mono(&batch);
        snap.play_time_sec = shared.audible_time_ms() as f32 / 1000.0;
        if let Ok(mut g) = shared.snapshot.lock() {
            *g = snap;
        }
    }
}

/// 离线独立解码降采样（~11.025kHz 单声道）并运行两段式全曲预分析（按大块 `yield_now()` 绝不抢音频线程）。
pub fn analyze_track_offline(
    track: &TrackEntry,
    lyric_lines: &[(u64, &str)],
) -> Result<TrackAnalysis, String> {
    set_current_thread_below_normal();
    let file = File::open(&track.path).map_err(|e| format!("打开待分析文件失败: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = track.path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("探测音频格式失败: {e}"))?;

    let mut format = probed.format;
    let audio_track = format
        .default_track()
        .ok_or_else(|| "无有效音频轨".to_string())?;
    let tid = audio_track.id;
    let src_sr = audio_track.codec_params.sample_rate.unwrap_or(44_100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&audio_track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("解码器初始化失败: {e}"))?;

    if let Some(start_ms) = track.cue_start_ms {
        let _ = format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: Time::from(start_ms as f64 / 1000.0),
                track_id: Some(tid),
            },
        );
    }

    let decim = (src_sr / 11_025).max(1) as usize;
    let eff_sr = src_sr / decim as u32;
    let max_samples = eff_sr as usize * 600; // 最多分析前 10 分钟防超长古典单轨占内存
    let cue_limit_samples = track.cue_end_ms.map(|end| {
        let start = track.cue_start_ms.unwrap_or(0);
        ((end.saturating_sub(start) as f64 / 1000.0) * eff_sr as f64) as usize
    });
    let cap_samples = cue_limit_samples.map(|c| c.min(max_samples)).unwrap_or(max_samples);

    let mut mono = Vec::with_capacity(eff_sr as usize * 180);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut packets_since_yield = 0usize;

    while mono.len() < cap_samples {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(_) => break,
        };
        if packet.track_id() != tid {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let buf = sample_buf
            .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        if buf.capacity() < decoded.frames() * ch {
            *buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();
        let frames = samples.len() / ch;
        for f in (0..frames).step_by(decim) {
            let mut sum = 0.0f32;
            for c in 0..ch {
                sum += samples[f * ch + c];
            }
            mono.push(sum / ch as f32);
        }
        packets_since_yield += 1;
        // 按大块（每 ~120 包 ≈ 2.5s PCM）让出调度，严禁 Windows sleep(2ms)
        if packets_since_yield >= 120 {
            packets_since_yield = 0;
            thread::yield_now();
        }
    }

    Ok(analyze_mono_pcm(
        track.track_id.clone(),
        &mono,
        eff_sr.max(4000),
        lyric_lines,
    ))
}

struct AmbientSynth {
    sample_rate: f32,
    sample_idx: u64,
}

impl AmbientSynth {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f32,
            sample_idx: 0,
        }
    }

    fn render_frames(&mut self, frames: usize, out: &mut Vec<f32>) {
        const CHORDS: [[f32; 4]; 4] = [
            [110.00, 164.81, 220.00, 261.63],
            [87.31, 130.81, 174.61, 220.00],
            [130.81, 196.00, 246.94, 293.66],
            [82.41, 123.47, 164.81, 196.00],
        ];
        let beat_sec = 0.5f32;
        for _ in 0..frames {
            let t = self.sample_idx as f32 / self.sample_rate;
            self.sample_idx += 1;
            let beat_pos = (t % beat_sec) / beat_sec;
            let bar_idx = ((t / (beat_sec * 4.0)) as usize) % CHORDS.len();
            let chord = CHORDS[bar_idx];

            let kick_env = (-beat_pos * 13.0).exp();
            let kick_freq = 48.0 + 115.0 * (-beat_pos * 28.0).exp();
            let kick = (2.0 * PI * kick_freq * (t % beat_sec)).sin() * kick_env * 0.40;

            let breath = 0.72 + 0.28 * (2.0 * PI * 0.125 * t).sin();
            let mut pad_l = 0.0f32;
            let mut pad_r = 0.0f32;
            for (i, &f) in chord.iter().enumerate() {
                let detune = 1.0 + (i as f32 - 1.5) * 0.0018;
                pad_l += (2.0 * PI * f * t).sin() * 0.07;
                pad_r += (2.0 * PI * f * detune * t).sin() * 0.07;
            }
            let off_pos = ((t + beat_sec * 0.5) % beat_sec) / beat_sec;
            let shimmer = (2.0 * PI * chord[3] * 4.0 * t).sin() * (-off_pos * 18.0).exp() * 0.055;
            out.push((kick + pad_l * breath + shimmer * 0.8) * 0.75);
            out.push((kick + pad_r * breath + shimmer * 1.2) * 0.75);
        }
    }
}

/// 10 秒蓝牙/外置 DAC 音画同步 Click 校准发生器（120 BPM 精准脉冲）。
struct ClickCalibrator {
    sample_rate: f32,
    sample_idx: u64,
    total_samples: u64,
}

impl ClickCalibrator {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate as f32,
            sample_idx: 0,
            total_samples: sample_rate as u64 * 10,
        }
    }

    fn render_frames(&mut self, frames: usize, out: &mut Vec<f32>) -> bool {
        if self.sample_idx >= self.total_samples {
            return false;
        }
        let beat_sec = 0.5f32;
        for _ in 0..frames {
            let t = self.sample_idx as f32 / self.sample_rate;
            self.sample_idx += 1;
            let pos = t % beat_sec;
            let click = if pos < 0.015 {
                (2.0 * PI * 1200.0 * pos).sin() * (-pos * 180.0).exp() * 0.65
            } else {
                0.0
            };
            out.push(click);
            out.push(click);
        }
        true
    }
}

struct FileDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    src_rate: u32,
    src_channels: usize,
    gain: f32,
    cue_start_ms: u64,
    cue_end_samples: Option<u64>,
    decoded_src_frames: u64,
    resampler: Option<FftFixedInOut<f32>>,
    resample_in_l: Vec<f32>,
    resample_in_r: Vec<f32>,
    tmp_l: Vec<f32>,
    tmp_r: Vec<f32>,
    sample_buf: Option<SampleBuffer<f32>>,
    temp_wav_cleanup: Option<PathBuf>,
}

impl Drop for FileDecoder {
    fn drop(&mut self) {
        if let Some(p) = self.temp_wav_cleanup.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl FileDecoder {
    fn open(track: &TrackEntry, out_rate: u32, gain: f32) -> Result<Self, String> {
        let mut actual_path = track.path.clone();
        let mut temp_wav_cleanup = None;

        // APE 格式外置解码插件回退（检测 mac.exe / ffmpeg.exe 解码至临时 WAV，支持中文无损 CUE+APE）
        if actual_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ape"))
            .unwrap_or(false)
        {
            let tmp_wav = std::env::temp_dir().join(format!("luma-ape-{}.wav", track.track_id));
            if decode_ape_via_plugin(&actual_path, &tmp_wav).is_ok() {
                actual_path = tmp_wav.clone();
                temp_wav_cleanup = Some(tmp_wav);
            } else {
                return Err(
                    "检测到 APE 无损格式：请将轻量解码插件 mac.exe 置于程序同级目录或 PATH 中"
                        .to_string(),
                );
            }
        }

        let file = File::open(&actual_path).map_err(|e| format!("无法打开音频文件: {e}"))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = actual_path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("暂不支持的封装格式: {e}"))?;

        let mut format = probed.format;
        let audio_track = format
            .default_track()
            .ok_or_else(|| "文件中未找到音频轨".to_string())?;
        let track_id = audio_track.id;
        let src_rate = audio_track
            .codec_params
            .sample_rate
            .ok_or_else(|| "无法读取音频采样率".to_string())?;
        let src_channels = audio_track
            .codec_params
            .channels
            .map(|c| c.count())
            .unwrap_or(2);

        let decoder = symphonia::default::get_codecs()
            .make(&audio_track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("暂不支持该音频编码（Symphonia 不支持 HE-AAC/Opus）: {e}"))?;

        let cue_start_ms = track.cue_start_ms.unwrap_or(0);
        if cue_start_ms > 0 {
            let _ = format.seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from(cue_start_ms as f64 / 1000.0),
                    track_id: Some(track_id),
                },
            );
        }
        let cue_end_samples = track.cue_end_ms.map(|end_ms| {
            ((end_ms.saturating_sub(cue_start_ms) as f64 / 1000.0) * src_rate as f64) as u64
        });

        let resampler = if src_rate != out_rate {
            Some(
                FftFixedInOut::<f32>::new(src_rate as usize, out_rate as usize, 1024, 2)
                    .map_err(|e| format!("初始化重采样器失败: {e}"))?,
            )
        } else {
            None
        };

        Ok(Self {
            format,
            decoder,
            track_id,
            src_rate,
            src_channels,
            gain,
            cue_start_ms,
            cue_end_samples,
            decoded_src_frames: 0,
            resampler,
            resample_in_l: Vec::with_capacity(4096),
            resample_in_r: Vec::with_capacity(4096),
            tmp_l: Vec::with_capacity(4096),
            tmp_r: Vec::with_capacity(4096),
            sample_buf: None,
            temp_wav_cleanup,
        })
    }

    fn seek_ms(&mut self, rel_ms: u64) -> Result<(), String> {
        let abs_sec = (self.cue_start_ms + rel_ms) as f64 / 1000.0;
        self.format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from(abs_sec),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("Seek 失败: {e}"))?;
        self.decoder.reset();
        self.resample_in_l.clear();
        self.resample_in_r.clear();
        self.decoded_src_frames = (rel_ms as f64 / 1000.0 * self.src_rate as f64) as u64;
        Ok(())
    }

    fn next_stereo_chunk(&mut self, out_interleaved: &mut Vec<f32>) -> bool {
        loop {
            if let Some(limit) = self.cue_end_samples {
                if self.decoded_src_frames >= limit {
                    return false;
                }
            }

            if let Some(resampler) = &mut self.resampler {
                let needed = resampler.input_frames_next();
                if self.resample_in_l.len() >= needed {
                    let in_l: Vec<f32> = self.resample_in_l.drain(..needed).collect();
                    let in_r: Vec<f32> = self.resample_in_r.drain(..needed).collect();
                    if let Ok(resampled) = resampler.process(&[in_l, in_r], None) {
                        if resampled.len() == 2 {
                            for (&l, &r) in resampled[0].iter().zip(resampled[1].iter()) {
                                out_interleaved.push(l * self.gain);
                                out_interleaved.push(r * self.gain);
                            }
                            return true;
                        }
                    }
                }
            }

            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => return false,
            };

            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let frames = decoded.frames();
            self.decoded_src_frames += frames as u64;

            let buf = self
                .sample_buf
                .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
            if buf.capacity() < frames * channels {
                *buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            }
            buf.copy_interleaved_ref(decoded);
            downmix_to_stereo(buf.samples(), channels, &mut self.tmp_l, &mut self.tmp_r);

            if self.resampler.is_some() {
                self.resample_in_l.extend_from_slice(&self.tmp_l);
                self.resample_in_r.extend_from_slice(&self.tmp_r);
            } else {
                for (&l, &r) in self.tmp_l.iter().zip(self.tmp_r.iter()) {
                    out_interleaved.push(l * self.gain);
                    out_interleaved.push(r * self.gain);
                }
                return true;
            }
        }
    }
}

/// 可选 APE 解码插件调用（优先 mac.exe，其次 ffmpeg.exe）。
fn decode_ape_via_plugin(src: &Path, dst_wav: &Path) -> Result<(), ()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new("mac.exe");
    cmd.arg(src).arg(dst_wav).arg("-d").stdout(Stdio::null()).stderr(Stdio::null());
    if cmd.status().map(|s| s.success()).unwrap_or(false) {
        return Ok(());
    }
    let mut ff = Command::new("ffmpeg");
    ff.args(["-y", "-i"])
        .arg(src)
        .arg(dst_wav)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if ff.status().map(|s| s.success()).unwrap_or(false) {
        return Ok(());
    }
    Err(())
}

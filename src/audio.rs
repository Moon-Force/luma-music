//! 音频核心管线（M0 Spike）：
//! - `Audio Decode & DSP Thread`：独立解码线程（Symphonia 解码 / 内置 120BPM 合成测试源、5.1/7.1 混缩、
//!   `rubato` 采样率转换、软限幅），通过双路无锁 `rtrb` 分别喂给音频 RT 回调与分析线程。
//! - `Audio RT Thread`：WASAPI 回调线程，**严格纯消费零分配**，只做从 `rtrb` 拷贝 PCM + 淡入淡出音量包络。
//! - `Analysis Thread`：低优先级线程，运行 2048 点 Hann 窗 FFT 更新原子/无锁特征快照。

use crate::telemetry::{set_current_thread_below_normal, AUDIO_UNDERRUNS};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use luma_core::{downmix_to_stereo, soft_clip, SignalSnapshot, SpectrumAnalyzer};
use rtrb::{Consumer, Producer, RingBuffer};
use rubato::{FftFixedInOut, Resampler};
use std::f32::consts::PI;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub enum AudioCommand {
    LoadFile(PathBuf),
    UseSynth,
    TogglePause,
    Shutdown,
}

/// 跨线程只读共享状态（原子/极短锁）。
pub struct AudioShared {
    pub paused: AtomicBool,
    /// 已送到硬件播放的立体声帧计数（用于推算播放时钟）。
    pub played_frames: AtomicU64,
    pub output_sample_rate: AtomicU32,
    pub snapshot: Mutex<SignalSnapshot>,
    pub track_label: Mutex<String>,
}

impl AudioShared {
    fn new(sample_rate: u32) -> Self {
        Self {
            paused: AtomicBool::new(false),
            played_frames: AtomicU64::new(0),
            output_sample_rate: AtomicU32::new(sample_rate),
            snapshot: Mutex::new(SignalSnapshot::default()),
            track_label: Mutex::new("Synth Demo (120 BPM · 拖入 FLAC/MP3/WAV 播放)".to_string()),
        }
    }

    pub fn snapshot(&self) -> SignalSnapshot {
        self.snapshot.lock().map(|g| *g).unwrap_or_default()
    }

    pub fn track_label(&self) -> String {
        self.track_label
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

pub struct AudioEngine {
    pub shared: Arc<AudioShared>,
    cmd_tx: Sender<AudioCommand>,
    _stream: cpal::Stream,
    _decode_thread: JoinHandle<()>,
    _analysis_thread: JoinHandle<()>,
}

impl AudioEngine {
    pub fn start(initial_file: Option<PathBuf>) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "未检测到默认音频输出设备".to_string())?;
        let default_cfg = device
            .default_output_config()
            .map_err(|e| format!("读取默认音频配置失败: {e}"))?;

        let out_rate = default_cfg.sample_rate().0;
        let out_channels = default_cfg.channels() as usize;
        let shared = Arc::new(AudioShared::new(out_rate));

        // 播放主环形缓冲（约 0.35s 立体声 f32 PCM，独立解码线程写 -> Audio RT 回调读）
        let play_cap = (out_rate as usize) * 2 / 3;
        let (play_prod, play_cons) = RingBuffer::<f32>::new(play_cap.max(16_384));

        // 实时分析侧录环形缓冲（单声道 f32，解码线程写 -> Analysis 线程读）
        let (ana_prod, ana_cons) = RingBuffer::<f32>::new(32_768);

        let (cmd_tx, cmd_rx) = mpsc::channel::<AudioCommand>();
        if let Some(path) = initial_file {
            let _ = cmd_tx.send(AudioCommand::LoadFile(path));
        }

        // 启动独立解码与重采样线程
        let decode_shared = Arc::clone(&shared);
        let decode_thread = thread::Builder::new()
            .name("luma-decode-dsp".to_string())
            .spawn(move || decode_worker(cmd_rx, play_prod, ana_prod, decode_shared, out_rate))
            .map_err(|e| format!("启动解码线程失败: {e}"))?;

        // 启动低优先级实时 FFT 分析线程
        let ana_shared = Arc::clone(&shared);
        let analysis_thread = thread::Builder::new()
            .name("luma-analysis".to_string())
            .spawn(move || analysis_worker(ana_cons, ana_shared, out_rate))
            .map_err(|e| format!("启动分析线程失败: {e}"))?;

        // 构建 WASAPI 音频回调流（纯消费、零分配、零锁、零 I/O）
        let stream_config: cpal::StreamConfig = default_cfg.into();
        let rt_shared = Arc::clone(&shared);
        let mut cons = play_cons;
        let mut gain = 1.0f32;
        let fade_step = 1.0 / (out_rate as f32 * 0.04).max(1.0); // 40ms 淡入淡出防爆音

        let stream = device
            .build_output_stream(
                &stream_config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    let paused = rt_shared.paused.load(Ordering::Relaxed);
                    let target_gain = if paused { 0.0 } else { 1.0 };
                    let mut frames_written = 0u64;
                    let mut had_underrun = false;

                    for frame in data.chunks_mut(out_channels) {
                        if (gain - target_gain).abs() > fade_step {
                            gain += if target_gain > gain {
                                fade_step
                            } else {
                                -fade_step
                            };
                        } else {
                            gain = target_gain;
                        }

                        if paused && gain <= 0.0001 {
                            for sample in frame.iter_mut() {
                                *sample = 0.0;
                            }
                            continue;
                        }

                        let (l, r) = match (cons.pop(), cons.pop()) {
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
                |err| {
                    eprintln!("[Luma Audio] 音频流错误: {err}");
                },
                None,
            )
            .map_err(|e| format!("创建音频输出流失败: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("启动音频输出流失败: {e}"))?;

        Ok(Self {
            shared,
            cmd_tx,
            _stream: stream,
            _decode_thread: decode_thread,
            _analysis_thread: analysis_thread,
        })
    }

    pub fn load_file(&self, path: PathBuf) {
        let _ = self.cmd_tx.send(AudioCommand::LoadFile(path));
    }

    pub fn use_synth(&self) {
        let _ = self.cmd_tx.send(AudioCommand::UseSynth);
    }

    pub fn toggle_pause(&self) {
        let _ = self.cmd_tx.send(AudioCommand::TogglePause);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(AudioCommand::Shutdown);
    }
}

enum SourceMode {
    Synth(AmbientSynth),
    File(Box<FileDecoder>),
}

/// 独立解码与 DSP 重采样线程：永不进音频 RT 回调。
fn decode_worker(
    cmd_rx: Receiver<AudioCommand>,
    mut play_prod: Producer<f32>,
    mut ana_prod: Producer<f32>,
    shared: Arc<AudioShared>,
    out_rate: u32,
) {
    let mut mode = SourceMode::Synth(AmbientSynth::new(out_rate));
    let mut stereo_chunk = Vec::<f32>::with_capacity(2048);

    loop {
        // 先处理所有挂起控制命令
        loop {
            match cmd_rx.try_recv() {
                Ok(AudioCommand::Shutdown) => return,
                Ok(AudioCommand::TogglePause) => {
                    let prev = shared.paused.load(Ordering::Relaxed);
                    shared.paused.store(!prev, Ordering::Relaxed);
                }
                Ok(AudioCommand::UseSynth) => {
                    mode = SourceMode::Synth(AmbientSynth::new(out_rate));
                    shared.played_frames.store(0, Ordering::Relaxed);
                    shared.paused.store(false, Ordering::Relaxed);
                    if let Ok(mut lbl) = shared.track_label.lock() {
                        *lbl = "Synth Demo (120 BPM · 拖入 FLAC/MP3/WAV 播放)".to_string();
                    }
                }
                Ok(AudioCommand::LoadFile(path)) => match FileDecoder::open(&path, out_rate) {
                    Ok(dec) => {
                        let name = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("Unknown Track");
                        let label = format!(
                            "{name} ({}Hz {}ch -> {}Hz)",
                            dec.src_rate, dec.src_channels, out_rate
                        );
                        if let Ok(mut lbl) = shared.track_label.lock() {
                            *lbl = label;
                        }
                        shared.played_frames.store(0, Ordering::Relaxed);
                        shared.paused.store(false, Ordering::Relaxed);
                        mode = SourceMode::File(Box::new(dec));
                    }
                    Err(err) => {
                        eprintln!("[Luma Decode] 打开文件失败: {err}");
                        if let Ok(mut lbl) = shared.track_label.lock() {
                            *lbl = format!("打开失败: {err}");
                        }
                    }
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }

        // 若播放缓冲已较满或暂停中，短暂让出 CPU
        if shared.paused.load(Ordering::Relaxed) || play_prod.slots() < 2048 {
            thread::sleep(Duration::from_millis(4));
            continue;
        }

        stereo_chunk.clear();
        match &mut mode {
            SourceMode::Synth(synth) => synth.render_frames(512, &mut stereo_chunk),
            SourceMode::File(dec) => {
                if !dec.next_stereo_chunk(&mut stereo_chunk) {
                    // 播完后循环重播同一曲目（M0 验证便利性）
                    let path = dec.path.clone();
                    match FileDecoder::open(&path, out_rate) {
                        Ok(reopened) => {
                            shared.played_frames.store(0, Ordering::Relaxed);
                            **dec = reopened;
                        }
                        Err(_) => {
                            mode = SourceMode::Synth(AmbientSynth::new(out_rate));
                        }
                    }
                    continue;
                }
            }
        }

        // 写入播放环形缓冲，同时向分析环形缓冲侧录单声道
        for frame in stereo_chunk.as_chunks::<2>().0 {
            let l = soft_clip(frame[0]);
            let r = soft_clip(frame[1]);

            // 等待播放缓冲腾出空间（避免丢帧）
            while play_prod.slots() < 2 {
                if shared.paused.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
            let _ = play_prod.push(l);
            let _ = play_prod.push(r);

            // 分析缓冲满时直接丢弃旧样本不阻塞播放
            let _ = ana_prod.push(0.5 * (l + r));
        }
    }
}

/// 低优先级 FFT 分析线程，不抢占音频回调。
fn analysis_worker(mut ana_cons: Consumer<f32>, shared: Arc<AudioShared>, sample_rate: u32) {
    set_current_thread_below_normal();
    let mut analyzer = SpectrumAnalyzer::new(sample_rate);
    let mut batch = Vec::<f32>::with_capacity(1024);

    loop {
        batch.clear();
        while batch.len() < 512 {
            match ana_cons.pop() {
                Ok(s) => batch.push(s),
                Err(_) => break,
            }
        }

        if batch.is_empty() {
            thread::sleep(Duration::from_millis(5));
            continue;
        }

        let mut snap = analyzer.push_mono(&batch);
        let sr = shared.output_sample_rate.load(Ordering::Relaxed).max(1) as f32;
        snap.play_time_sec = shared.played_frames.load(Ordering::Relaxed) as f32 / sr;
        if let Ok(mut guard) = shared.snapshot.lock() {
            *guard = snap;
        }
    }
}

/// 内置 120 BPM 氛围和弦 + 清晰低频底鼓测试源（无音频文件时开箱即可验证音画同步与节拍律动）。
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

    fn render_frames(&mut self, frames: usize, out_interleaved: &mut Vec<f32>) {
        // A minor 氛围进行：Am9 -> Fmaj7 -> Cmaj9 -> Em7（每 4 拍 / 2 秒换和弦）
        const CHORDS: [[f32; 4]; 4] = [
            [110.00, 164.81, 220.00, 261.63],
            [87.31, 130.81, 174.61, 220.00],
            [130.81, 196.00, 246.94, 293.66],
            [82.41, 123.47, 164.81, 196.00],
        ];
        let beat_sec = 0.5f32; // 120 BPM

        for _ in 0..frames {
            let t = self.sample_idx as f32 / self.sample_rate;
            self.sample_idx += 1;

            let beat_pos = (t % beat_sec) / beat_sec;
            let bar_idx = ((t / (beat_sec * 4.0)) as usize) % CHORDS.len();
            let chord = CHORDS[bar_idx];

            // 柔和正弦底鼓（带轻微高频 click 便于测音画对拍）
            let kick_env = (-beat_pos * 13.0).exp();
            let kick_freq = 48.0 + 115.0 * (-beat_pos * 28.0).exp();
            let kick = (2.0 * PI * kick_freq * (t % beat_sec)).sin() * kick_env * 0.42;

            // 氛围柔音 Pad（轻微左右失谐营造空间感）
            let breath = 0.72 + 0.28 * (2.0 * PI * 0.125 * t).sin();
            let mut pad_l = 0.0f32;
            let mut pad_r = 0.0f32;
            for (i, &f) in chord.iter().enumerate() {
                let detune = 1.0 + (i as f32 - 1.5) * 0.0018;
                pad_l += (2.0 * PI * f * t).sin() * 0.075;
                pad_r += (2.0 * PI * f * detune * t).sin() * 0.075;
            }
            pad_l *= breath;
            pad_r *= breath;

            // 反拍清脆钟琴点缀
            let off_pos = ((t + beat_sec * 0.5) % beat_sec) / beat_sec;
            let shimmer = (2.0 * PI * chord[3] * 4.0 * t).sin() * (-off_pos * 18.0).exp() * 0.06;

            out_interleaved.push((kick + pad_l + shimmer * 0.8) * 0.75);
            out_interleaved.push((kick + pad_r + shimmer * 1.2) * 0.75);
        }
    }
}

/// 基于 Symphonia + Rubato 的音频文件解码与重采样器。
struct FileDecoder {
    path: PathBuf,
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    src_rate: u32,
    src_channels: usize,
    resampler: Option<FftFixedInOut<f32>>,
    resample_in_l: Vec<f32>,
    resample_in_r: Vec<f32>,
    tmp_l: Vec<f32>,
    tmp_r: Vec<f32>,
    sample_buf: Option<SampleBuffer<f32>>,
}

impl FileDecoder {
    fn open(path: &PathBuf, out_rate: u32) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("无法读取文件: {e}"))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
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
            .map_err(|e| format!("不支持的音频封装格式: {e}"))?;

        let format = probed.format;
        let track = format
            .default_track()
            .ok_or_else(|| "文件中未找到音频轨".to_string())?;
        let track_id = track.id;
        let src_rate = track
            .codec_params
            .sample_rate
            .ok_or_else(|| "无法获取采样率".to_string())?;
        let src_channels = track
            .codec_params
            .channels
            .map(|c| c.count())
            .unwrap_or(2);

        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("不支持的音频编码格式（Symphonia 暂不支持 HE-AAC/Opus）: {e}"))?;

        let resampler = if src_rate != out_rate {
            Some(
                FftFixedInOut::<f32>::new(src_rate as usize, out_rate as usize, 1024, 2)
                    .map_err(|e| format!("初始化重采样器失败: {e}"))?,
            )
        } else {
            None
        };

        Ok(Self {
            path: path.clone(),
            format,
            decoder,
            track_id,
            src_rate,
            src_channels,
            resampler,
            resample_in_l: Vec::with_capacity(4096),
            resample_in_r: Vec::with_capacity(4096),
            tmp_l: Vec::with_capacity(4096),
            tmp_r: Vec::with_capacity(4096),
            sample_buf: None,
        })
    }

    fn next_stereo_chunk(&mut self, out_interleaved: &mut Vec<f32>) -> bool {
        loop {
            // 若重采样输入攒够一帧，直接输出
            if let Some(resampler) = &mut self.resampler {
                let needed = resampler.input_frames_next();
                if self.resample_in_l.len() >= needed {
                    let in_l: Vec<f32> = self.resample_in_l.drain(..needed).collect();
                    let in_r: Vec<f32> = self.resample_in_r.drain(..needed).collect();
                    if let Ok(resampled) = resampler.process(&[in_l, in_r], None) {
                        if resampled.len() == 2 {
                            for (&l, &r) in resampled[0].iter().zip(resampled[1].iter()) {
                                out_interleaved.push(l);
                                out_interleaved.push(r);
                            }
                            return true;
                        }
                    }
                }
            }

            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(_)) | Err(SymphoniaError::ResetRequired) => {
                    return false;
                }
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
            let capacity = decoded.capacity() as u64;

            let buf = self.sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(capacity, spec));
            if buf.capacity() < decoded.frames() * channels {
                *buf = SampleBuffer::<f32>::new(capacity, spec);
            }
            buf.copy_interleaved_ref(decoded);

            downmix_to_stereo(buf.samples(), channels, &mut self.tmp_l, &mut self.tmp_r);

            if self.resampler.is_some() {
                self.resample_in_l.extend_from_slice(&self.tmp_l);
                self.resample_in_r.extend_from_slice(&self.tmp_r);
            } else {
                for (&l, &r) in self.tmp_l.iter().zip(self.tmp_r.iter()) {
                    out_interleaved.push(l);
                    out_interleaved.push(r);
                }
                return true;
            }
        }
    }
}

//! 运行期性能与占用遥测（FPS EMA、CPU 帧提交耗时、音频 underrun、Win32 私有工作集内存与深色标题栏）。

use std::sync::atomic::{AtomicU64, Ordering};

pub struct Telemetry {
    pub fps_ema: f32,
    pub submit_ms_ema: f32,
    pub frame_count: u64,
    pub audio_underruns: &'static AtomicU64,
}

pub static AUDIO_UNDERRUNS: AtomicU64 = AtomicU64::new(0);

impl Telemetry {
    pub fn new() -> Self {
        Self {
            fps_ema: 60.0,
            submit_ms_ema: 0.5,
            frame_count: 0,
            audio_underruns: &AUDIO_UNDERRUNS,
        }
    }

    pub fn record_frame(&mut self, dt_sec: f32, submit_ms: f32) {
        self.frame_count += 1;
        let fps = (1.0 / dt_sec.max(0.0005)).min(500.0);
        self.fps_ema = self.fps_ema * 0.92 + fps * 0.08;
        self.submit_ms_ema = self.submit_ms_ema * 0.92 + submit_ms * 0.08;
    }

    pub fn underruns(&self) -> u64 {
        self.audio_underruns.load(Ordering::Relaxed)
    }
}

/// 返回当前进程的私有提交内存与工作集内存（MB）。
#[cfg(windows)]
pub fn query_memory_mb() -> (f32, f32) {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: 标准 Win32 只读进程统计调用，结构体已零初始化并传入精确字节大小。
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        );
        if ok != 0 {
            let private_mb = pmc.PrivateUsage as f32 / (1024.0 * 1024.0);
            let working_mb = pmc.WorkingSetSize as f32 / (1024.0 * 1024.0);
            (private_mb, working_mb)
        } else {
            (0.0, 0.0)
        }
    }
}

#[cfg(not(windows))]
pub fn query_memory_mb() -> (f32, f32) {
    (0.0, 0.0)
}

/// 启用 Windows 10/11 沉浸式深色标题栏（DWMWA_USE_IMMERSIVE_DARK_MODE = 20）。
#[cfg(windows)]
pub fn enable_dark_titlebar(hwnd: isize) {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let enabled: i32 = 1;
    // SAFETY: 传入有效窗口句柄与 4 字节 BOOL 指针。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd as *mut c_void,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&enabled as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn enable_dark_titlebar(_hwnd: isize) {}

/// 将当前分析线程降为低优先级，防止抢占音频实时线程。
#[cfg(windows)]
pub fn set_current_thread_below_normal() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: 仅修改当前线程调度优先级。
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
pub fn set_current_thread_below_normal() {}

//! Windows 原生系统集成层（`windows-sys` + `rfd`，零额外运行库开销）：
//! - DPAPI 加密存储 API Key (`CryptProtectData` / `CryptUnprotectData`)
//! - DWM 深色标题栏、圆角、Mica 云母材质
//! - 窗口置顶、桌面歌词鼠标穿透 (`WS_EX_LAYERED | WS_EX_TRANSPARENT`)
//! - 全局热键 (`RegisterHotKey`)、系统电源状态（电池/插电）、系统减少动画偏好
//! - 系统托盘 (`Shell_NotifyIconW`)、崩溃 Minidump (`MiniDumpWriteDump`)、原生文件/目录对话框 (`rfd`)

use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
pub fn dpapi_encrypt(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plaintext.len() as u32,
        pbData: plaintext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: Win32 DPAPI 标准调用，输入切片在整个调用期间有效，输出缓冲由 LocalFree 释放。
    unsafe {
        let ok = CryptProtectData(
            &input,
            null(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok == 0 || output.pbData.is_null() {
            return Err("Windows DPAPI 加密失败".to_string());
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(windows))]
pub fn dpapi_encrypt(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    Ok(plaintext.to_vec())
}

#[cfg(windows)]
pub fn dpapi_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: ciphertext.len() as u32,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: Win32 DPAPI 解密调用，输出缓冲由 LocalFree 释放。
    unsafe {
        let ok = CryptUnprotectData(
            &input,
            null_mut(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok == 0 || output.pbData.is_null() {
            return Err("Windows DPAPI 解密失败".to_string());
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let result = slice.to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(windows))]
pub fn dpapi_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    Ok(ciphertext.to_vec())
}

/// 读取 API Key：优先 DPAPI 加密文件 -> 环境变量 `DEEPSEEK_API_KEY` -> 本地未入库 `.env`（开发态便捷回退）。
pub fn load_api_key(secrets_path: &Path) -> Option<String> {
    if let Ok(bytes) = fs::read(secrets_path) {
        if let Ok(plain) = dpapi_decrypt(&bytes) {
            if let Ok(s) = String::from_utf8(plain) {
                let t = s.trim().to_string();
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
    }
    if let Ok(v) = std::env::var("DEEPSEEK_API_KEY") {
        let t = v.trim().to_string();
        if !t.is_empty() {
            return Some(t);
        }
    }
    // 兼容开发目录同级 .env（已在 .gitignore 忽略）
    for candidate in [PathBuf::from(".env"), PathBuf::from("../.env")] {
        if let Ok(text) = fs::read_to_string(candidate) {
            for line in text.lines() {
                let l = line.trim();
                if let Some(val) = l.strip_prefix("DEEPSEEK_API_KEY=") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !clean.is_empty() {
                        return Some(clean);
                    }
                }
            }
        }
    }
    None
}

pub fn save_api_key(secrets_path: &Path, key: &str) -> Result<(), String> {
    if let Some(p) = secrets_path.parent() {
        fs::create_dir_all(p).map_err(|e| format!("创建密钥目录失败: {e}"))?;
    }
    let encrypted = dpapi_encrypt(key.trim().as_bytes())?;
    fs::write(secrets_path, encrypted).map_err(|e| format!("写入 DPAPI 密钥文件失败: {e}"))
}

/// 启用 Windows 10/11 沉浸式深色/浅色标题栏 + 原生圆角 + 可选 Mica 云母材质。
#[cfg(windows)]
pub fn apply_dwm_style(hwnd: isize, dark_titlebar: bool, enable_mica: bool) {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMWCP_ROUND: i32 = 2;
    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_MAINWINDOW: i32 = 2;

    let dark: i32 = if dark_titlebar { 1 } else { 0 };
    let corner: i32 = DWMWCP_ROUND;
    let backdrop: i32 = if enable_mica { DWMSBT_MAINWINDOW } else { DWMSBT_NONE };
    // SAFETY: 标准 DWM 窗口属性设置，失败由旧版 Windows 静默忽略。
    unsafe {
        let h = hwnd as *mut c_void;
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const i32).cast(),
            size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn apply_dwm_style(_hwnd: isize, _dark_titlebar: bool, _enable_mica: bool) {}

/// 切换窗口置顶与点击穿透（供迷你桌面条与桌面悬浮歌词使用）。
#[cfg(windows)]
pub fn set_window_overlay_flags(hwnd: isize, topmost: bool, click_through: bool) {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    };

    // SAFETY: 仅修改当前自建窗口的扩展样式与 Z-Order。
    unsafe {
        let h = hwnd as *mut c_void;
        let insert = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(h, insert, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let next = if click_through {
            ex | WS_EX_LAYERED | WS_EX_TRANSPARENT
        } else {
            ex & !WS_EX_TRANSPARENT
        };
        if next != ex {
            SetWindowLongW(h, GWL_EXSTYLE, next as i32);
        }
    }
}

#[cfg(not(windows))]
pub fn set_window_overlay_flags(_hwnd: isize, _topmost: bool, _click_through: bool) {}

/// 检测当前是否处于电池供电（供四级 Resource Governor 省电降档）。
#[cfg(windows)]
pub fn is_on_battery() -> bool {
    use std::mem::zeroed;
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: 标准只读电源状态查询。
    unsafe {
        let mut st: SYSTEM_POWER_STATUS = zeroed();
        if GetSystemPowerStatus(&mut st) != 0 {
            st.ACLineStatus == 0
        } else {
            false
        }
    }
}

#[cfg(not(windows))]
pub fn is_on_battery() -> bool {
    false
}

/// 读取 Windows 系统“动画效果”设置（`SPI_GETCLIENTAREAANIMATION`），默认跟随系统减少动效。
#[cfg(windows)]
pub fn system_prefers_reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut animations_enabled: i32 = 1;
    // SAFETY: 读取 4 字节 BOOL 系统参数。
    unsafe {
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut animations_enabled as *mut i32).cast(),
            0,
        );
        ok != 0 && animations_enabled == 0
    }
}

#[cfg(not(windows))]
pub fn system_prefers_reduced_motion() -> bool {
    false
}

/// 注册全局热键：Ctrl+Alt+Space (id=1 播放暂停)、Ctrl+Alt+Right (id=2 下一曲)、Ctrl+Alt+Left (id=3 上一曲)。
#[cfg(windows)]
pub fn register_global_hotkeys(hwnd: isize) {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, MOD_ALT, MOD_CONTROL,
    };
    const VK_SPACE: u32 = 0x20;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    // SAFETY: 绑定到主窗口句柄，注册冲突时静默跳过不影响启动。
    unsafe {
        let h = hwnd as *mut c_void;
        let _ = RegisterHotKey(h, 1, MOD_CONTROL | MOD_ALT, VK_SPACE);
        let _ = RegisterHotKey(h, 2, MOD_CONTROL | MOD_ALT, VK_RIGHT);
        let _ = RegisterHotKey(h, 3, MOD_CONTROL | MOD_ALT, VK_LEFT);
    }
}

#[cfg(not(windows))]
pub fn register_global_hotkeys(_hwnd: isize) {}

#[cfg(windows)]
pub fn unregister_global_hotkeys(hwnd: isize) {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    unsafe {
        let h = hwnd as *mut c_void;
        let _ = UnregisterHotKey(h, 1);
        let _ = UnregisterHotKey(h, 2);
        let _ = UnregisterHotKey(h, 3);
    }
}

#[cfg(not(windows))]
pub fn unregister_global_hotkeys(_hwnd: isize) {}

/// 注册或更新 Windows 系统托盘图标（`Shell_NotifyIconW`），无额外运行库依赖。
#[cfg(windows)]
pub fn install_tray_icon(hwnd: isize, tooltip: &str) {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_TIP, NIM_ADD, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{LoadIconW, IDI_APPLICATION};

    // SAFETY: 标准 Shell_NotifyIconW 托盘注册，结构清零并正确设置 cbSize。
    unsafe {
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd as *mut c_void;
        nid.uID = 1001;
        nid.uFlags = NIF_ICON | NIF_TIP;
        nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        for (dst, ch) in nid.szTip.iter_mut().take(127).zip(tooltip.encode_utf16()) {
            *dst = ch;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

#[cfg(not(windows))]
pub fn install_tray_icon(_hwnd: isize, _tooltip: &str) {}

#[cfg(windows)]
pub fn remove_tray_icon(hwnd: isize) {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW};
    unsafe {
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd as *mut c_void;
        nid.uID = 1001;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

#[cfg(not(windows))]
pub fn remove_tray_icon(_hwnd: isize) {}

/// 安装全局 panic 诊断钩子：写本地崩溃文本日志与 Windows Minidump（绝不上传）。
pub fn install_panic_minidump_hook(logs_dir: PathBuf) {
    std::panic::set_hook(Box::new(move |info| {
        let _ = fs::create_dir_all(&logs_dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let log_path = logs_dir.join(format!("crash-{ts}.log"));
        let report = format!("Luma Panic Report (ts={ts}):\n{info}\n");
        let _ = fs::write(&log_path, &report);
        eprintln!("{report}");
        write_minidump(&logs_dir.join(format!("crash-{ts}.dmp")));
    }));
}

#[cfg(windows)]
fn write_minidump(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{MiniDumpNormal, MiniDumpWriteDump};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: 标准 Win32 MiniDumpWriteDump 写入本地诊断文件。
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_WRITE,
            0,
            null(),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if handle != INVALID_HANDLE_VALUE {
            let _ = MiniDumpWriteDump(
                GetCurrentProcess(),
                GetCurrentProcessId(),
                handle,
                MiniDumpNormal,
                null(),
                null(),
                null(),
            );
            CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn write_minidump(_path: &Path) {}

/// 原生 Windows 文件/文件夹选择对话框（`rfd` 调用系统 `IFileDialog`，不自绘）。
pub fn pick_audio_files() -> Vec<PathBuf> {
    rfd::FileDialog::new()
        .set_title("选择音乐文件或 CUE / M3U8 歌单")
        .add_filter(
            "Audio & Playlists",
            &["flac", "mp3", "wav", "ogg", "m4a", "aac", "alac", "cue", "m3u8", "m3u", "ape"],
        )
        .pick_files()
        .unwrap_or_default()
}

pub fn pick_music_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("选择音乐文件夹")
        .pick_folder()
}

/// 返回当前进程的私有提交内存与工作集内存（MB）。
#[cfg(windows)]
pub fn query_memory_mb() -> (f32, f32) {
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        );
        if ok != 0 {
            (
                pmc.PrivateUsage as f32 / (1024.0 * 1024.0),
                pmc.WorkingSetSize as f32 / (1024.0 * 1024.0),
            )
        } else {
            (0.0, 0.0)
        }
    }
}

#[cfg(not(windows))]
pub fn query_memory_mb() -> (f32, f32) {
    (0.0, 0.0)
}

#[cfg(windows)]
pub fn set_current_thread_below_normal() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(not(windows))]
pub fn set_current_thread_below_normal() {}

/// 使用 Win32 `PrintWindow(..., PW_RENDERFULLCONTENT)` 截取硬件合成窗口（支持 WebView2 DirectComposition），
/// 保存为标准 PNG 供自动化视觉验收。
#[cfg(windows)]
pub fn capture_window_png(hwnd: isize, path: &Path) -> Result<(), String> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;

    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;
    let hw = hwnd as *mut c_void;
    if hw.is_null() {
        return Err("无效 HWND".to_string());
    }

    // SAFETY: 标准 Win32 GDI 截图流程，所有 DC/Bitmap 均在作用域结束前成对释放。
    unsafe {
        let mut rc: RECT = zeroed();
        if GetClientRect(hw, &mut rc) == 0 {
            return Err("GetClientRect 失败".to_string());
        }
        let w = (rc.right - rc.left).max(1) as u32;
        let h = (rc.bottom - rc.top).max(1) as u32;

        let hdc_win = GetDC(hw);
        if hdc_win.is_null() {
            return Err("GetDC 失败".to_string());
        }
        let hdc_mem = CreateCompatibleDC(hdc_win);
        let hbm = CreateCompatibleBitmap(hdc_win, w as i32, h as i32);
        let old = SelectObject(hdc_mem, hbm);

        // PW_RENDERFULLCONTENT (2) 可直接捕获 DWM / DirectComposition 合成的 WebView2 内容
        let ok = PrintWindow(hw, hdc_mem, PW_RENDERFULLCONTENT);
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w as i32;
        bmi.bmiHeader.biHeight = -(h as i32); // 自顶向下
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let got = GetDIBits(
            hdc_mem,
            hbm,
            0,
            h,
            bgra.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(hdc_mem, old);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(hw, hdc_win);

        if ok == 0 || got == 0 {
            return Err(format!("PrintWindow/GetDIBits 失败 (ok={ok}, got={got})"));
        }

        // BGRA -> RGBA（确保 alpha 不透明）
        for px in bgra.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        let img = image::RgbaImage::from_raw(w, h, bgra)
            .ok_or_else(|| "构造 RGBA 图像失败".to_string())?;
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        img.save(path).map_err(|e| format!("保存 PNG 失败: {e}"))
    }
}

#[cfg(not(windows))]
pub fn capture_window_png(_hwnd: isize, _path: &Path) -> Result<(), String> {
    Err("仅支持 Windows 窗口截图".to_string())
}

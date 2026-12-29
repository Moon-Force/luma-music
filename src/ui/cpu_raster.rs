//! 统一 `DisplayList` CPU 光栅化器 + `cosmic-text` 内存映射字体加载（绝不调用 `load_system_fonts()`）：
//! - 沉浸模式：作为 Slot 5 将同一张 RGBA8 图层提交给 wgpu（仅脏帧上传，文字不进 Bloom、永远锐利）；
//! - 纯净模式：销毁 wgpu GPU 设备后（0 MB 显存），直接经 Win32 `StretchDIBits` 绘到主窗口；
//! - 字体仅手动按需加载指定系统字体文件（`msyh.ttc` -> `segoeui.ttf` -> `YuGothR.ttc` -> `malgun.ttf`），
//!   借助 `fontdb` memmap 避免 19MB 字体文件计入进程私有内存。

use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub enum DrawCmd {
    RoundedRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: [u8; 4],
        border: [u8; 4],
        border_w: f32,
    },
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        img_w: u32,
        img_h: u32,
        rgba: Arc<Vec<u8>>,
    },
    Text {
        x: f32,
        y: f32,
        max_w: f32,
        text: String,
        size: f32,
        bold: bool,
        color: [u8; 4],
        align: TextAlign,
        /// 逐字高亮涂抹进度（0.0..1.0）与高亮色，用于歌词 `lyric_kinetic`
        wipe: Option<(f32, [u8; 4])>,
    },
}

#[derive(Debug, Default)]
pub struct DisplayList {
    pub cmds: Vec<DrawCmd>,
}

impl DisplayList {
    pub fn clear(&mut self) {
        self.cmds.clear();
    }

    pub fn push(&mut self, cmd: DrawCmd) {
        self.cmds.push(cmd);
    }
}

pub struct DisplayRasterizer {
    font_system: FontSystem,
    swash_cache: SwashCache,
    pub width: u32,
    pub height: u32,
    /// RGBA8 帧缓冲（wgpu 槽位 5 直接上传；纯净模式转 BGRA 走 GDI DIBSection）。
    pub rgba: Vec<u8>,
    bgra_scratch: Vec<u8>,
}

impl DisplayRasterizer {
    pub fn new() -> Self {
        // 严禁 load_system_fonts() 全量扫盘吃 50-100MB 内存！仅手动加载指定核心中/英/日/韩字体
        let mut db = cosmic_text::fontdb::Database::new();
        const CANDIDATES: [&str; 9] = [
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\msyhbd.ttc",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\YuGothR.ttc",
            r"C:\Windows\Fonts\malgun.ttf",
            r"C:\Windows\Fonts\seguisym.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ];
        for p in CANDIDATES {
            let path = Path::new(p);
            if path.exists() {
                // fontdb 0.16 默认启用 memmap 映射只读系统字体，避免 19MB+ 计入私有堆内存。
                let _ = db.load_font_file(path);
            }
        }
        let font_system = FontSystem::new_with_locale_and_db("zh-CN".to_string(), db);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            width: 1,
            height: 1,
            rgba: vec![0; 4],
            bgra_scratch: Vec::new(),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.width != w || self.height != h {
            self.width = w;
            self.height = h;
            self.rgba.resize((w as usize) * (h as usize) * 4, 0);
        }
    }

    /// 将 `DisplayList` 光栅化到 `self.rgba`。`clear_color` 为全透明（沉浸模式叠层）或不透明底色（纯净模式）。
    pub fn rasterize(&mut self, list: &DisplayList, clear_color: [u8; 4]) {
        for px in self.rgba.as_chunks_mut::<4>().0 {
            *px = clear_color;
        }
        for cmd in &list.cmds {
            match cmd {
                DrawCmd::RoundedRect {
                    x,
                    y,
                    w,
                    h,
                    radius,
                    fill,
                    border,
                    border_w,
                } => self.draw_rounded_rect(*x, *y, *w, *h, *radius, *fill, *border, *border_w),
                DrawCmd::Image {
                    x,
                    y,
                    w,
                    h,
                    radius,
                    img_w,
                    img_h,
                    rgba,
                } => self.draw_image(*x, *y, *w, *h, *radius, *img_w, *img_h, rgba),
                DrawCmd::Text {
                    x,
                    y,
                    max_w,
                    text,
                    size,
                    bold,
                    color,
                    align,
                    wipe,
                } => self.draw_text(*x, *y, *max_w, text, *size, *bold, *color, *align, *wipe),
            }
        }
    }

    /// 纯净模式零显存绘制：将当前 RGBA 缓冲直接 Blit 到 Windows HWND（无需 GPU 设备）。
    #[cfg(windows)]
    pub fn present_to_hwnd(&mut self, hwnd: isize) {
        use std::ffi::c_void;
        use std::mem::{size_of, zeroed};
        use windows_sys::Win32::Graphics::Gdi::{
            GetDC, ReleaseDC, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
            SRCCOPY,
        };

        let len = self.rgba.len();
        self.bgra_scratch.resize(len, 0);
        for (src, dst) in self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(self.bgra_scratch.as_chunks_mut::<4>().0.iter_mut())
        {
            dst[0] = src[2]; // B
            dst[1] = src[1]; // G
            dst[2] = src[0]; // R
            dst[3] = 255;
        }

        // SAFETY: 标准 GDI DIB 位图提交，自顶向下（负高度）写入窗口客户区。
        unsafe {
            let h = hwnd as *mut c_void;
            let hdc = GetDC(h);
            if hdc.is_null() {
                return;
            }
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.width as i32,
                biHeight: -(self.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..zeroed()
            };
            StretchDIBits(
                hdc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.bgra_scratch.as_ptr().cast(),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(h, hdc);
        }
    }

    #[cfg(not(windows))]
    pub fn present_to_hwnd(&mut self, _hwnd: isize) {}

    fn blend_pixel(&mut self, x: i32, y: i32, src: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || src[3] == 0 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if idx + 3 >= self.rgba.len() {
            return;
        }
        let sa = src[3] as f32 / 255.0;
        let inv = 1.0 - sa;
        let da = self.rgba[idx + 3] as f32 / 255.0;
        let out_a = sa + da * inv;
        if out_a < 1e-4 {
            return;
        }
        // 标准 Porter-Duff Source-Over（直通 Alpha）
        for c in 0..3 {
            let sc = src[c] as f32 / 255.0;
            let dc = self.rgba[idx + c] as f32 / 255.0;
            let oc = (sc * sa + dc * da * inv) / out_a;
            self.rgba[idx + c] = (oc * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        self.rgba[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        fill: [u8; 4],
        border: [u8; 4],
        border_w: f32,
    ) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let x0 = (x.floor() as i32).max(0);
        let y0 = (y.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(self.width as i32);
        let y1 = ((y + h).ceil() as i32).min(self.height as i32);

        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = w * 0.5 - r;
        let hy = h * 0.5 - r;

        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dist = (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)) - r;
                if dist > 0.75 {
                    continue;
                }
                let aa = (0.75 - dist).clamp(0.0, 1.0);
                if fill[3] > 0 {
                    let c = [fill[0], fill[1], fill[2], (fill[3] as f32 * aa) as u8];
                    self.blend_pixel(px, py, c);
                }
                if border[3] > 0 && border_w > 0.0 && dist > -border_w - 0.5 {
                    let b_aa = (dist + border_w + 0.5).clamp(0.0, 1.0) * aa;
                    let c = [border[0], border[1], border[2], (border[3] as f32 * b_aa) as u8];
                    self.blend_pixel(px, py, c);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_image(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        img_w: u32,
        img_h: u32,
        rgba: &[u8],
    ) {
        if w <= 1.0 || h <= 1.0 || img_w == 0 || img_h == 0 {
            return;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let x0 = (x.floor() as i32).max(0);
        let y0 = (y.floor() as i32).max(0);
        let x1 = ((x + w).ceil() as i32).min(self.width as i32);
        let y1 = ((y + h).ceil() as i32).min(self.height as i32);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = w * 0.5 - r;
        let hy = h * 0.5 - r;

        for py in y0..y1 {
            let v = ((py as f32 - y) / h).clamp(0.0, 0.9999);
            let sy = (v * img_h as f32) as usize;
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dist = (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)) - r;
                if dist > 0.75 {
                    continue;
                }
                let aa = (0.75 - dist).clamp(0.0, 1.0);
                let u = ((px as f32 - x) / w).clamp(0.0, 0.9999);
                let sx = (u * img_w as f32) as usize;
                let si = (sy * img_w as usize + sx) * 4;
                if si + 3 < rgba.len() {
                    let c = [
                        rgba[si],
                        rgba[si + 1],
                        rgba[si + 2],
                        (rgba[si + 3] as f32 * aa) as u8,
                    ];
                    self.blend_pixel(px, py, c);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        x: f32,
        y: f32,
        max_w: f32,
        text: &str,
        size: f32,
        bold: bool,
        color: [u8; 4],
        align: TextAlign,
        wipe: Option<(f32, [u8; 4])>,
    ) {
        if text.is_empty() || color[3] == 0 {
            return;
        }
        let line_h = (size * 1.32).max(size + 2.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, line_h));
        buffer.set_size(&mut self.font_system, Some(max_w.max(20.0)), Some(line_h * 2.0));
        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(if bold { Weight::SEMIBOLD } else { Weight::NORMAL });
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

        // 先测量第一行宽度实现 Left / Center / Right 对齐
        let mut line_w = 0.0f32;
        if let Some(run) = buffer.layout_runs().next() {
            line_w = run.line_w;
        }
        let offset_x = match align {
            TextAlign::Left => x,
            TextAlign::Center => x + (max_w - line_w).max(0.0) * 0.5,
            TextAlign::Right => x + (max_w - line_w).max(0.0),
        };
        let wipe_split_x = wipe.map(|(prog, _)| offset_x + line_w * prog.clamp(0.0, 1.0));

        let base_col = Color::rgba(color[0], color[1], color[2], color[3]);
        let mut pixels_to_draw: Vec<(i32, i32, [u8; 4])> = Vec::new();

        buffer.draw(&mut self.font_system, &mut self.swash_cache, base_col, |gx, gy, _gw, _gh, col| {
            let a = col.a();
            if a == 0 {
                return;
            }
            let px = offset_x.round() as i32 + gx;
            let py = y.round() as i32 + gy;
            let final_col = if let (Some(split_x), Some((_, wipe_c))) = (wipe_split_x, wipe) {
                if (px as f32) <= split_x {
                    [wipe_c[0], wipe_c[1], wipe_c[2], ((a as u16 * wipe_c[3] as u16) / 255) as u8]
                } else {
                    [col.r(), col.g(), col.b(), a]
                }
            } else {
                [col.r(), col.g(), col.b(), a]
            };
            pixels_to_draw.push((px, py, final_col));
        });

        for (px, py, c) in pixels_to_draw {
            self.blend_pixel(px, py, c);
        }
    }
}

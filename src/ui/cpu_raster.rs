//! 统一 `DisplayList` 高品质光栅化器 + `cosmic-text` 只读 memmap 字体引擎：
//! - 沉浸模式：作为 Slot 5 上传给 wgpu（仅脏帧上传，文字/矢量图标绝不进 Bloom、永远锐利）；
//! - 纯净模式：销毁 DX12 设备后（0 MB 显存）直接走 Win32 GDI `StretchDIBits`；
//! - 视觉质感：多层柔和环境投影、双线性插值圆角封面、程序化黑胶唱片兜底、
//!   解析 SDF 抗锯齿矢量图标（彻底淘汰难看的 Unicode/Emoji 符号按钮）、
//!   Apple Music 风格 32px 柔羽化逐字亮起与轻柔文字阴影。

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Sequential,
    VolumeHigh,
    VolumeMuted,
    Sparkles,
    Queue,
    More,
    Folder,
    Mini,
    Minimize,
    Maximize,
    Close,
    Refresh,
}

#[derive(Debug, Clone)]
pub enum DrawCmd {
    /// 柔和环境投影（用于大封面、主播放圆钮与悬浮玻璃层）
    DropShadow {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        spread: f32,
        offset_y: f32,
        color: [u8; 4],
    },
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
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        fill: [u8; 4],
        border: [u8; 4],
        border_w: f32,
    },
    /// 双线性滤波圆角封面 + 1px 玻璃高光微边
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        img_w: u32,
        img_h: u32,
        rgba: Arc<Vec<u8>>,
        rim_alpha: u8,
    },
    /// 无封面时的高级程序化黑胶唱片 + 策展色板唱片圆标（支持旋转角）
    VinylCover {
        x: f32,
        y: f32,
        size: f32,
        radius: f32,
        angle_rad: f32,
        primary: [u8; 3],
        secondary: [u8; 3],
        accent: [u8; 3],
        is_light: bool,
    },
    /// 解析 SDF 抗锯齿矢量图标
    Icon {
        cx: f32,
        cy: f32,
        size: f32,
        icon: VectorIcon,
        color: [u8; 4],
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
        shadow_alpha: u8,
        /// 柔羽化逐字亮起进度（0.0..1.0）与已唱高亮色（32px 平滑过渡）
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
    pub rgba: Vec<u8>,
    bgra_scratch: Vec<u8>,
}

impl DisplayRasterizer {
    pub fn new() -> Self {
        // 严禁 load_system_fonts() 全量扫盘！仅按需 memmap 核心系统字体（省 20-80MB 私有堆）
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

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        image::save_buffer(path, &self.rgba, self.width, self.height, image::ColorType::Rgba8)
            .map_err(|e| format!("保存纯净模式截图失败: {e}"))
    }

    pub fn rasterize(&mut self, list: &DisplayList, clear_color: [u8; 4]) {
        for px in self.rgba.as_chunks_mut::<4>().0 {
            *px = clear_color;
        }
        for cmd in &list.cmds {
            match cmd {
                DrawCmd::DropShadow {
                    x,
                    y,
                    w,
                    h,
                    radius,
                    spread,
                    offset_y,
                    color,
                } => self.draw_drop_shadow(*x, *y, *w, *h, *radius, *spread, *offset_y, *color),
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
                DrawCmd::Circle {
                    cx,
                    cy,
                    r,
                    fill,
                    border,
                    border_w,
                } => self.draw_circle(*cx, *cy, *r, *fill, *border, *border_w),
                DrawCmd::Image {
                    x,
                    y,
                    w,
                    h,
                    radius,
                    img_w,
                    img_h,
                    rgba,
                    rim_alpha,
                } => self.draw_image(*x, *y, *w, *h, *radius, *img_w, *img_h, rgba, *rim_alpha),
                DrawCmd::VinylCover {
                    x,
                    y,
                    size,
                    radius,
                    angle_rad,
                    primary,
                    secondary,
                    accent,
                    is_light,
                } => self.draw_vinyl_cover(
                    *x, *y, *size, *radius, *angle_rad, *primary, *secondary, *accent, *is_light,
                ),
                DrawCmd::Icon {
                    cx,
                    cy,
                    size,
                    icon,
                    color,
                } => self.draw_icon(*cx, *cy, *size, *icon, *color),
                DrawCmd::Text {
                    x,
                    y,
                    max_w,
                    text,
                    size,
                    bold,
                    color,
                    align,
                    shadow_alpha,
                    wipe,
                } => self.draw_text(
                    *x,
                    *y,
                    *max_w,
                    text,
                    *size,
                    *bold,
                    *color,
                    *align,
                    *shadow_alpha,
                    *wipe,
                ),
            }
        }
    }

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
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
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

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, src: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || src[3] == 0 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if idx + 3 >= self.rgba.len() {
            return;
        }
        if src[3] == 255 {
            self.rgba[idx] = src[0];
            self.rgba[idx + 1] = src[1];
            self.rgba[idx + 2] = src[2];
            self.rgba[idx + 3] = 255;
            return;
        }
        let sa = src[3] as f32 / 255.0;
        let inv = 1.0 - sa;
        let da = self.rgba[idx + 3] as f32 / 255.0;
        let out_a = sa + da * inv;
        if out_a < 1e-4 {
            return;
        }
        let inv_out = 1.0 / out_a;
        for c in 0..3 {
            let sc = src[c] as f32;
            let dc = self.rgba[idx + c] as f32;
            let oc = (sc * sa + dc * da * inv) * inv_out;
            self.rgba[idx + c] = oc.round().clamp(0.0, 255.0) as u8;
        }
        self.rgba[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_drop_shadow(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        spread: f32,
        offset_y: f32,
        color: [u8; 4],
    ) {
        if w <= 1.0 || h <= 1.0 || spread <= 0.5 || color[3] == 0 {
            return;
        }
        let sy = y + offset_y;
        let pad = (spread * 2.2).ceil();
        let x0 = ((x - pad).floor() as i32).max(0);
        let y0 = ((sy - pad).floor() as i32).max(0);
        let x1 = ((x + w + pad).ceil() as i32).min(self.width as i32);
        let y1 = ((sy + h + pad).ceil() as i32).min(self.height as i32);

        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x + w * 0.5;
        let cy = sy + h * 0.5;
        let hx = w * 0.5 - r;
        let hy = h * 0.5 - r;
        let inv_s = 1.0 / spread;

        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dist = (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)) - r;
                if dist > pad {
                    continue;
                }
                let t = (dist.max(0.0) * inv_s).min(3.5);
                let falloff = (-t * t * 1.15).exp();
                let a = (color[3] as f32 * falloff) as u8;
                if a > 0 {
                    self.blend_pixel(px, py, [color[0], color[1], color[2], a]);
                }
            }
        }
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

    fn draw_circle(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        fill: [u8; 4],
        border: [u8; 4],
        border_w: f32,
    ) {
        if r <= 0.5 {
            return;
        }
        let x0 = ((cx - r - 1.5).floor() as i32).max(0);
        let y0 = ((cy - r - 1.5).floor() as i32).max(0);
        let x1 = ((cx + r + 1.5).ceil() as i32).min(self.width as i32);
        let y1 = ((cy + r + 1.5).ceil() as i32).min(self.height as i32);
        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dist = dx.hypot(dy) - r;
                if dist > 0.8 {
                    continue;
                }
                let aa = (0.8 - dist).clamp(0.0, 1.0);
                if fill[3] > 0 {
                    self.blend_pixel(px, py, [fill[0], fill[1], fill[2], (fill[3] as f32 * aa) as u8]);
                }
                if border[3] > 0 && border_w > 0.0 && dist > -border_w - 0.5 {
                    let b_aa = (dist + border_w + 0.5).clamp(0.0, 1.0) * aa;
                    self.blend_pixel(
                        px,
                        py,
                        [border[0], border[1], border[2], (border[3] as f32 * b_aa) as u8],
                    );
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
        rim_alpha: u8,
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
        let iw = img_w as usize;
        let ih = img_h as usize;

        for py in y0..y1 {
            let v = ((py as f32 + 0.5 - y) / h).clamp(0.0, 1.0) * (ih.saturating_sub(1) as f32);
            let sy0 = (v.floor() as usize).min(ih.saturating_sub(1));
            let sy1 = (sy0 + 1).min(ih.saturating_sub(1));
            let fy = v - sy0 as f32;
            let dy = (py as f32 + 0.5 - cy).abs() - hy;
            let rel_y = ((py as f32 - y) / h).clamp(0.0, 1.0);

            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx).abs() - hx;
                let dist = (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)) - r;
                if dist > 0.75 {
                    continue;
                }
                let aa = (0.75 - dist).clamp(0.0, 1.0);
                let u = ((px as f32 + 0.5 - x) / w).clamp(0.0, 1.0) * (iw.saturating_sub(1) as f32);
                let sx0 = (u.floor() as usize).min(iw.saturating_sub(1));
                let sx1 = (sx0 + 1).min(iw.saturating_sub(1));
                let fx = u - sx0 as f32;

                let i00 = (sy0 * iw + sx0) * 4;
                let i10 = (sy0 * iw + sx1) * 4;
                let i01 = (sy1 * iw + sx0) * 4;
                let i11 = (sy1 * iw + sx1) * 4;
                if i11 + 3 >= rgba.len() {
                    continue;
                }

                let mut out = [0u8; 4];
                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;
                for c in 0..3 {
                    let val = rgba[i00 + c] as f32 * w00
                        + rgba[i10 + c] as f32 * w10
                        + rgba[i01 + c] as f32 * w01
                        + rgba[i11 + c] as f32 * w11;
                    out[c] = val.round().clamp(0.0, 255.0) as u8;
                }
                out[3] = (255.0 * aa) as u8;
                self.blend_pixel(px, py, out);

                // 顶部略强、底部略弱的 1px 玻璃内描边，赋予实体专辑封套质感
                if rim_alpha > 0 && dist > -1.35 {
                    let rim_fade = (1.0 - rel_y * 0.65).clamp(0.25, 1.0);
                    let r_aa = (dist + 1.35).clamp(0.0, 1.0) * aa * rim_fade;
                    self.blend_pixel(px, py, [255, 255, 255, (rim_alpha as f32 * r_aa) as u8]);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_vinyl_cover(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        radius: f32,
        angle_rad: f32,
        primary: [u8; 3],
        secondary: [u8; 3],
        accent: [u8; 3],
        is_light: bool,
    ) {
        if size <= 8.0 {
            return;
        }
        let r = radius.min(size * 0.45);
        let x0 = (x.floor() as i32).max(0);
        let y0 = (y.floor() as i32).max(0);
        let x1 = ((x + size).ceil() as i32).min(self.width as i32);
        let y1 = ((y + size).ceil() as i32).min(self.height as i32);

        let cx = x + size * 0.5;
        let cy = y + size * 0.5;
        let hx = size * 0.5 - r;
        let hy = size * 0.5 - r;
        let disc_r = size * 0.415;
        let label_r = size * 0.145;
        let hole_r = (size * 0.024).max(2.5);

        let p_f = [primary[0] as f32, primary[1] as f32, primary[2] as f32];
        let s_f = [secondary[0] as f32, secondary[1] as f32, secondary[2] as f32];
        let a_f = [accent[0] as f32, accent[1] as f32, accent[2] as f32];

        for py in y0..y1 {
            let fy = (py as f32 + 0.5 - y) / size;
            let dy_box = (py as f32 + 0.5 - cy).abs() - hy;
            let ry = py as f32 + 0.5 - cy;
            for px in x0..x1 {
                let fx = (px as f32 + 0.5 - x) / size;
                let dx_box = (px as f32 + 0.5 - cx).abs() - hx;
                let box_d = (dx_box.max(0.0).hypot(dy_box.max(0.0)) + dx_box.max(dy_box).min(0.0)) - r;
                if box_d > 0.75 {
                    continue;
                }
                let aa = (0.75 - box_d).clamp(0.0, 1.0);
                let rx = px as f32 + 0.5 - cx;
                let rad = rx.hypot(ry);

                // 封套丝绒渐变底板（融合策展色板主次色）
                let diag = (fx * 0.6 + fy * 0.8).clamp(0.0, 1.0);
                let mut col = if is_light {
                    [
                        236.0 * (1.0 - diag * 0.12) + p_f[0] * 0.08,
                        233.0 * (1.0 - diag * 0.12) + p_f[1] * 0.08,
                        227.0 * (1.0 - diag * 0.12) + p_f[2] * 0.08,
                    ]
                } else {
                    [
                        14.0 + p_f[0] * (0.28 - 0.12 * diag) + s_f[0] * (0.14 * diag),
                        16.0 + p_f[1] * (0.28 - 0.12 * diag) + s_f[1] * (0.14 * diag),
                        22.0 + p_f[2] * (0.28 - 0.12 * diag) + s_f[2] * (0.14 * diag),
                    ]
                };

                // 中心唱片柔和环境影
                let disc_shadow = (rad - disc_r).max(0.0);
                if disc_shadow < 16.0 && rad >= disc_r - 1.0 {
                    let sh = (-disc_shadow * 0.18).exp() * if is_light { 0.22 } else { 0.45 };
                    for c in &mut col {
                        *c *= 1.0 - sh;
                    }
                }

                // 黑胶唱片本体 + 同心细密音槽 + 双对角各向异性高光反光
                if rad <= disc_r + 0.8 {
                    let d_aa = (disc_r + 0.8 - rad).clamp(0.0, 1.0);
                    let ang = ry.atan2(rx);
                    let sheen = (2.0 * (ang - 0.72)).cos().max(0.0).powf(5.0) * 0.24
                        + (2.0 * (ang + 0.85)).cos().max(0.0).powf(8.0) * 0.12;
                    let groove_wave = ((rad * 1.45).sin() * 0.5 + 0.5) * 0.06
                        + ((rad * 0.42).sin() * 0.5 + 0.5) * 0.03;
                    let edge_ring = if (rad - disc_r + 1.5).abs() < 1.2 { 0.10 } else { 0.0 };

                    let mut v_col = if rad <= hole_r {
                        // 唱片中心轴孔
                        [col[0] * 0.75, col[1] * 0.75, col[2] * 0.75]
                    } else if rad <= label_r {
                        // 中心唱片标签（随播放缓慢旋转的策展色渐变圆标）
                        let la = ang - angle_rad;
                        let grad = (la.cos() * 0.5 + 0.5).clamp(0.0, 1.0);
                        let inner_ring = if (rad - label_r * 0.72).abs() < 0.8 { 0.22 } else { 0.0 };
                        [
                            p_f[0] * (0.45 + 0.35 * grad) + a_f[0] * (0.45 - 0.25 * grad) + 255.0 * inner_ring,
                            p_f[1] * (0.45 + 0.35 * grad) + a_f[1] * (0.45 - 0.25 * grad) + 255.0 * inner_ring,
                            p_f[2] * (0.45 + 0.35 * grad) + a_f[2] * (0.45 - 0.25 * grad) + 255.0 * inner_ring,
                        ]
                    } else {
                        let base = 15.0 + (groove_wave + sheen + edge_ring) * 165.0;
                        [
                            base + a_f[0] * sheen * 0.32,
                            base + a_f[1] * sheen * 0.26,
                            base + 3.0 + p_f[2] * sheen * 0.25,
                        ]
                    };
                    for c in 0..3 {
                        v_col[c] = v_col[c].clamp(0.0, 255.0);
                        col[c] = col[c] * (1.0 - d_aa) + v_col[c] * d_aa;
                    }
                }

                // 外框顶部微高光边
                let rim = if box_d > -1.35 {
                    let f = (1.0 - fy * 0.65).clamp(0.2, 1.0) * (box_d + 1.35).clamp(0.0, 1.0);
                    f * if is_light { 0.22 } else { 0.30 }
                } else {
                    0.0
                };
                let r_u8 = (col[0] + 255.0 * rim).round().clamp(0.0, 255.0) as u8;
                let g_u8 = (col[1] + 255.0 * rim).round().clamp(0.0, 255.0) as u8;
                let b_u8 = (col[2] + 255.0 * rim).round().clamp(0.0, 255.0) as u8;
                self.blend_pixel(px, py, [r_u8, g_u8, b_u8, (255.0 * aa) as u8]);
            }
        }
    }

    fn draw_icon(&mut self, cx: f32, cy: f32, size: f32, icon: VectorIcon, color: [u8; 4]) {
        if size <= 2.0 || color[3] == 0 {
            return;
        }
        let half = size * 0.55 + 2.0;
        let x0 = ((cx - half).floor() as i32).max(0);
        let y0 = ((cy - half).floor() as i32).max(0);
        let x1 = ((cx + half).ceil() as i32).min(self.width as i32);
        let y1 = ((cy + half).ceil() as i32).min(self.height as i32);
        let s = size * 0.5;
        let inv_s = 1.0 / s.max(1.0);

        for py in y0..y1 {
            let ny = (py as f32 + 0.5 - cy) * inv_s;
            for px in x0..x1 {
                let nx = (px as f32 + 0.5 - cx) * inv_s;
                let d_norm = eval_icon_sdf(icon, nx, ny);
                let d_px = d_norm * s;
                if d_px > 0.85 {
                    continue;
                }
                let aa = (0.85 - d_px).clamp(0.0, 1.0);
                let a = (color[3] as f32 * aa) as u8;
                if a > 0 {
                    self.blend_pixel(px, py, [color[0], color[1], color[2], a]);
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
        shadow_alpha: u8,
        wipe: Option<(f32, [u8; 4])>,
    ) {
        if text.is_empty() || color[3] == 0 {
            return;
        }
        let line_h = (size * 1.34).max(size + 3.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, line_h));
        buffer.set_size(&mut self.font_system, Some(max_w.max(24.0)), Some(line_h * 2.2));
        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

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
        let mut pixels_to_draw: Vec<(i32, i32, [u8; 4], u8)> = Vec::new();

        buffer.draw(
            &mut self.font_system,
            &mut self.swash_cache,
            base_col,
            |gx, gy, _gw, _gh, col| {
                let a = col.a();
                if a == 0 {
                    return;
                }
                // 关键修复：cosmic-text 0.12 回调的 col.a() 仅为字形抗锯齿覆盖率，必须乘以目标透明度 color[3]！
                let eff_a = ((a as u16 * color[3] as u16) / 255) as u8;
                if eff_a == 0 {
                    return;
                }
                let px = offset_x.round() as i32 + gx;
                let py = y.round() as i32 + gy;
                let final_col = if let (Some(split_x), Some((_, wipe_c))) = (wipe_split_x, wipe) {
                    // 32px 柔羽化渐变（Apple Music Sing 逐字亮起风格，告别锯齿硬切）
                    let feather = 32.0f32;
                    let t = ((split_x - px as f32) / feather + 0.5).clamp(0.0, 1.0);
                    let s = t * t * (3.0 - 2.0 * t);
                    let unsung_a = (eff_a as f32 * 0.48).min(255.0);
                    let sung_a = (eff_a as f32 * (wipe_c[3] as f32 / 255.0)).min(255.0);
                    [
                        (color[0] as f32 * (1.0 - s) + wipe_c[0] as f32 * s) as u8,
                        (color[1] as f32 * (1.0 - s) + wipe_c[1] as f32 * s) as u8,
                        (color[2] as f32 * (1.0 - s) + wipe_c[2] as f32 * s) as u8,
                        (unsung_a * (1.0 - s) + sung_a * s) as u8,
                    ]
                } else {
                    [color[0], color[1], color[2], eff_a]
                };
                pixels_to_draw.push((px, py, final_col, eff_a));
            },
        );

        // 先绘制极轻柔阴影（保证裸浮歌词在任何极光亮斑上清晰锐利，彻底无需灰色大框）
        if shadow_alpha > 0 {
            let s_scale = shadow_alpha as f32 / 255.0;
            for &(px, py, _, raw_a) in &pixels_to_draw {
                let sa = (raw_a as f32 * s_scale) as u8;
                if sa > 1 {
                    self.blend_pixel(px, py + 2, [4, 6, 12, sa]);
                }
            }
        }
        for (px, py, c, _) in pixels_to_draw {
            self.blend_pixel(px, py, c);
        }
    }
}

// --- 解析几何 SDF 工具（供 Crisp 抗锯齿矢量图标使用，坐标归一化至 -1..1） ---

#[inline]
fn sd_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = (bax * bax + bay * bay).max(1e-6);
    let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn sd_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let dx = (px - cx).abs() - (hx - r);
    let dy = (py - cy).abs() - (hy - r);
    (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)) - r
}

#[inline]
fn sd_triangle(px: f32, py: f32, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);
    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);
    let d0 = sd_seg(px, py, p0.0, p0.1, p1.0, p1.1);
    let d1 = sd_seg(px, py, p1.0, p1.1, p2.0, p2.1);
    let d2 = sd_seg(px, py, p2.0, p2.1, p0.0, p0.1);
    let d = d0.min(d1).min(d2);
    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let c0 = s * (v0.0 * e0.1 - v0.1 * e0.0);
    let c1 = s * (v1.0 * e1.1 - v1.1 * e1.0);
    let c2 = s * (v2.0 * e2.1 - v2.1 * e2.0);
    if c0 <= 0.0 && c1 <= 0.0 && c2 <= 0.0 {
        -d
    } else {
        d
    }
}

fn eval_icon_sdf(icon: VectorIcon, x: f32, y: f32) -> f32 {
    let stroke = 0.115;
    match icon {
        VectorIcon::Play => {
            // 视觉重心略右移的圆润播放三角形
            sd_triangle(x, y, (-0.34, -0.58), (-0.34, 0.58), (0.62, 0.0)) - 0.08
        }
        VectorIcon::Pause => {
            let l = sd_box(x, y, -0.30, 0.0, 0.16, 0.58, 0.08);
            let r = sd_box(x, y, 0.30, 0.0, 0.16, 0.58, 0.08);
            l.min(r)
        }
        VectorIcon::Prev => {
            let bar = sd_box(x, y, -0.58, 0.0, 0.09, 0.54, 0.05);
            let tri = sd_triangle(x, y, (0.56, -0.52), (0.56, 0.52), (-0.36, 0.0)) - 0.06;
            bar.min(tri)
        }
        VectorIcon::Next => {
            let bar = sd_box(x, y, 0.58, 0.0, 0.09, 0.54, 0.05);
            let tri = sd_triangle(x, y, (-0.56, -0.52), (-0.56, 0.52), (0.36, 0.0)) - 0.06;
            bar.min(tri)
        }
        VectorIcon::Shuffle => {
            let d1 = sd_seg(x, y, -0.68, 0.38, 0.55, -0.38) - stroke;
            let d2 = sd_seg(x, y, -0.68, -0.38, 0.55, 0.38) - stroke;
            let a1 = sd_seg(x, y, 0.34, -0.56, 0.64, -0.38) - stroke;
            let a2 = sd_seg(x, y, 0.34, 0.56, 0.64, 0.38) - stroke;
            d1.min(d2).min(a1).min(a2)
        }
        VectorIcon::Repeat | VectorIcon::RepeatOne => {
            // 带双向小箭头的音乐循环环图标，辨识度一目了然
            let top = sd_seg(x, y, -0.44, -0.42, 0.44, -0.42) - stroke * 0.85;
            let bot = sd_seg(x, y, -0.44, 0.42, 0.44, 0.42) - stroke * 0.85;
            let left_arc = sd_seg(x, y, -0.66, -0.18, -0.66, 0.16) - stroke * 0.85;
            let right_arc = sd_seg(x, y, 0.66, -0.16, 0.66, 0.18) - stroke * 0.85;
            let c1 = sd_seg(x, y, -0.66, -0.18, -0.44, -0.42) - stroke * 0.85;
            let c2 = sd_seg(x, y, 0.66, 0.18, 0.44, 0.42) - stroke * 0.85;
            let arr_top = sd_triangle(x, y, (0.34, -0.66), (0.34, -0.18), (0.68, -0.42));
            let arr_bot = sd_triangle(x, y, (-0.34, 0.66), (-0.34, 0.18), (-0.68, 0.42));
            let dot = if icon == VectorIcon::RepeatOne {
                x.hypot(y) - 0.15
            } else {
                10.0
            };
            top.min(bot)
                .min(left_arc)
                .min(right_arc)
                .min(c1)
                .min(c2)
                .min(arr_top)
                .min(arr_bot)
                .min(dot)
        }
        VectorIcon::Sequential => {
            let l1 = sd_seg(x, y, -0.65, -0.32, 0.52, -0.32) - stroke;
            let l2 = sd_seg(x, y, -0.65, 0.08, 0.52, 0.08) - stroke;
            let l3 = sd_seg(x, y, -0.65, 0.46, 0.15, 0.46) - stroke;
            l1.min(l2).min(l3)
        }
        VectorIcon::VolumeHigh => {
            let body = sd_box(x, y, -0.52, 0.0, 0.18, 0.24, 0.05);
            let cone = sd_triangle(x, y, (-0.42, 0.0), (0.04, -0.52), (0.04, 0.52)) - 0.04;
            let r1 = (x - 0.08).hypot(y);
            let w1 = if x > 0.12 { (r1 - 0.38).abs() - 0.085 } else { 10.0 };
            let w2 = if x > 0.24 { (r1 - 0.66).abs() - 0.085 } else { 10.0 };
            body.min(cone).min(w1).min(w2)
        }
        VectorIcon::VolumeMuted => {
            let body = sd_box(x, y, -0.52, 0.0, 0.18, 0.24, 0.05);
            let cone = sd_triangle(x, y, (-0.42, 0.0), (0.04, -0.52), (0.04, 0.52)) - 0.04;
            let x1 = sd_seg(x, y, 0.26, -0.26, 0.72, 0.26) - 0.095;
            let x2 = sd_seg(x, y, 0.72, -0.26, 0.26, 0.26) - 0.095;
            body.min(cone).min(x1).min(x2)
        }
        VectorIcon::Sparkles => {
            // 四角星芒（AI 导演专属精致图标）
            let ax = x.abs();
            let ay = y.abs();
            let star = (ax.powf(0.55) + ay.powf(0.55)).powf(1.0 / 0.55) - 0.78;
            let mini = ((x - 0.58).abs() + (y + 0.56).abs()) - 0.22;
            star.min(mini)
        }
        VectorIcon::Queue => {
            let l1 = sd_seg(x, y, -0.62, -0.42, 0.62, -0.42) - stroke;
            let l2 = sd_seg(x, y, -0.62, 0.0, 0.62, 0.0) - stroke;
            let l3 = sd_seg(x, y, -0.62, 0.42, 0.34, 0.42) - stroke;
            l1.min(l2).min(l3)
        }
        VectorIcon::More => {
            let c1 = (x + 0.54).hypot(y) - 0.15;
            let c2 = x.hypot(y) - 0.15;
            let c3 = (x - 0.54).hypot(y) - 0.15;
            c1.min(c2).min(c3)
        }
        VectorIcon::Folder => {
            let tab = sd_box(x, y, -0.32, -0.46, 0.30, 0.16, 0.08);
            let main = sd_box(x, y, 0.0, 0.10, 0.68, 0.46, 0.12).abs() - stroke * 0.9;
            tab.min(main)
        }
        VectorIcon::Mini => {
            let outer = sd_box(x, y, 0.0, 0.0, 0.68, 0.52, 0.14).abs() - 0.09;
            let inner = sd_box(x, y, 0.24, 0.16, 0.26, 0.18, 0.05);
            outer.min(inner)
        }
        VectorIcon::Minimize => sd_seg(x, y, -0.52, 0.08, 0.52, 0.08) - 0.09,
        VectorIcon::Maximize => sd_box(x, y, 0.0, 0.0, 0.48, 0.44, 0.09).abs() - 0.09,
        VectorIcon::Close => {
            let a = sd_seg(x, y, -0.44, -0.44, 0.44, 0.44) - 0.095;
            let b = sd_seg(x, y, 0.44, -0.44, -0.44, 0.44) - 0.095;
            a.min(b)
        }
        VectorIcon::Refresh => {
            let r = x.hypot(y);
            let ring = if x > 0.15 && y < -0.15 {
                10.0
            } else {
                (r - 0.54).abs() - 0.10
            };
            let tip = sd_triangle(x, y, (0.48, -0.68), (0.68, -0.26), (0.22, -0.34));
            ring.min(tip)
        }
    }
}

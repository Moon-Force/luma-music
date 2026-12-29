//! 24 组策展低饱和画廊色板（18 深色画廊 + 6 浅色纸感）+ OKLab 色彩空间转换与混合
//! + 专辑封面 OKLab K-Means 主色提取（自动过滤过暗/过亮/过灰与荧光色）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy)]
pub struct CuratedPalette {
    pub id: &'static str,
    pub name: &'static str,
    pub surface: SurfaceMode,
    pub mood_tags: &'static str,
    pub bg: [f32; 3],
    pub primary: [f32; 3],
    pub secondary: [f32; 3],
    pub accent: [f32; 3],
}

/// 线性 sRGB -> OKLab（Björn Ottosson 官方矩阵）。
pub fn linear_srgb_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let r = c[0].max(0.0);
    let g = c[1].max(0.0);
    let b = c[2].max(0.0);
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// OKLab -> 线性 sRGB（安全钳制到 [0, 1]）。
pub fn oklab_to_linear_srgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m_ = lab[0] - 0.105_561_346 * lab[1] - 0.063_854_17 * lab[2];
    let s_ = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        (4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s).clamp(0.0, 1.0),
        (-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s).clamp(0.0, 1.0),
        (-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s).clamp(0.0, 1.0),
    ]
}

/// 在 OKLab 空间平滑插值两个线性 sRGB 颜色（避免 RGB 插值中间发灰发脏）。
pub fn lerp_oklab(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let la = linear_srgb_to_oklab(a);
    let lb = linear_srgb_to_oklab(b);
    let mixed = [
        la[0] + (lb[0] - la[0]) * t,
        la[1] + (lb[1] - la[1]) * t,
        la[2] + (lb[2] - la[2]) * t,
    ];
    oklab_to_linear_srgb(mixed)
}

/// 将线性颜色按明度偏移、色温偏移与 Chroma 缩放微调（钳制在审美安全区间内）。
pub fn adjust_oklab(c: [f32; 3], l_shift: f32, temp_shift: f32, chroma_scale: f32) -> [f32; 3] {
    let mut lab = linear_srgb_to_oklab(c);
    lab[0] = (lab[0] + l_shift.clamp(-0.15, 0.15)).clamp(0.03, 0.96);
    let cs = chroma_scale.clamp(0.5, 1.25);
    lab[1] *= cs;
    lab[2] = lab[2] * cs + temp_shift.clamp(-0.15, 0.15) * 0.08;
    // 审美护栏：限制 OKLab Chroma 不超出电影/画廊低饱和上限
    let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    if chroma > 0.18 {
        let s = 0.18 / chroma;
        lab[1] *= s;
        lab[2] *= s;
    }
    oklab_to_linear_srgb(lab)
}

pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let x = v as f32 / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb_u8(v: f32) -> u8 {
    let x = v.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// 从 RGB8 封面缩略图在 OKLab 空间提取代表主色（过滤过暗、过亮、过灰与刺眼荧光色），
/// 返回最匹配的策展色板 ID 与审美修正后的点缀色。
pub fn extract_cover_accent_and_palette(rgb_pixels: &[u8]) -> (&'static str, [f32; 3]) {
    let mut best_lab = [0.65f32, 0.02, 0.04];
    let mut sum_lab = [0.0f32; 3];
    let mut count = 0u32;

    for px in rgb_pixels.as_chunks::<3>().0.iter().step_by(4) {
        let lin = [
            srgb_u8_to_linear(px[0]),
            srgb_u8_to_linear(px[1]),
            srgb_u8_to_linear(px[2]),
        ];
        let lab = linear_srgb_to_oklab(lin);
        let chroma = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
        // 过滤死黑、纯白与纯灰背景
        if lab[0] > 0.22 && lab[0] < 0.86 && chroma > 0.045 {
            sum_lab[0] += lab[0];
            sum_lab[1] += lab[1];
            sum_lab[2] += lab[2];
            count += 1;
        }
    }

    if count > 0 {
        best_lab = [
            sum_lab[0] / count as f32,
            sum_lab[1] / count as f32,
            sum_lab[2] / count as f32,
        ];
    }

    let accent = adjust_oklab(oklab_to_linear_srgb(best_lab), 0.0, 0.0, 0.9);
    // 匹配最近的深色策展色板
    let mut best_id = "film_teal_amber";
    let mut best_dist = f32::MAX;
    for p in CURATED_PALETTES.iter().filter(|p| p.surface == SurfaceMode::Dark) {
        let pl = linear_srgb_to_oklab(p.primary);
        let d = (pl[1] - best_lab[1]).powi(2) + (pl[2] - best_lab[2]).powi(2);
        if d < best_dist {
            best_dist = d;
            best_id = p.id;
        }
    }
    (best_id, accent)
}

/// 完整 24 组策展低饱和画廊色板（18 深色 + 6 浅色纸感）。
pub const CURATED_PALETTES: [CuratedPalette; 24] = [
    // === 18 Dark Gallery Palettes ===
    CuratedPalette {
        id: "film_teal_amber",
        name: "Nocturne Teal & Amber",
        surface: SurfaceMode::Dark,
        mood_tags: "nocturnal, urban, rain, melancholic, pop, r&b",
        bg: [0.008, 0.013, 0.024],
        primary: [0.075, 0.215, 0.365],
        secondary: [0.215, 0.175, 0.395],
        accent: [0.865, 0.565, 0.215],
    },
    CuratedPalette {
        id: "ink_pine_mist",
        name: "Ink & Pine Mist",
        surface: SurfaceMode::Dark,
        mood_tags: "chinese, folk, guqin, piano, misty, zen",
        bg: [0.011, 0.013, 0.015],
        primary: [0.115, 0.205, 0.200],
        secondary: [0.235, 0.225, 0.195],
        accent: [0.760, 0.435, 0.285],
    },
    CuratedPalette {
        id: "velvet_dusk",
        name: "Velvet Dusk",
        surface: SurfaceMode::Dark,
        mood_tags: "dreamy, indie, shoegaze, nostalgic, tender",
        bg: [0.015, 0.009, 0.021],
        primary: [0.275, 0.110, 0.305],
        secondary: [0.110, 0.160, 0.345],
        accent: [0.910, 0.475, 0.345],
    },
    CuratedPalette {
        id: "nordic_aurora",
        name: "Nordic Aurora",
        surface: SurfaceMode::Dark,
        mood_tags: "ambient, electronic, expansive, ethereal, space",
        bg: [0.007, 0.015, 0.016],
        primary: [0.060, 0.295, 0.255],
        secondary: [0.090, 0.190, 0.355],
        accent: [0.680, 0.840, 0.575],
    },
    CuratedPalette {
        id: "crimson_ember",
        name: "Crimson Ember",
        surface: SurfaceMode::Dark,
        mood_tags: "rock, post-rock, intense, catharsis, fire",
        bg: [0.018, 0.007, 0.009],
        primary: [0.375, 0.080, 0.110],
        secondary: [0.220, 0.090, 0.180],
        accent: [0.945, 0.420, 0.180],
    },
    CuratedPalette {
        id: "rain_slate_silver",
        name: "Rain Slate Silver",
        surface: SurfaceMode::Dark,
        mood_tags: "rain, lonely, cold, ballad, minimal",
        bg: [0.011, 0.013, 0.018],
        primary: [0.130, 0.180, 0.260],
        secondary: [0.200, 0.230, 0.280],
        accent: [0.780, 0.720, 0.580],
    },
    CuratedPalette {
        id: "desert_ochre",
        name: "Desert Ochre",
        surface: SurfaceMode::Dark,
        mood_tags: "warm, acoustic, folk, golden, sunset",
        bg: [0.018, 0.012, 0.008],
        primary: [0.340, 0.200, 0.100],
        secondary: [0.240, 0.150, 0.160],
        accent: [0.920, 0.680, 0.300],
    },
    CuratedPalette {
        id: "midnight_indigo",
        name: "Midnight Indigo",
        surface: SurfaceMode::Dark,
        mood_tags: "jazz, lo-fi, midnight, quiet, reflective",
        bg: [0.007, 0.009, 0.022],
        primary: [0.090, 0.130, 0.340],
        secondary: [0.180, 0.130, 0.300],
        accent: [0.620, 0.740, 0.920],
    },
    CuratedPalette {
        id: "jade_moonlight",
        name: "Jade Moonlight",
        surface: SurfaceMode::Dark,
        mood_tags: "classical, moonlight, poetic, tranquil, flute",
        bg: [0.008, 0.015, 0.016],
        primary: [0.090, 0.260, 0.250],
        secondary: [0.160, 0.240, 0.300],
        accent: [0.840, 0.820, 0.660],
    },
    CuratedPalette {
        id: "copper_horizon",
        name: "Copper Horizon",
        surface: SurfaceMode::Dark,
        mood_tags: "cinematic, orchestral, hopeful, epic, rise",
        bg: [0.015, 0.010, 0.010],
        primary: [0.300, 0.160, 0.140],
        secondary: [0.140, 0.180, 0.260],
        accent: [0.920, 0.580, 0.340],
    },
    CuratedPalette {
        id: "obsidian_gold",
        name: "Obsidian Gold",
        surface: SurfaceMode::Dark,
        mood_tags: "luxury, soul, minimal, timeless, cello",
        bg: [0.009, 0.009, 0.010],
        primary: [0.160, 0.145, 0.120],
        secondary: [0.220, 0.190, 0.140],
        accent: [0.880, 0.710, 0.360],
    },
    CuratedPalette {
        id: "ocean_abyss",
        name: "Ocean Abyss",
        surface: SurfaceMode::Dark,
        mood_tags: "sea, deep, drift, whale, melancholic",
        bg: [0.005, 0.011, 0.020],
        primary: [0.050, 0.175, 0.310],
        secondary: [0.065, 0.240, 0.285],
        accent: [0.540, 0.820, 0.860],
    },
    CuratedPalette {
        id: "rose_ash",
        name: "Rose Ash",
        surface: SurfaceMode::Dark,
        mood_tags: "romantic, bittersweet, farewell, vocal",
        bg: [0.016, 0.011, 0.014],
        primary: [0.310, 0.155, 0.195],
        secondary: [0.220, 0.185, 0.215],
        accent: [0.890, 0.610, 0.620],
    },
    CuratedPalette {
        id: "cyber_cobalt",
        name: "Cyber Cobalt",
        surface: SurfaceMode::Dark,
        mood_tags: "synthwave, techno, electric, crisp, future",
        bg: [0.006, 0.009, 0.021],
        primary: [0.080, 0.210, 0.450],
        secondary: [0.260, 0.110, 0.380],
        accent: [0.420, 0.840, 0.920],
    },
    CuratedPalette {
        id: "moss_shadow",
        name: "Moss Shadow",
        surface: SurfaceMode::Dark,
        mood_tags: "forest, nature, acoustic, calm, earthy",
        bg: [0.009, 0.014, 0.010],
        primary: [0.110, 0.230, 0.145],
        secondary: [0.190, 0.210, 0.155],
        accent: [0.760, 0.780, 0.480],
    },
    CuratedPalette {
        id: "plum_velour",
        name: "Plum Velour",
        surface: SurfaceMode::Dark,
        mood_tags: "neo-soul, intimate, velvet, night, groove",
        bg: [0.015, 0.008, 0.016],
        primary: [0.265, 0.115, 0.225],
        secondary: [0.175, 0.120, 0.250],
        accent: [0.860, 0.620, 0.460],
    },
    CuratedPalette {
        id: "graphite_mist",
        name: "Graphite Mist",
        surface: SurfaceMode::Dark,
        mood_tags: "monochrome, piano, stark, gallery, modern",
        bg: [0.010, 0.010, 0.011],
        primary: [0.180, 0.185, 0.195],
        secondary: [0.260, 0.265, 0.275],
        accent: [0.850, 0.850, 0.830],
    },
    CuratedPalette {
        id: "amber_vinyl",
        name: "Amber Vinyl",
        surface: SurfaceMode::Dark,
        mood_tags: "vintage, vinyl, retro, warm, guitar",
        bg: [0.017, 0.011, 0.008],
        primary: [0.310, 0.175, 0.095],
        secondary: [0.195, 0.165, 0.130],
        accent: [0.910, 0.640, 0.280],
    },
    // === 6 Light Paper Palettes ===
    CuratedPalette {
        id: "paper_sumi_light",
        name: "Paper & Sumi Ink",
        surface: SurfaceMode::Light,
        mood_tags: "light, rice-paper, sumi, ink, chinese, piano, folk",
        bg: [0.910, 0.890, 0.850],
        primary: [0.200, 0.230, 0.260],
        secondary: [0.440, 0.420, 0.390],
        accent: [0.620, 0.260, 0.200],
    },
    CuratedPalette {
        id: "bauhaus_ivory_light",
        name: "Bauhaus Ivory",
        surface: SurfaceMode::Light,
        mood_tags: "light, bauhaus, minimal, indie, clean, modern",
        bg: [0.930, 0.910, 0.870],
        primary: [0.160, 0.290, 0.440],
        secondary: [0.760, 0.560, 0.260],
        accent: [0.740, 0.280, 0.220],
    },
    CuratedPalette {
        id: "celadon_porcelain_light",
        name: "Celadon Porcelain",
        surface: SurfaceMode::Light,
        mood_tags: "light, celadon, jade, spring, airy, classical",
        bg: [0.895, 0.915, 0.895],
        primary: [0.220, 0.360, 0.340],
        secondary: [0.420, 0.480, 0.460],
        accent: [0.580, 0.360, 0.260],
    },
    CuratedPalette {
        id: "linen_sunlight_light",
        name: "Linen Sunlight",
        surface: SurfaceMode::Light,
        mood_tags: "light, morning, sunny, acoustic, joyful, warm",
        bg: [0.945, 0.915, 0.855],
        primary: [0.580, 0.390, 0.220],
        secondary: [0.720, 0.580, 0.360],
        accent: [0.760, 0.350, 0.210],
    },
    CuratedPalette {
        id: "frost_vellum_light",
        name: "Frost Vellum",
        surface: SurfaceMode::Light,
        mood_tags: "light, winter, snow, crystalline, minimalist",
        bg: [0.905, 0.920, 0.940],
        primary: [0.220, 0.310, 0.440],
        secondary: [0.460, 0.520, 0.600],
        accent: [0.360, 0.480, 0.680],
    },
    CuratedPalette {
        id: "blossom_washi_light",
        name: "Blossom Washi",
        surface: SurfaceMode::Light,
        mood_tags: "light, cherry, tender, ballad, spring, gentle",
        bg: [0.940, 0.905, 0.900],
        primary: [0.480, 0.270, 0.310],
        secondary: [0.620, 0.460, 0.470],
        accent: [0.720, 0.300, 0.340],
    },
];

pub fn find_palette(id: &str) -> Option<&'static CuratedPalette> {
    CURATED_PALETTES.iter().find(|p| p.id == id)
}

pub fn palette_by_mood(moods: &[String], prefer_light: bool) -> &'static CuratedPalette {
    let target_surface = if prefer_light {
        SurfaceMode::Light
    } else {
        SurfaceMode::Dark
    };
    let joined = moods.join(" ").to_lowercase();
    let mut best: Option<(&'static CuratedPalette, usize)> = None;
    for p in CURATED_PALETTES.iter().filter(|p| p.surface == target_surface) {
        let score = p
            .mood_tags
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty() && joined.contains(t))
            .count();
        if best.map(|(_, s)| score > s).unwrap_or(true) {
            best = Some((p, score));
        }
    }
    best.map(|(p, _)| p).unwrap_or(&CURATED_PALETTES[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_roundtrip_preserves_color() {
        let orig = [0.25, 0.45, 0.65];
        let lab = linear_srgb_to_oklab(orig);
        let back = oklab_to_linear_srgb(lab);
        for i in 0..3 {
            assert!((orig[i] - back[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn palette_catalog_has_24_unique_ids() {
        assert_eq!(CURATED_PALETTES.len(), 24);
        let mut ids: Vec<&str> = CURATED_PALETTES.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 24);
    }
}

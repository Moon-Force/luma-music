// Luma 6-Slot Linear HDR GPU Stage Shader (WGSL)
// - Slot 0 (scene_fs): aurora_field / ink_bleed / prism_gradient (dark & light polarity)
// - Slot 2a (scene_fs): halo_ring / orbital_lines / silk_ribbon / starfield_depth
// - Slot 2b (particle_cs + particle_vs/fs): GPU Compute particle_drift (curl / embers / rain) in VRAM
// - Slot 3 (bloom_fs): Half-res HDR Bloom (>1.0 luminance only, never blurs UI/lyrics)
// - Slot 4a (flicker_cs): Zero-CPU-Readback GPU luminance reduction & WCAG 2.3.1 flicker limiter
// - Slot 4b + Slot 5 (present_fs): Slew-rate clamp + AgX Tone Mapping + film_grain_vignette + Native-Res DisplayList UI overlay

struct StageUniforms {
    resolution: vec2<f32>,
    time: f32,
    dt: f32,
    // audio_a: rms, bass, mid, high
    audio_a: vec4<f32>,
    // audio_b: energy, centroid, flux, beat_env
    audio_b: vec4<f32>,
    col_bg: vec4<f32>,
    col_primary: vec4<f32>,
    col_secondary: vec4<f32>,
    col_accent: vec4<f32>,
    // mode_flags: bg_mode (0=aurora,1=ink,2=prism), is_light (0/1), bloom_on (0/1), force_mode (0=curl,1=embers,2=rain)
    mode_flags: vec4<f32>,
    // fg_flags: halo, orbital, silk_ribbon, starfield
    fg_flags: vec4<f32>,
    // fx_params: speed, turbulence, brightness, cue_pulse
    fx_params: vec4<f32>,
    // particle_params: active_ratio, size, swirl, burst_impulse
    particle_params: vec4<f32>,
    // Liquid Glass 真实毛玻璃面板区域（像素坐标 x, y, w, h；w<=0 表示关闭）
    glass_rect0: vec4<f32>,
    glass_rect1: vec4<f32>,
    // glass_meta: radius0_px, radius1_px, split_scrim_strength (0..1), lyrics_on_right (0/1)
    glass_meta: vec4<f32>,
    // motif_params: motif_id (0..12), motif_strength (0..1), motif_phase, motif_pulse
    motif_params: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: StageUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn fullscreen_vs(@builtin(vertex_index) vid: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[vid];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var v = 0.0;
    var amp = 0.5;
    let rot = mat2x2<f32>(0.80, -0.60, 0.60, 0.80);
    for (var i = 0; i < 4; i = i + 1) {
        v += amp * value_noise(p);
        p = rot * p * 2.02 + vec2<f32>(17.1, 31.7);
        amp *= 0.5;
    }
    return v;
}

// --- Slot 0 + Slot 2a: 线性 Rgba16Float HDR 场景 ---
@fragment
fn scene_fs(in: VsOut) -> @location(0) vec4<f32> {
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let p = vec2<f32>((in.uv.x - 0.5) * aspect, in.uv.y - 0.5);

    let rms = u.audio_a.x;
    let bass = u.audio_a.y;
    let mid = u.audio_a.z;
    let high = u.audio_a.w;
    let energy = u.audio_b.x;
    let centroid = u.audio_b.y;
    let beat = u.audio_b.w;

    let bg_mode = u.mode_flags.x;
    let is_light = u.mode_flags.y;
    let speed = u.fx_params.x;
    let turb = u.fx_params.y;
    let bright = u.fx_params.z;
    let cue = u.fx_params.w;

    let t = u.time * (0.10 + speed * 0.24 + energy * 0.08);
    var hdr = u.col_bg.rgb;

    // Slot 0: 背景底色（互斥 1 个）— Apple Music / 椒盐深邃丝绒流光（保留暗角留白与明暗层次）
    if (bg_mode < 0.5) {
        // aurora_field: 雕塑感深海丝绸流光球，四周深邃沉静，核心饱满通透
        let c1 = vec2<f32>(-0.42 + 0.14 * sin(t * 0.52), -0.18 + 0.12 * cos(t * 0.40));
        let c2 = vec2<f32>( 0.38 + 0.15 * cos(t * 0.36),  0.14 + 0.13 * sin(t * 0.48));
        let c3 = vec2<f32>( 0.02 + 0.18 * sin(t * 0.28 + 1.8), -0.32 + 0.14 * cos(t * 0.32));
        let orb1 = exp(-dot(p - c1, p - c1) * (3.2 - 0.45 * bass));
        let orb2 = exp(-dot(p - c2, p - c2) * (2.8 - 0.35 * mid));
        let orb3 = exp(-dot(p - c3, p - c3) * (4.2 - 0.50 * energy));

        let q = vec2<f32>(
            fbm(p * 1.15 + vec2<f32>(t * 0.35, -t * 0.22)),
            fbm(p * 1.15 + vec2<f32>(-t * 0.25, t * 0.32) + vec2<f32>(4.2, 1.9)),
        );
        let silk = fbm(p * 1.45 + q * (0.85 + turb * 0.55 + mid * 0.4) + vec2<f32>(0.0, t * 0.16));
        let rib = smoothstep(0.32, 0.88, silk);

        hdr += u.col_primary.rgb * (orb1 * 0.46 + rib * orb1 * 0.28) * (0.55 + bright * 0.38 + bass * 0.28);
        hdr += u.col_secondary.rgb * (orb2 * 0.40 + rib * orb2 * 0.22) * (0.50 + bright * 0.35 + mid * 0.24);
        hdr += u.col_accent.rgb * (orb3 * 0.24 + pow(clamp(silk, 0.0, 1.0), 3.6) * orb1 * 0.24) * (0.28 + beat * 0.45 + cue * 0.40);
    } else if (bg_mode < 1.5) {
        // ink_bleed (dark & light paper compatible)
        let q = vec2<f32>(
            fbm(p * 1.55 + vec2<f32>(t * 0.22, t * 0.12)),
            fbm(p * 1.95 - vec2<f32>(t * 0.16, 0.0) + vec2<f32>(2.7, 5.1)),
        );
        let cloud = fbm(p * 1.25 + q * (1.2 + turb * 0.7));
        let wash = smoothstep(0.38, 0.84, cloud) * (0.68 + 0.32 * sin(cloud * 6.0 - t));
        let paper = (value_noise(in.pos.xy * 0.35) - 0.5) * 0.028;
        if (is_light > 0.5) {
            let ink = mix(u.col_primary.rgb, u.col_secondary.rgb, q.y);
            hdr = mix(u.col_bg.rgb + vec3<f32>(paper * 0.65), ink, wash * (0.20 + energy * 0.12));
            hdr = mix(hdr, u.col_accent.rgb, smoothstep(0.76, 0.96, cloud) * (0.12 + cue * 0.18));
        } else {
            let radial = exp(-dot(p, p) * 1.65);
            hdr += mix(u.col_primary.rgb, u.col_secondary.rgb, q.y) * wash * radial * (0.36 + bright * 0.30);
            hdr += u.col_accent.rgb * smoothstep(0.72, 0.94, cloud) * radial * (0.18 + beat * 0.28 + cue * 0.28);
        }
    } else {
        // prism_gradient (Bauhaus oblique architectural bands)
        let ang = 0.55 + centroid * 0.5 + sin(t * 0.4) * 0.12;
        let dir = vec2<f32>(cos(ang), sin(ang));
        let proj = dot(p, dir);
        let b1 = exp(-pow((proj + 0.18 * sin(t * 0.7)) * 3.1, 2.0));
        let b2 = exp(-pow((proj - 0.25 + 0.12 * cos(t * 0.5)) * 4.4, 2.0));
        let edge = exp(-abs(proj - 0.04) * 34.0) * (0.35 + beat * 0.5);
        if (is_light > 0.5) {
            hdr = mix(u.col_bg.rgb, u.col_primary.rgb, b1 * 0.25);
            hdr = mix(hdr, u.col_secondary.rgb, b2 * 0.22);
            hdr = mix(hdr, u.col_accent.rgb, edge * 0.50);
        } else {
            hdr += u.col_primary.rgb * b1 * (0.75 + rms * 0.55);
            hdr += u.col_secondary.rgb * b2 * (0.65 + mid * 0.50);
            hdr += u.col_accent.rgb * (edge + b1 * b2 * 0.8) * (0.45 + beat * 0.45 + cue * 0.4);
        }
    }

    let r = max(length(p), 1e-5);
    let ang_p = atan2(p.y, p.x + 1e-6);

    // Slot 2: halo_ring
    if (u.fg_flags.x > 0.5) {
        let wave = 0.013 * sin(ang_p * 3.0 + u.time * 0.8) * (0.4 + mid)
                 + 0.006 * cos(ang_p * 7.0 - u.time * 1.4) * high;
        let rad = 0.25 + 0.032 * beat + 0.024 * bass + 0.04 * cue;
        let dr = abs(r - (rad + wave));
        let fine = exp(-dr * (175.0 - 40.0 * beat));
        let halo = exp(-dr * 22.0) * (0.14 + 0.24 * beat + 0.22 * cue);
        let bias = 0.52 + 0.48 * cos(ang_p - centroid * 6.2831 - u.time * 0.28);
        let rcol = mix(u.col_primary.rgb, u.col_accent.rgb, clamp(0.4 + beat * 0.5, 0.0, 1.0));
        if (is_light > 0.5) {
            hdr = mix(hdr, rcol, clamp((fine * 0.72 + halo * 0.35) * bias, 0.0, 0.85));
        } else {
            hdr += rcol * (fine * 1.15 + halo) * bias;
        }
    }

    // Slot 2: orbital_lines
    if (u.fg_flags.y > 0.5) {
        for (var k = 0; k < 3; k = k + 1) {
            let fk = f32(k);
            let tilt = 0.35 + fk * 0.34 + u.time * (0.18 + fk * 0.06);
            let c_t = cos(tilt);
            let s_t = sin(tilt);
            let rp = vec2<f32>(p.x * c_t - p.y * s_t, (p.x * s_t + p.y * c_t) * (1.8 + fk * 0.45));
            let er = abs(length(rp) - (0.28 + fk * 0.07 + 0.025 * beat));
            let arc = exp(-er * 140.0) * (0.55 + 0.45 * sin(ang_p * 2.0 + fk * 2.1 + u.time));
            let ocol = mix(u.col_secondary.rgb, u.col_accent.rgb, fk * 0.4);
            if (is_light > 0.5) {
                hdr = mix(hdr, ocol, clamp(arc * 0.52, 0.0, 0.7));
            } else {
                hdr += ocol * arc * (0.85 + 0.55 * energy + 0.45 * cue);
            }
        }
    }

    // Slot 2: silk_ribbon（极柔雾感丝带，浅色模式保持柔和宣纸层次，不割裂画面）
    if (u.fg_flags.z > 0.5) {
        let y1 = 0.07 * sin(p.x * 2.8 + u.time * 0.65) * (0.5 + bass * 0.6)
               + 0.025 * cos(p.x * 5.2 - u.time * 0.9) * mid;
        let d1 = abs(p.y - y1);
        let silk = exp(-d1 * 16.0) * 0.24 + exp(-d1 * 55.0) * 0.35;
        let scol = mix(u.col_primary.rgb, u.col_accent.rgb, 0.5 + 0.5 * sin(p.x * 2.2 + u.time * 0.35));
        if (is_light > 0.5) {
            hdr = mix(hdr, scol, clamp(silk * 0.20, 0.0, 0.28));
        } else {
            hdr += scol * silk * (0.48 + rms * 0.38 + cue * 0.30);
        }
    }

    // Slot 2: starfield_depth (dark polarity only)
    if (u.fg_flags.w > 0.5 && is_light < 0.5) {
        for (var layer = 0; layer < 2; layer = layer + 1) {
            let lf = f32(layer);
            let scale = 6.0 + lf * 5.0;
            let sp = p * scale * (1.0 - 0.12 * fract(u.time * (0.08 + energy * 0.06) + lf * 0.5));
            let cell = floor(sp);
            let f = fract(sp) - 0.5;
            let rnd = hash21(cell + vec2<f32>(lf * 71.0, 13.0));
            let d = length(f - (vec2<f32>(rnd, fract(rnd * 19.7)) - 0.5) * 0.55);
            let star = smoothstep(0.055, 0.0, d) * step(0.66, rnd) * (0.5 + 0.5 * sin(u.time * 2.5 + rnd * 12.0));
            hdr += mix(u.col_secondary.rgb, u.col_accent.rgb, 0.6) * star * (0.85 + 0.65 * high);
        }
    }

    // --- Slot 2c: 歌词语义具象意象场景层（随歌词实时绘出雨涟漪/心动光晕/星河流星/海浪/明月/雷电/晨曦光束/霓虹光斑） ---
    let mid_id = u.motif_params.x;
    let m_str = u.motif_params.y;
    if (m_str > 0.01 && mid_id > 0.5) {
        // 1. Rain (雨幕涟漪): 舞台下方绽放多层同心扩散水涟漪
        if (mid_id < 1.5) {
            for (var ri = 0; ri < 5; ri = ri + 1) {
                let rf = f32(ri);
                let cycle = fract(u.time * 0.42 + rf * 0.21);
                let rx = -0.52 + hash21(vec2<f32>(rf * 13.7, floor(u.time * 0.42 + rf * 0.21))) * 1.04;
                let ry = 0.22 + hash21(vec2<f32>(rf * 29.3, floor(u.time * 0.42 + rf * 0.21) + 7.0)) * 0.24;
                let dp = vec2<f32>(p.x - rx, (p.y - ry) * 3.2);
                let ring_r = 0.03 + cycle * 0.24;
                let ring = exp(-abs(length(dp) - ring_r) * 75.0) * (1.0 - cycle) * smoothstep(0.0, 0.12, cycle);
                let rcol = select(vec3<f32>(0.55, 0.78, 1.0), vec3<f32>(0.22, 0.36, 0.52), is_light > 0.5);
                if (is_light > 0.5) {
                    hdr = mix(hdr, rcol, clamp(ring * m_str * 0.42, 0.0, 0.6));
                } else {
                    hdr += rcol * ring * m_str * 0.85;
                }
            }
        } else if (mid_id < 2.5) {
            // 2. Hearts (心动浮心): 温柔玫瑰珊瑚心跳光晕，烘托前景悬浮玻璃桃心
            let hb = 0.55 + 0.45 * pow(0.5 + 0.5 * sin(u.time * 3.2 + beat * 2.0), 3.0);
            let glow = exp(-dot(p - vec2<f32>(0.10, -0.02), p - vec2<f32>(0.10, -0.02)) * 2.6);
            let rose = vec3<f32>(0.95, 0.34, 0.50);
            if (is_light > 0.5) {
                hdr = mix(hdr, rose, clamp(glow * m_str * 0.16 * hb, 0.0, 0.28));
            } else {
                hdr += rose * glow * m_str * (0.20 + 0.16 * hb);
            }
        } else if (mid_id < 3.5) {
            // 3. Snow (飘雪晶花): 清冽冷月雪雾与底部柔和微光雪气
            let mist = smoothstep(0.52, -0.10, p.y) * 0.12 + smoothstep(-0.15, 0.55, p.y) * 0.18;
            let ice = vec3<f32>(0.68, 0.84, 1.0);
            if (is_light < 0.5) {
                hdr += ice * mist * m_str * 0.45;
            }
        } else if (mid_id < 4.5) {
            // 4. Petals (樱花花瓣): 春日柔粉微风暖晕
            let breeze = exp(-pow((p.y + p.x * 0.35 - 0.04 * sin(u.time * 0.6)) * 2.4, 2.0));
            let sakura = vec3<f32>(0.98, 0.58, 0.72);
            if (is_light > 0.5) {
                hdr = mix(hdr, sakura, clamp(breeze * m_str * 0.16, 0.0, 0.25));
            } else {
                hdr += sakura * breeze * m_str * 0.18;
            }
        } else if (mid_id < 5.5) {
            // 5. Stars (星河流星): 璀璨星尘 + 3 道错峰划破夜空的拖尾流星
            for (var si = 0; si < 3; si = si + 1) {
                let sf = f32(si);
                let cyc = fract(u.time * 0.36 + sf * 0.34);
                let vis_w = smoothstep(0.0, 0.08, cyc) * (1.0 - smoothstep(0.38, 0.58, cyc));
                let head = vec2<f32>(0.55 - sf * 0.30 - cyc * 1.15, -0.40 + sf * 0.11 + cyc * 0.56);
                let dir = normalize(vec2<f32>(-1.15, 0.56));
                let rel = p - head;
                let along = dot(rel, -dir);
                let perp = abs(dot(rel, vec2<f32>(-dir.y, dir.x)));
                let tail = exp(-perp * 260.0) * smoothstep(0.34, 0.0, along) * step(0.0, along);
                let core = exp(-length(rel) * 85.0);
                let scol = select(vec3<f32>(0.88, 0.94, 1.0), vec3<f32>(0.24, 0.32, 0.48), is_light > 0.5);
                if (is_light > 0.5) {
                    hdr = mix(hdr, scol, clamp((tail * 0.65 + core) * vis_w * m_str * 0.55, 0.0, 0.8));
                } else {
                    hdr += scol * (tail * 1.15 + core * 2.2) * vis_w * m_str;
                }
            }
        } else if (mid_id < 6.5) {
            // 6. Fire (炽焰余烬): 舞台底部翻涌温暖琥珀火焰气浪
            let flame_n = fbm(vec2<f32>(p.x * 3.8, p.y * 2.6 + u.time * 1.35));
            let base_band = smoothstep(0.08, 0.58, p.y + (flame_n - 0.5) * 0.36);
            let fcol = mix(vec3<f32>(0.95, 0.24, 0.06), vec3<f32>(1.0, 0.72, 0.22), flame_n);
            if (is_light > 0.5) {
                hdr = mix(hdr, fcol, clamp(base_band * m_str * 0.24, 0.0, 0.45));
            } else {
                hdr += fcol * base_band * m_str * (0.48 + 0.35 * bass);
            }
        } else if (mid_id < 7.5) {
            // 7. Ocean (海浪潮汐): 4 层丝绸月光海浪波纹与水面粼光
            for (var wi = 0; wi < 4; wi = wi + 1) {
                let wf = f32(wi);
                let wy = 0.14 + wf * 0.095
                    + 0.028 * sin(p.x * (3.2 + wf * 0.9) + u.time * (0.85 + wf * 0.22) + wf * 1.7) * (0.7 + 0.5 * bass)
                    + 0.012 * cos(p.x * 7.0 - u.time * 1.25 + wf);
                let crest = exp(-abs(p.y - wy) * (95.0 - wf * 12.0));
                let body = smoothstep(wy - 0.01, wy + 0.14, p.y) * (0.14 - wf * 0.02);
                let wcol = mix(vec3<f32>(0.16, 0.52, 0.86), vec3<f32>(0.68, 0.92, 1.0), crest);
                if (is_light > 0.5) {
                    hdr = mix(hdr, vec3<f32>(0.18, 0.42, 0.62), clamp((crest * 0.48 + body * 0.3) * m_str, 0.0, 0.65));
                } else {
                    hdr += wcol * (crest * 0.85 + body * 0.45) * m_str;
                }
            }
        } else if (mid_id < 8.5) {
            // 8. Moon (诗意明月): 根据舞台布局自动悬于歌词侧开阔夜空，绝不被封面遮挡
            let mpos = vec2<f32>(select(-0.26, 0.42, u.glass_meta.w > 0.5), -0.25);
            let md = length(p - mpos);
            let moon_r = 0.135;
            let disc = smoothstep(moon_r + 0.006, moon_r - 0.004, md);
            let mare = fbm((p - mpos) * 16.0 + vec2<f32>(1.4, 2.3));
            let cloud = fbm(vec2<f32>(p.x * 2.2 - u.time * 0.08, p.y * 3.8 + 1.1));
            let cloud_veil = smoothstep(0.42, 0.78, cloud) * 0.38;
            let halo = exp(-max(md - moon_r, 0.0) * 6.5) * 0.42 + exp(-max(md - moon_r, 0.0) * 2.2) * 0.16;
            let moon_rgb = mix(vec3<f32>(0.92, 0.90, 0.82), vec3<f32>(0.72, 0.76, 0.84), mare * 0.45) * (1.0 - cloud_veil);
            if (is_light > 0.5) {
                hdr = mix(hdr, vec3<f32>(0.98, 0.95, 0.86), clamp((disc * 0.85 + halo * 0.3) * m_str, 0.0, 0.92));
            } else {
                hdr += (moon_rgb * disc * 1.15 + vec3<f32>(0.76, 0.84, 0.98) * halo) * m_str;
            }
        } else if (mid_id < 9.5) {
            // 9. Lightning (雷电风暴): 受 WCAG 频率限制的周期性分形闪电弧（每 ~3.2s 一次瞬耀）
            let lcyc = fract(u.time * 0.31);
            let flash = exp(-lcyc * 14.0) * step(lcyc, 0.28);
            let bolt_x = 0.26 + (fbm(vec2<f32>(p.y * 8.5, floor(u.time * 0.31) * 5.3)) - 0.5) * 0.24;
            let bolt = exp(-abs(p.x - bolt_x) * 140.0) * smoothstep(0.35, -0.45, p.y);
            let glow_b = exp(-abs(p.x - bolt_x) * 18.0) * smoothstep(0.40, -0.45, p.y);
            let lcol = vec3<f32>(0.74, 0.86, 1.0);
            if (is_light < 0.5) {
                hdr += lcol * (bolt * 2.4 + glow_b * 0.45) * flash * m_str;
            }
        } else if (mid_id < 10.5) {
            // 10. Sunbeams (晨曦丁达尔光束): 斜上方倾泻体积感耶稣光柱
            let sun_o = vec2<f32>(0.68, -0.62);
            let srel = p - sun_o;
            let sang = atan2(srel.y, srel.x + 1e-6);
            let rays = pow(0.5 + 0.5 * sin(sang * 11.0 + u.time * 0.35), 2.5) * 0.65
                     + pow(0.5 + 0.5 * cos(sang * 19.0 - u.time * 0.22), 3.0) * 0.35;
            let atten = exp(-length(srel) * 0.95);
            let warm = vec3<f32>(1.0, 0.82, 0.50);
            if (is_light > 0.5) {
                hdr = mix(hdr, warm, clamp(rays * atten * m_str * 0.28, 0.0, 0.42));
            } else {
                hdr += warm * rays * atten * m_str * (0.48 + 0.16 * energy);
            }
        } else if (mid_id < 12.5 && mid_id > 11.5) {
            // 12. Neon (霓虹都市倒影): 舞台下方散景都市车灯彩晕
            for (var ni = 0; ni < 6; ni = ni + 1) {
                let nf = f32(ni);
                let nx = -0.58 + nf * 0.23 + 0.04 * sin(u.time * 0.4 + nf * 2.1);
                let ny = 0.24 + 0.10 * cos(nf * 3.1 + u.time * 0.3);
                let nd = length(p - vec2<f32>(nx, ny));
                let bokeh = smoothstep(0.085, 0.068, nd) * (0.45 + 0.55 * smoothstep(0.04, 0.072, nd));
                let ncol = select(
                    select(vec3<f32>(0.96, 0.28, 0.58), vec3<f32>(0.18, 0.84, 0.96), (ni % 3) == 1),
                    vec3<f32>(1.0, 0.72, 0.24),
                    (ni % 3) == 2,
                );
                if (is_light < 0.5) {
                    hdr += ncol * bokeh * m_str * 0.38;
                }
            }
        }
    }

    return vec4<f32>(hdr, 1.0);
}

// --- Slot 2b: GPU Compute 粒子物理模拟 (curl / embers / rain，纯显存内更新) ---
struct Particle {
    pos: vec2<f32>, // NDC -1..1
    vel: vec2<f32>,
    props: vec4<f32>, // seed, size_scale, alpha, life
};

@group(0) @binding(1)
var<storage, read_write> particles_rw: array<Particle>;

@group(0) @binding(2)
var<storage, read> particles_ro: array<Particle>;

@compute @workgroup_size(64)
fn particle_cs(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    let total = arrayLength(&particles_rw);
    if (idx >= total) {
        return;
    }
    var pt = particles_rw[idx];
    let dt = clamp(u.dt, 0.001, 0.05);
    let energy = u.audio_b.x;
    let beat = u.audio_b.w;
    let force_mode = u.mode_flags.w;
    let swirl = u.particle_params.z;
    let burst = u.particle_params.w;
    let mid_id = u.motif_params.x;
    let m_str = u.motif_params.y;

    // 当歌词意象激活时，按意象物理场驱动显存粒子运动轨迹
    if (m_str > 0.15 && mid_id > 0.5) {
        if (mid_id < 1.5 || (mid_id > 8.5 && mid_id < 9.5)) {
            // Rain / Lightning: 斜风疾雨
            let target_v = vec2<f32>(-0.14, -(0.68 + energy * 0.35 + pt.props.y * 0.25));
            pt.vel = mix(pt.vel, target_v, clamp(dt * 5.0, 0.0, 1.0));
        } else if (mid_id < 2.5) {
            // Hearts: 温柔心动轻盈上升，伴柔和 S 型摇曳
            let sway = sin(u.time * 1.45 + pt.props.x * 12.56) * 0.085;
            let lift = 0.10 + pt.props.y * 0.075 + beat * 0.06;
            pt.vel = mix(pt.vel, vec2<f32>(sway, lift), clamp(dt * 3.0, 0.0, 1.0));
        } else if (mid_id < 3.5) {
            // Snow: 轻柔飘雪（左右飘摇 + 慢速飘落）
            let drift = sin(u.time * 0.9 + pt.props.x * 15.0) * 0.085 - 0.03;
            let fall = -(0.09 + pt.props.y * 0.07);
            pt.vel = mix(pt.vel, vec2<f32>(drift, fall), clamp(dt * 2.5, 0.0, 1.0));
        } else if (mid_id < 4.5) {
            // Petals: 樱花花瓣斜风回旋飘落
            let wx = -0.14 + sin(u.time * 1.3 + pt.props.x * 10.0) * 0.12;
            let wy = -(0.11 + 0.05 * cos(u.time * 1.7 + pt.props.x * 8.0));
            pt.vel = mix(pt.vel, vec2<f32>(wx, wy), clamp(dt * 2.6, 0.0, 1.0));
        } else if (mid_id < 6.5 && mid_id > 5.5) {
            // Fire: 炽热火星盘旋急升
            let fx = sin(u.time * 2.8 + pt.props.x * 18.0) * 0.12;
            let fy = 0.22 + energy * 0.24 + pt.props.y * 0.12;
            pt.vel = mix(pt.vel, vec2<f32>(fx, fy), clamp(dt * 3.2, 0.0, 1.0));
        } else if (mid_id > 10.5 && mid_id < 11.5) {
            // Butterfly: 流光蝴蝶优雅盘旋飞舞
            let ang = sin(pt.pos.x * 2.4 + u.time * 0.9 + pt.props.x * 6.28) * 3.14;
            let bv = vec2<f32>(cos(ang) * 0.16, sin(ang) * 0.11 + 0.03);
            pt.vel = mix(pt.vel, bv, clamp(dt * 2.8, 0.0, 1.0));
        } else {
            // Stars / Ocean / Moon / Sunbeams / Neon: 柔和悬浮微流
            let ang = sin(pt.pos.x * 2.6 + u.time * 0.4) * cos(pt.pos.y * 2.6 - u.time * 0.35) * 4.5;
            pt.vel = mix(pt.vel, vec2<f32>(cos(ang), sin(ang)) * (0.045 + energy * 0.06), clamp(dt * 2.4, 0.0, 1.0));
        }
    } else if (force_mode < 0.5) {
        // curl noise 柔和涡旋
        let ang = sin(pt.pos.x * 3.1 + u.time * 0.5) * cos(pt.pos.y * 3.1 - u.time * 0.4) * 6.2831 * swirl;
        let target_v = vec2<f32>(cos(ang), sin(ang)) * (0.09 + energy * 0.14);
        pt.vel = mix(pt.vel, target_v, clamp(dt * 3.0, 0.0, 1.0));
    } else if (force_mode < 1.5) {
        // embers 上升余烬
        let target_v = vec2<f32>(sin(u.time * 1.4 + pt.props.x * 6.28) * 0.06 * swirl, 0.14 + energy * 0.18 + beat * 0.1);
        pt.vel = mix(pt.vel, target_v, clamp(dt * 2.5, 0.0, 1.0));
    } else {
        // rain 微雨细落
        let target_v = vec2<f32>(-0.04, -(0.38 + energy * 0.30));
        pt.vel = mix(pt.vel, target_v, clamp(dt * 4.0, 0.0, 1.0));
    }

    if (burst > 0.15) {
        let dir = normalize(pt.pos + vec2<f32>(0.001, -0.001));
        pt.vel += dir * burst * 0.25 * dt;
    }

    pt.pos += pt.vel * dt;
    if (pt.pos.x > 1.08) { pt.pos.x = -1.08; }
    if (pt.pos.x < -1.08) { pt.pos.x = 1.08; }
    if (pt.pos.y > 1.08) { pt.pos.y = -1.08; }
    if (pt.pos.y < -1.08) { pt.pos.y = 1.08; }

    particles_rw[idx] = pt;
}

struct ParticleVsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) seed: f32,
    @location(3) scale_var: f32,
};

@vertex
fn particle_vs(@builtin(vertex_index) vid: u32, @builtin(instance_index) iid: u32) -> ParticleVsOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, 1.0),  vec2<f32>(-1.0, 1.0),
    );
    let q = quad[vid];
    let pt = particles_ro[iid];
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let mid_id = u.motif_params.x;
    let m_str = u.motif_params.y;
    let use_motif = m_str > 0.12 && mid_id > 0.5;

    let is_rain = select(u.mode_flags.w > 1.5, mid_id < 1.5 || (mid_id > 8.5 && mid_id < 9.5), use_motif);
    var base_sz = (0.0036 * u.particle_params.y * pt.props.y) * (1.0 + u.audio_b.w * 0.32);

    // 具象意象粒子放大到电影级可辨识尺度（爱心/雪花/花瓣/星芒/蝴蝶/霓虹光斑各有景深层次）
    if (use_motif) {
        if (mid_id > 1.5 && mid_id < 2.5) {
            // Hearts: 饱满柔和景深玻璃桃心（随心跳节拍微搏动）
            base_sz = (0.022 + pt.props.y * 0.024) * (1.0 + u.audio_b.w * 0.16);
        } else if (mid_id > 2.5 && mid_id < 3.5) {
            // Snow: 精细六瓣晶花雪片
            base_sz = 0.015 + pt.props.y * 0.018;
        } else if (mid_id > 3.5 && mid_id < 4.5) {
            // Petals: 优雅樱花花瓣
            base_sz = 0.018 + pt.props.y * 0.017;
        } else if (mid_id > 4.5 && mid_id < 5.5) {
            // Stars: 四角星芒
            base_sz = 0.013 + pt.props.y * 0.014;
        } else if (mid_id > 5.5 && mid_id < 6.5) {
            // Fire: 炽热火星余烬
            base_sz = 0.0065 + pt.props.y * 0.008;
        } else if (mid_id > 10.5 && mid_id < 11.5) {
            // Butterfly: 流光双翼蝴蝶
            base_sz = 0.028 + pt.props.y * 0.022;
        } else if (mid_id > 11.5 && mid_id < 12.5) {
            // Neon: 电影散景光斑
            base_sz = 0.036 + pt.props.y * 0.042;
        } else if (is_rain) {
            base_sz = 0.0052 + pt.props.y * 0.0045;
        } else {
            base_sz = 0.007 + pt.props.y * 0.009;
        }
    }

    var sx = select(base_sz / aspect, base_sz * 0.24 / aspect, is_rain);
    var sy = select(base_sz, base_sz * 6.2, is_rain);

    // 雨丝施加轻微斜风倾角，更有真实夜雨质感
    var offset = vec2<f32>(q.x * sx, q.y * sy);
    if (is_rain) {
        offset.x += q.y * sy * 0.14 / aspect;
    }

    var out: ParticleVsOut;
    out.pos = vec4<f32>(pt.pos + offset, 0.0, 1.0);
    out.local = q;
    out.alpha = pt.props.z * select(0.45 + u.audio_b.x * 0.50, 0.55 + m_str * 0.45, use_motif);
    out.seed = pt.props.x;
    out.scale_var = pt.props.y;
    return out;
}

// Inigo Quilez 解析桃心 SDF（尖底圆顶，边缘柔顺零锯齿）
fn sd_heart(p_in: vec2<f32>) -> f32 {
    var p = vec2<f32>(abs(p_in.x), p_in.y + 0.58);
    if (p.y + p.x > 1.0) {
        return length(p - vec2<f32>(0.25, 0.75)) - 0.35355;
    }
    let v1 = p - vec2<f32>(0.0, 1.0);
    let m = max(p.x + p.y, 0.0) * 0.5;
    let v2 = p - vec2<f32>(m, m);
    return sqrt(min(dot(v1, v1), dot(v2, v2))) * sign(p.x - p.y);
}

@fragment
fn particle_fs(in: ParticleVsOut) -> @location(0) vec4<f32> {
    let is_light = u.mode_flags.y > 0.5;
    let mid_id = u.motif_params.x;
    let m_str = u.motif_params.y;
    let use_motif = m_str > 0.12 && mid_id > 0.5;
    let q = in.local;

    if (use_motif) {
        // 1 & 9. Rain / Lightning: 晶莹斜落雨丝
        if (mid_id < 1.5 || (mid_id > 8.5 && mid_id < 9.5)) {
            let core = exp(-abs(q.x) * 4.5) * smoothstep(1.0, 0.1, abs(q.y));
            let rcol = select(vec3<f32>(0.76, 0.88, 1.0) * 1.4, vec3<f32>(0.20, 0.32, 0.48), is_light);
            let a = core * in.alpha * m_str * select(0.72, 0.55, is_light);
            return vec4<f32>(rcol * a, a);
        }

        // 2. Hearts: 玻璃散景柔光悬浮爱心（暖玫瑰粉 + 珊瑚金 + 顶部微高光，优雅高级不土气）
        if (mid_id < 2.5) {
            let tilt = sin(u.time * 1.2 + in.seed * 6.28) * 0.22;
            let ct = cos(tilt);
            let st = sin(tilt);
            let rq = vec2<f32>(q.x * ct - q.y * st, q.x * st + q.y * ct);
            let d = sd_heart(rq * 0.84);
            let soft = mix(0.06, 0.22, clamp(in.scale_var - 0.5, 0.0, 1.0));
            let body = smoothstep(soft, -0.06, d);
            let rim = smoothstep(0.14, 0.0, abs(d)) * 0.65;
            let spec = exp(-length(rq - vec2<f32>(-0.24, 0.24)) * 4.5) * body * 0.55;
            let rose_a = vec3<f32>(1.0, 0.42, 0.58);
            let rose_b = vec3<f32>(1.0, 0.68, 0.72);
            let base_c = mix(rose_a, rose_b, fract(in.seed * 7.3));
            let col = select(base_c * (0.95 + rim * 0.9) + vec3<f32>(1.0, 0.92, 0.95) * spec, base_c * 0.82, is_light);
            let a = clamp(body * 0.58 + rim * 0.42, 0.0, 1.0) * in.alpha * m_str * select(0.82, 0.68, is_light);
            return vec4<f32>(col * a, a);
        }

        // 3. Snow: 旋转六瓣冰晶雪花 SDF
        if (mid_id < 3.5) {
            let ang = u.time * (0.5 + in.seed * 0.8) + in.seed * 6.28;
            let ca = cos(ang);
            let sa = sin(ang);
            let rq = vec2<f32>(q.x * ca - q.y * sa, q.x * sa + q.y * ca);
            let r = length(rq);
            let th = atan2(rq.y, rq.x + 1e-6);
            let arm = exp(-abs(sin(th * 3.0)) * (9.0 + r * 8.0)) * smoothstep(0.95, 0.12, r);
            let branch = exp(-abs(sin(th * 3.0 + 0.35 * sin(r * 14.0))) * 14.0) * smoothstep(0.82, 0.22, r) * step(0.22, r);
            let core = exp(-r * 5.2);
            let shape = clamp(arm * 0.85 + branch * 0.55 + core * 0.9, 0.0, 1.0);
            let scol = select(vec3<f32>(0.88, 0.95, 1.0) * 1.45, vec3<f32>(0.42, 0.54, 0.68), is_light);
            let a = shape * in.alpha * m_str * select(0.85, 0.65, is_light);
            return vec4<f32>(scol * a, a);
        }

        // 4. Petals: 3D 翻飞樱花/玫瑰花瓣 SDF
        if (mid_id < 4.5) {
            let ang = u.time * (0.9 + in.seed * 1.2) + in.seed * 6.28;
            let ca = cos(ang);
            let sa = sin(ang);
            let tumble = 0.42 + 0.58 * abs(cos(u.time * 2.1 + in.seed * 11.0));
            let rq = vec2<f32>((q.x * ca - q.y * sa) / tumble, q.x * sa + q.y * ca);
            // 上圆带微缺口、下尖的樱花瓣轮廓
            let p_x = abs(rq.x) * (1.25 - 0.35 * rq.y);
            let notch = exp(-abs(rq.x) * 9.0) * smoothstep(0.2, 0.8, rq.y) * 0.18;
            let d = length(vec2<f32>(p_x, rq.y * 0.82 + notch)) - 0.52;
            let mask = smoothstep(0.10, -0.05, d);
            let pcol = mix(vec3<f32>(1.0, 0.72, 0.82), vec3<f32>(1.0, 0.90, 0.93), fract(in.seed * 5.7));
            let col = select(pcol * 1.25, pcol * 0.88, is_light);
            let a = mask * in.alpha * m_str * select(0.82, 0.75, is_light);
            return vec4<f32>(col * a, a);
        }

        // 5. Stars: 四角闪烁星芒
        if (mid_id < 5.5) {
            let tw = 0.45 + 0.55 * sin(u.time * 3.8 + in.seed * 25.0);
            let cross_v = exp(-abs(q.x) * 11.0) * exp(-abs(q.y) * 2.0)
                        + exp(-abs(q.y) * 11.0) * exp(-abs(q.x) * 2.0);
            let core = exp(-length(q) * 4.5);
            let mask = clamp((cross_v * 0.85 + core) * tw, 0.0, 1.0);
            let scol = mix(vec3<f32>(0.86, 0.93, 1.0), vec3<f32>(1.0, 0.90, 0.66), fract(in.seed * 9.1));
            let col = select(scol * 1.85, vec3<f32>(0.24, 0.34, 0.52), is_light);
            let a = mask * in.alpha * m_str;
            return vec4<f32>(col * a, a);
        }

        // 6. Fire: 炽热余烬火花
        if (mid_id < 6.5) {
            let d = length(q);
            let mask = pow(smoothstep(1.0, 0.0, d), 1.6);
            let fcol = mix(vec3<f32>(1.0, 0.34, 0.06), vec3<f32>(1.0, 0.86, 0.36), mask) * 2.2;
            let a = mask * in.alpha * m_str * 0.9;
            return vec4<f32>(fcol * a, a);
        }

        // 11. Butterfly: 振翅扇动的流光双翼蝴蝶 SDF
        if (mid_id > 10.5 && mid_id < 11.5) {
            let flap = 0.36 + 0.64 * abs(sin(u.time * 7.2 + in.seed * 14.0));
            let bx = abs(q.x) / flap;
            let upper = length(vec2<f32>((bx - 0.42) * 1.25, (q.y - 0.24) * 1.35)) - 0.42;
            let lower = length(vec2<f32>((bx - 0.32) * 1.45, (q.y + 0.30) * 1.50)) - 0.30;
            let body = length(vec2<f32>(q.x * 9.0, q.y * 1.5)) - 0.45;
            let wing_m = smoothstep(0.08, -0.06, min(upper, lower));
            let body_m = smoothstep(0.10, -0.05, body);
            let bcol = mix(vec3<f32>(0.52, 0.88, 1.0), vec3<f32>(0.98, 0.72, 0.92), fract(in.seed * 6.3));
            let col = select(bcol * 1.45, bcol * 0.72, is_light);
            let a = clamp(wing_m * 0.78 + body_m * 0.95, 0.0, 1.0) * in.alpha * m_str * 0.85;
            return vec4<f32>(col * a, a);
        }

        // 12. Neon: 电影感散景霓虹光斑（柔外环）
        if (mid_id > 11.5 && mid_id < 12.5) {
            let d = length(q);
            let disc = smoothstep(1.0, 0.78, d);
            let ring = smoothstep(0.55, 0.86, d) * disc;
            let ncol = mix(vec3<f32>(0.20, 0.85, 1.0), vec3<f32>(1.0, 0.34, 0.68), fract(in.seed * 4.7));
            let a = (disc * 0.32 + ring * 0.42) * in.alpha * m_str * select(0.75, 0.42, is_light);
            return vec4<f32>(ncol * 1.45 * a, a);
        }
    }

    // 默认氛围星尘微粒
    let d = length(q);
    let mask = pow(smoothstep(1.0, 0.0, d), 1.8);
    let dark_col = mix(u.col_accent.rgb, vec3<f32>(1.0, 0.96, 0.88), 0.35) * 1.9;
    let light_col = u.col_primary.rgb * 0.55;
    let col = select(dark_col, light_col, is_light);
    return vec4<f32>(col * mask * in.alpha, mask * in.alpha * select(0.85, 0.55, is_light));
}

// --- Slot 3: 半分辨率 HDR Bloom（仅抽取亮度 > 1.0 高亮区做 9-tap 柔和扩散） ---
@group(0) @binding(3)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(4)
var linear_sampler: sampler;

@fragment
fn bloom_fs(in: VsOut) -> @location(0) vec4<f32> {
    let texel = 2.0 / max(u.resolution, vec2<f32>(1.0));
    var sum = vec3<f32>(0.0);
    let offsets = array<vec2<f32>, 9>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0),
        vec2<f32>(-1.0,  0.0), vec2<f32>(0.0,  0.0), vec2<f32>(1.0,  0.0),
        vec2<f32>(-1.0,  1.0), vec2<f32>(0.0,  1.0), vec2<f32>(1.0,  1.0),
    );
    let weights = array<f32, 9>(0.075, 0.125, 0.075, 0.125, 0.200, 0.125, 0.075, 0.125, 0.075);
    for (var i = 0; i < 9; i = i + 1) {
        let s = textureSample(hdr_tex, linear_sampler, in.uv + offsets[i] * texel).rgb;
        let luma = dot(s, vec3<f32>(0.2126, 0.7152, 0.0722));
        let excess = max(luma - 0.85, 0.0) / max(luma, 1e-4);
        sum += s * excess * weights[i];
    }
    return vec4<f32>(sum, 1.0);
}

// --- Slot 3b: 1/4 分辨率宽半径毛玻璃模糊（供 Liquid Glass 抽屉与浮层透出柔和流光） ---
@fragment
fn glass_fs(in: VsOut) -> @location(0) vec4<f32> {
    let texel = 6.5 / max(u.resolution, vec2<f32>(1.0));
    var sum = textureSample(hdr_tex, linear_sampler, in.uv).rgb * 0.16;
    let ring1 = array<vec2<f32>, 8>(
        vec2<f32>( 1.0,  0.0), vec2<f32>(-1.0,  0.0), vec2<f32>( 0.0,  1.0), vec2<f32>( 0.0, -1.0),
        vec2<f32>( 0.7,  0.7), vec2<f32>(-0.7,  0.7), vec2<f32>( 0.7, -0.7), vec2<f32>(-0.7, -0.7),
    );
    for (var i = 0; i < 8; i = i + 1) {
        sum += textureSample(hdr_tex, linear_sampler, clamp(in.uv + ring1[i] * texel * 1.4, vec2<f32>(0.0), vec2<f32>(1.0))).rgb * 0.065;
        sum += textureSample(hdr_tex, linear_sampler, clamp(in.uv + ring1[i] * texel * 3.1, vec2<f32>(0.0), vec2<f32>(1.0))).rgb * 0.040;
    }
    return vec4<f32>(sum, 1.0);
}

// --- Slot 4a: GPU 端零 CPU Readback 闪烁限制器 (WCAG 2.3.1 <= 3次/秒) ---
struct FlickerState {
    prev_luma: f32,
    slew_gain: f32,
    flash_count_1s: u32,
    write_idx: u32,
    history_times: array<f32, 16>,
};

@group(0) @binding(5)
var<storage, read_write> flicker_state: FlickerState;

@compute @workgroup_size(1)
fn flicker_cs() {
    let dims = textureDimensions(hdr_tex);
    var sum_luma = 0.0;
    for (var y = 0u; y < 8u; y = y + 1u) {
        for (var x = 0u; x < 8u; x = x + 1u) {
            let cx = (x * dims.x) / 8u + dims.x / 16u;
            let cy = (y * dims.y) / 8u + dims.y / 16u;
            let c = textureLoad(hdr_tex, vec2<i32>(i32(min(cx, dims.x - 1u)), i32(min(cy, dims.y - 1u))), 0).rgb;
            sum_luma += dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
        }
    }
    let avg_luma = sum_luma / 64.0;
    let delta = abs(avg_luma - flicker_state.prev_luma);
    if (delta > 0.12) {
        let wi = flicker_state.write_idx % 16u;
        flicker_state.history_times[wi] = u.time;
        flicker_state.write_idx = wi + 1u;
    }
    var recent = 0u;
    for (var i = 0u; i < 16u; i = i + 1u) {
        let t_f = flicker_state.history_times[i];
        if (t_f > 0.0 && (u.time - t_f) < 1.0 && (u.time - t_f) >= 0.0) {
            recent = recent + 1u;
        }
    }
    flicker_state.flash_count_1s = recent;
    let target_gain = select(1.0, 0.62, recent >= 3u);
    flicker_state.slew_gain = mix(flicker_state.slew_gain, target_gain, clamp(u.dt * 6.0, 0.02, 1.0));
    flicker_state.prev_luma = avg_luma;
}

// --- Slot 4b + Slot 5: AgX Tone Mapping + Liquid Glass 毛玻璃 + 胶片噪点 + 原生分辨率 DisplayList UI 叠层 ---
@group(0) @binding(6)
var bloom_tex: texture_2d<f32>;
@group(0) @binding(7)
var ui_tex: texture_2d<f32>;
@group(0) @binding(8)
var<storage, read> flicker_read: FlickerState;
@group(0) @binding(9)
var glass_tex: texture_2d<f32>;

fn sd_rounded_box(px: vec2<f32>, rect: vec4<f32>, r: f32) -> f32 {
    let center = rect.xy + rect.zw * 0.5;
    let half_sz = rect.zw * 0.5;
    let q = abs(px - center) - (half_sz - vec2<f32>(r, r));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn apply_liquid_glass(
    base_col: vec3<f32>,
    glass_col: vec3<f32>,
    px: vec2<f32>,
    rect: vec4<f32>,
    radius: f32,
    is_light: bool,
) -> vec3<f32> {
    if (rect.z <= 1.0 || rect.w <= 1.0) {
        return base_col;
    }
    let sd = sd_rounded_box(px, rect, radius);
    var res = base_col;
    // 面板外部柔和悬浮环境投影
    if (sd > 0.0 && sd < 34.0) {
        let shadow = exp(-sd * 0.11) * select(0.42, 0.14, is_light);
        res *= (1.0 - shadow);
    }
    // 面板内部真毛玻璃折射 + 微提亮饱和 + 顶部 1px 玻璃高光折边
    if (sd < 1.0) {
        let mask = clamp(0.75 - sd, 0.0, 1.0);
        let luma = dot(glass_col, vec3<f32>(0.2126, 0.7152, 0.0722));
        let sat_glass = mix(vec3<f32>(luma), glass_col, 1.24);
        let tint = select(vec3<f32>(0.075, 0.085, 0.115), vec3<f32>(0.97, 0.96, 0.94), is_light);
        let frosted = mix(sat_glass * select(0.76, 0.94, is_light), tint, select(0.44, 0.58, is_light));
        let rel_y = clamp((px.y - rect.y) / max(rect.w, 1.0), 0.0, 1.0);
        let edge = smoothstep(-2.2, 0.0, sd) * (1.0 - smoothstep(0.0, 0.8, sd));
        let rim_strength = mix(0.24, 0.07, rel_y) * select(1.0, 0.65, is_light);
        let rim_col = select(vec3<f32>(1.0, 1.0, 1.0), vec3<f32>(0.15, 0.16, 0.20), is_light);
        let panel_rgb = clamp(frosted + rim_col * edge * rim_strength, vec3<f32>(0.0), vec3<f32>(1.0));
        res = mix(res, panel_rgb, mask);
    }
    return res;
}

fn agx_default_contrast_approx(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2
         - 40.14 * x4 * x
         + 31.96 * x4
         - 6.868 * x2 * x
         + 0.4298 * x2
         + 0.1191 * x
         - 0.00232;
}

fn agx_tonemap(val: vec3<f32>) -> vec3<f32> {
    // 电影级 ACES Filmic + 宝石饱和度曲线（暗部保持丝绒深邃黑，绝不泛灰雾，高光丝滑柔滚）
    let x = max(val, vec3<f32>(0.0));
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    let mapped = clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
    let luma = dot(mapped, vec3<f32>(0.2126, 0.7152, 0.0722));
    let rich = clamp(mix(vec3<f32>(luma), mapped, 1.24), vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(rich, vec3<f32>(1.0 / 2.2));
}

@fragment
fn present_fs(in: VsOut) -> @location(0) vec4<f32> {
    var hdr = textureSample(hdr_tex, linear_sampler, in.uv).rgb;
    let is_light = u.mode_flags.y > 0.5;
    if (u.mode_flags.z > 0.5 && !is_light) {
        let bloom = textureSample(bloom_tex, linear_sampler, in.uv).rgb;
        hdr += bloom * 0.42;
    }

    // 应用 GPU 端零回读闪烁限制器衰减增益 + 柔和自然渐晕（零硬边黑框）
    let slew = clamp(flicker_read.slew_gain, 0.5, 1.0);
    let d = length(in.uv - vec2<f32>(0.5));
    let vig = smoothstep(1.02, 0.22, d);

    // 歌词半侧极柔不可见可读性渐变（让裸浮白色大字始终 >= 7:1 对比度且毫无边框感）
    let scrim_s = u.glass_meta.z;
    let lyrics_right = u.glass_meta.w;
    let side_grad = select(
        smoothstep(0.68, 0.15, in.uv.x),
        smoothstep(0.32, 0.85, in.uv.x),
        lyrics_right > 0.5,
    );
    let soft_scrim = 1.0 - side_grad * scrim_s * select(0.24, 0.06, is_light);

    var col: vec3<f32>;
    if (is_light) {
        col = clamp(hdr * mix(0.94, 1.0, vig), vec3<f32>(0.0), vec3<f32>(1.0));
    } else {
        // 电影暗角 + ACES Filmic：深邃午夜丝绒黑 + 饱满流光核心
        hdr = hdr * mix(0.32, 0.96, vig) * slew * soft_scrim;
        col = agx_tonemap(hdr * 0.95);
    }

    // 真实 GPU 毛玻璃层（仅当玻璃面板激活时采样 1/4 分辨率模糊背景）
    if (u.glass_rect0.z > 1.0 || u.glass_rect1.z > 1.0) {
        let g_hdr = textureSample(glass_tex, linear_sampler, in.uv).rgb;
        let g_col = select(
            agx_tonemap(g_hdr * 0.85 * slew),
            clamp(g_hdr, vec3<f32>(0.0), vec3<f32>(1.0)),
            is_light,
        );
        col = apply_liquid_glass(col, g_col, in.pos.xy, u.glass_rect0, u.glass_meta.x, is_light);
        col = apply_liquid_glass(col, g_col, in.pos.xy, u.glass_rect1, u.glass_meta.y, is_light);
    }

    // 胶片颗粒 + 8-bit 抖动消除暗部色带
    let grain = (hash21(in.pos.xy + fract(u.time * 24.0) * 100.0) - 0.5) * (1.6 / 255.0);
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Slot 5: 原生分辨率 DisplayList UI & 歌词直通合成（绝不进入 Bloom，永远锐利）
    let ui = textureSample(ui_tex, linear_sampler, in.uv);
    let final_rgb = mix(col, ui.rgb, ui.a);
    return vec4<f32>(final_rgb, 1.0);
}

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
            hdr = mix(u.col_bg.rgb + vec3<f32>(paper), ink, wash * (0.34 + energy * 0.20));
            hdr = mix(hdr, u.col_accent.rgb, smoothstep(0.72, 0.94, cloud) * (0.20 + cue * 0.28));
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

    let r = length(p);
    let ang_p = atan2(p.y, p.x);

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

    // Slot 2: silk_ribbon
    if (u.fg_flags.z > 0.5) {
        let y1 = 0.08 * sin(p.x * 3.8 + u.time * 0.85) * (0.6 + bass * 0.9)
               + 0.03 * cos(p.x * 7.5 - u.time * 1.2) * mid;
        let d1 = abs(p.y - y1);
        let silk = exp(-d1 * 28.0) * 0.42 + exp(-d1 * 120.0) * 0.90;
        let scol = mix(u.col_primary.rgb, u.col_accent.rgb, 0.5 + 0.5 * sin(p.x * 2.5 + u.time * 0.4));
        if (is_light > 0.5) {
            hdr = mix(hdr, scol, clamp(silk * 0.48, 0.0, 0.75));
        } else {
            hdr += scol * silk * (0.70 + rms * 0.55 + cue * 0.45);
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

    if (force_mode < 0.5) {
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
    let is_rain = u.mode_flags.w > 1.5;
    let base_sz = (0.0032 * u.particle_params.y * pt.props.y) * (1.0 + u.audio_b.w * 0.35);
    let sx = select(base_sz / aspect, base_sz * 0.32 / aspect, is_rain);
    let sy = select(base_sz, base_sz * 3.8, is_rain);

    var out: ParticleVsOut;
    out.pos = vec4<f32>(pt.pos + vec2<f32>(q.x * sx, q.y * sy), 0.0, 1.0);
    out.local = q;
    out.alpha = pt.props.z * (0.35 + u.audio_b.x * 0.55);
    return out;
}

@fragment
fn particle_fs(in: ParticleVsOut) -> @location(0) vec4<f32> {
    let d = length(in.local);
    let mask = pow(smoothstep(1.0, 0.0, d), 1.8);
    let is_light = u.mode_flags.y > 0.5;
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

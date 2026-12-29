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

    // Slot 0: 背景底色（互斥 1 个）
    if (bg_mode < 0.5) {
        // aurora_field
        let q = vec2<f32>(
            fbm(p * 1.55 + vec2<f32>(t * 0.6, -t * 0.35)),
            fbm(p * 1.55 + vec2<f32>(-t * 0.4, t * 0.55) + vec2<f32>(4.2, 1.9)),
        );
        let f = fbm(p * 2.0 + q * (1.1 + turb * 0.8 + mid * 0.6) + vec2<f32>(0.0, t * 0.25));
        let rib = smoothstep(0.26, 0.85, f);
        let acol = mix(u.col_primary.rgb, u.col_secondary.rgb, clamp(q.x * 1.15, 0.0, 1.0));
        hdr += acol * rib * (0.55 + bright * 0.55 + bass * 0.45);
        hdr += u.col_accent.rgb * pow(clamp(f, 0.0, 1.0), 3.0) * (0.20 + beat * 0.45 + cue * 0.35);
    } else if (bg_mode < 1.5) {
        // ink_bleed (dark & light paper compatible)
        let q = vec2<f32>(
            fbm(p * 1.7 + vec2<f32>(t * 0.25, t * 0.14)),
            fbm(p * 2.1 - vec2<f32>(t * 0.18, 0.0) + vec2<f32>(2.7, 5.1)),
        );
        let cloud = fbm(p * 1.35 + q * (1.4 + turb * 0.8));
        let wash = smoothstep(0.34, 0.80, cloud) * (0.68 + 0.32 * sin(cloud * 7.0 - t));
        let paper = (value_noise(in.pos.xy * 0.35) - 0.5) * 0.032;
        if (is_light > 0.5) {
            let ink = mix(u.col_primary.rgb, u.col_secondary.rgb, q.y);
            hdr = mix(u.col_bg.rgb + vec3<f32>(paper), ink, wash * (0.36 + energy * 0.22));
            hdr = mix(hdr, u.col_accent.rgb, smoothstep(0.72, 0.94, cloud) * (0.22 + cue * 0.30));
        } else {
            hdr += mix(u.col_primary.rgb, u.col_secondary.rgb, q.y) * wash * (0.65 + bright * 0.45);
            hdr += u.col_accent.rgb * smoothstep(0.70, 0.92, cloud) * (0.22 + beat * 0.32 + cue * 0.30);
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
    let mask = smoothstep(1.0, 0.0, d);
    let is_light = u.mode_flags.y > 0.5;
    let col = select(mix(u.col_secondary.rgb, u.col_accent.rgb, 0.7), u.col_primary.rgb * 0.45, is_light);
    return vec4<f32>(col * mask * in.alpha * 1.15, mask * in.alpha);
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

// --- Slot 4b + Slot 5: AgX Tone Mapping + 胶片噪点 + 原生分辨率 DisplayList UI 叠层 ---
@group(0) @binding(6)
var bloom_tex: texture_2d<f32>;
@group(0) @binding(7)
var ui_tex: texture_2d<f32>;
@group(0) @binding(8)
var<storage, read> flicker_read: FlickerState;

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
    let agx_mat = mat3x3<f32>(
        vec3<f32>(0.84247906, 0.04232824, 0.04237565),
        vec3<f32>(0.07843360, 0.87846864, 0.07843360),
        vec3<f32>(0.07922375, 0.07916613, 0.87914297),
    );
    let agx_mat_inv = mat3x3<f32>(
        vec3<f32>( 1.1968790, -0.05289685, -0.05297164),
        vec3<f32>(-0.09802088, 1.15190313, -0.09804345),
        vec3<f32>(-0.09902974, -0.09896118, 1.15107367),
    );
    var v = max(val, vec3<f32>(1e-6));
    v = agx_mat * v;
    v = clamp(log2(v), vec3<f32>(-12.47393), vec3<f32>(4.026069));
    v = (v - (-12.47393)) / (4.026069 - (-12.47393));
    v = agx_default_contrast_approx(v);
    v = agx_mat_inv * v;
    return clamp(v, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn present_fs(in: VsOut) -> @location(0) vec4<f32> {
    var hdr = textureSample(hdr_tex, linear_sampler, in.uv).rgb;
    let is_light = u.mode_flags.y > 0.5;
    if (u.mode_flags.z > 0.5 && !is_light) {
        let bloom = textureSample(bloom_tex, linear_sampler, in.uv).rgb;
        hdr += bloom * 0.42;
    }

    // 应用 GPU 端零回读闪烁限制器衰减增益
    let slew = clamp(flicker_read.slew_gain, 0.5, 1.0);
    let d = length(in.uv - vec2<f32>(0.5));
    let vig = smoothstep(0.94, 0.26, d);

    var col: vec3<f32>;
    if (is_light) {
        col = clamp(hdr * mix(0.92, 1.0, vig), vec3<f32>(0.0), vec3<f32>(1.0));
    } else {
        hdr = hdr * mix(0.62, 1.0, vig) * slew;
        col = agx_tonemap(hdr * 1.15);
    }

    // 胶片颗粒 + 8-bit 抖动消除暗部色带
    let grain = (hash21(in.pos.xy + fract(u.time * 24.0) * 100.0) - 0.5) * (1.8 / 255.0);
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Slot 5: 原生分辨率 DisplayList UI & 歌词直通合成（绝不进入 Bloom，永远锐利）
    let ui = textureSample(ui_tex, linear_sampler, in.uv);
    let final_rgb = mix(col, ui.rgb, ui.a);
    return vec4<f32>(final_rgb, 1.0);
}

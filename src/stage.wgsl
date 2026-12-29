// Luma M0 HDR Stage Shader
// - Pass 1 (scene_fs): 线性 Rgba16Float HDR 空间合成
//   * Slot 0: aurora_field（域扭曲 FBM 极光流体）
//   * Slot 2: halo_ring（非对称细线光环，拒绝粗柱条）+ drifting light motes（柔和星尘光点）
// - Pass 2 (present_fs): Slot 4 AgX 柔和 Tone Mapping + 8-bit 胶片抖动防暗部色带 + 柔和暗角

struct StageUniforms {
    resolution: vec2<f32>,
    time: f32,
    dt: f32,
    // audio_a: rms, bass, mid, high
    audio_a: vec4<f32>,
    // audio_b: energy, centroid, flux, beat_env
    audio_b: vec4<f32>,
    // 策展色板（线性 sRGB）
    col_bg: vec4<f32>,
    col_primary: vec4<f32>,
    col_secondary: vec4<f32>,
    col_accent: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> u: StageUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn fullscreen_vs(@builtin(vertex_index) vid: u32) -> VsOut {
    // 单个大三角形覆盖全屏，零顶点缓冲开销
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

// --- 程序化平滑噪声与 FBM ---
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

// 轻量级浮点光点层（程序化平铺网格，模拟飘浮星尘）
fn light_motes(p: vec2<f32>, t: f32, beat: f32, energy: f32) -> f32 {
    var glow = 0.0;
    for (var layer = 0; layer < 2; layer = layer + 1) {
        let lf = f32(layer);
        let scale = 4.5 + lf * 3.5;
        let drift = vec2<f32>(t * (0.045 + lf * 0.02), -t * (0.07 + energy * 0.05));
        let gp = p * scale + drift + vec2<f32>(lf * 13.7, lf * 7.3);
        let cell = floor(gp);
        let f = fract(gp) - 0.5;
        let rnd = hash21(cell + vec2<f32>(lf * 91.0, 19.0));
        let offset = vec2<f32>(
            sin(t * 0.6 + rnd * 6.2831) * 0.30,
            cos(t * 0.5 + rnd * 12.566) * 0.30,
        );
        let d = length(f - offset);
        let radius = 0.022 + 0.018 * beat + 0.012 * rnd;
        let sparkle = 0.45 + 0.55 * sin(t * (1.5 + rnd * 2.0) + rnd * 10.0);
        let m = smoothstep(radius * 2.4, 0.0, d) * sparkle * step(0.55, rnd);
        glow += m * (0.65 - lf * 0.25);
    }
    return glow;
}

// --- Pass 1: 线性 HDR 场景渲染 (Rgba16Float) ---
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

    // 1. Slot 0 · aurora_field 域扭曲极光流体
    let t = u.time * (0.12 + energy * 0.08);
    let q = vec2<f32>(
        fbm(p * 1.6 + vec2<f32>(t * 0.6, -t * 0.35)),
        fbm(p * 1.6 + vec2<f32>(-t * 0.4, t * 0.55) + vec2<f32>(4.2, 1.9)),
    );
    let f = fbm(p * 2.1 + q * (1.2 + mid * 0.9) + vec2<f32>(0.0, t * 0.25));
    let ribbon = smoothstep(0.28, 0.84, f);
    let crest = pow(clamp(f, 0.0, 1.0), 3.0);

    var hdr = u.col_bg.rgb;
    let aurora_col = mix(u.col_primary.rgb, u.col_secondary.rgb, clamp(q.x * 1.15, 0.0, 1.0));
    hdr += aurora_col * ribbon * (0.58 + rms * 0.65 + bass * 0.45);
    hdr += u.col_accent.rgb * crest * (0.18 + beat * 0.45 + high * 0.25);

    // 2. Slot 2 · halo_ring 非对称克制细线光环
    let angle = atan2(p.y, p.x);
    let r = length(p);
    let wave = 0.012 * sin(angle * 3.0 + u.time * 0.7) * (0.4 + mid)
             + 0.007 * cos(angle * 7.0 - u.time * 1.3) * (0.2 + high);
    let base_radius = 0.24 + 0.032 * beat + 0.025 * bass;
    let dist_ring = abs(r - (base_radius + wave));
    let fine_line = exp(-dist_ring * (190.0 - 45.0 * beat));
    let soft_halo = exp(-dist_ring * 24.0) * (0.14 + 0.22 * beat);

    // 光环沿频谱质心旋转偏置亮度，呈现非对称高级感
    let bias = 0.55 + 0.45 * cos(angle - centroid * 6.2831 - u.time * 0.25);
    let ring_col = mix(u.col_primary.rgb, u.col_accent.rgb, clamp(0.35 + beat * 0.55, 0.0, 1.0));
    hdr += ring_col * (fine_line * 0.95 + soft_halo) * bias;

    // 3. Slot 2 · 柔和星尘光点（微弱 HDR 能量）
    let motes = light_motes(p, u.time, beat, energy);
    hdr += mix(u.col_secondary.rgb, u.col_accent.rgb, 0.65) * motes * (0.55 + 0.75 * energy);

    return vec4<f32>(hdr, 1.0);
}

// --- Pass 2: Slot 4 AgX Tone Mapping + 胶片噪点防色带 + 柔和暗角 ---
@group(0) @binding(1)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(2)
var hdr_sampler: sampler;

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
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772,  0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_mat_inv = mat3x3<f32>(
        vec3<f32>( 1.19687900512017,   -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368,  1.15190312990417,   -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433,  1.15107367264116),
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
    var hdr = textureSample(hdr_tex, hdr_sampler, in.uv).rgb;

    // 柔和暗角（摄影画廊感）
    let d = length(in.uv - vec2<f32>(0.5));
    let vignette = smoothstep(0.92, 0.28, d);
    hdr *= mix(0.62, 1.0, vignette);

    // 线性 HDR -> AgX 压缩 -> sRGB 编码输出
    var col = agx_tonemap(hdr * 1.15);

    // 极微弱胶片颗粒 + 8-bit 抖动（彻底消除暗部色带）
    let grain = (hash21(in.pos.xy + fract(u.time * 24.0) * 100.0) - 0.5) * (1.6 / 255.0);
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(col, 1.0);
}

//! 6 槽位线性 HDR wgpu 渲染管线（支持 12 原语 + GPU Compute 粒子 + 半分辨率 Bloom +
//! GPU 零 Readback 闪烁限制器 + AgX Tone Mapping + Slot 5 原生分辨率 DisplayList UI 叠层）。

use bytemuck::{Pod, Zeroable};
use luma_core::{CuratedPalette, QualityTier, SignalSnapshot, SurfaceMode};
use std::path::Path;
use std::sync::Arc;
use wgpu::util::DeviceExt;
use winit::window::Window;

const MAX_PARTICLE_CAPACITY: u32 = 20_000;

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct StageUniforms {
    resolution: [f32; 2],
    time: f32,
    dt: f32,
    audio_a: [f32; 4],
    audio_b: [f32; 4],
    col_bg: [f32; 4],
    col_primary: [f32; 4],
    col_secondary: [f32; 4],
    col_accent: [f32; 4],
    mode_flags: [f32; 4],      // bg_mode, is_light, bloom_on, force_mode
    fg_flags: [f32; 4],        // halo, orbital, silk_ribbon, starfield
    fx_params: [f32; 4],       // speed, turbulence, brightness, cue_pulse
    particle_params: [f32; 4], // active_ratio, size, swirl, burst_impulse
    glass_rect0: [f32; 4],
    glass_rect1: [f32; 4],
    glass_meta: [f32; 4],
    motif_params: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct GpuParticle {
    pos: [f32; 2],
    vel: [f32; 2],
    meta: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct GpuFlickerState {
    prev_luma: f32,
    slew_gain: f32,
    flash_count_1s: u32,
    write_idx: u32,
    history_times: [f32; 16],
}

pub struct StageRenderParams {
    pub bg_mode: u32,        // 0=aurora_field, 1=ink_bleed, 2=prism_gradient
    pub force_mode: u32,     // 0=curl, 1=embers, 2=rain
    pub has_halo: bool,
    pub has_orbital: bool,
    pub has_ribbon: bool,
    pub has_starfield: bool,
    pub has_particles: bool,
    pub speed: f32,
    pub turbulence: f32,
    pub brightness: f32,
    pub cue_pulse: f32,
    pub active_ratio: f32,
    pub particle_size: f32,
    pub swirl: f32,
    pub burst_impulse: f32,
    pub tier: QualityTier,
    pub glass_rect0: [f32; 4],
    pub glass_rect1: [f32; 4],
    pub glass_radius0: f32,
    pub glass_radius1: f32,
    pub split_scrim: f32,
    pub lyrics_on_right: bool,
    pub motif_id: u32,
    pub motif_strength: f32,
    pub motif_phase: f32,
    pub motif_pulse: f32,
}

pub struct EguiRenderFrame<'a> {
    pub clipped_primitives: &'a [egui::ClippedPrimitive],
    pub textures_delta: &'a egui::TexturesDelta,
    pub screen_descriptor: egui_wgpu::ScreenDescriptor,
}

pub struct GfxStage {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    size: winit::dpi::PhysicalSize<u32>,
    bg_scale: f32,
    uniform_buf: wgpu::Buffer,
    _particle_buf: wgpu::Buffer,
    flicker_buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    egui_renderer: egui_wgpu::Renderer,

    scene_pipeline: wgpu::RenderPipeline,
    particle_compute_pipeline: wgpu::ComputePipeline,
    particle_render_pipeline: wgpu::RenderPipeline,
    bloom_pipeline: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    flicker_compute_pipeline: wgpu::ComputePipeline,
    present_pipeline: wgpu::RenderPipeline,

    bloom_bgl: wgpu::BindGroupLayout,
    flicker_bgl: wgpu::BindGroupLayout,
    present_bgl: wgpu::BindGroupLayout,

    scene_bg: wgpu::BindGroup,
    particle_cs_bg: wgpu::BindGroup,
    particle_render_bg: wgpu::BindGroup,
    bloom_bg: wgpu::BindGroup,
    flicker_bg: wgpu::BindGroup,
    present_bg: wgpu::BindGroup,

    hdr_view: wgpu::TextureView,
    bloom_view: wgpu::TextureView,
    glass_view: wgpu::TextureView,
    ui_tex: wgpu::Texture,
    ui_view: wgpu::TextureView,
}

impl GfxStage {
    pub fn new(
        window: Arc<Window>,
        tier: QualityTier,
        primitives_dir: Option<&Path>,
    ) -> Result<Self, String> {
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..Default::default()
        });
        let surface = instance
            .create_surface(window)
            .map_err(|e| format!("创建 wgpu Surface 失败: {e}"))?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "未找到兼容的 GPU 适配器".to_string())?;

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("luma-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|e| format!("请求 GPU 设备失败: {e}"))?;

        let caps = surface.get_capabilities(&adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| "交换链不支持任何格式".to_string())?;

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Opaque),
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        // 支持外部 primitives/stage.wgsl 热加载（校验失败则无缝回退内置着色器，零崩溃）
        let builtin_wgsl = include_str!("stage.wgsl");
        let shader = primitives_dir
            .map(|d| d.join("stage.wgsl"))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|custom_src| {
                device.push_error_scope(wgpu::ErrorFilter::Validation);
                let m = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("luma-custom-stage-wgsl"),
                    source: wgpu::ShaderSource::Wgsl(custom_src.into()),
                });
                let err = pollster::block_on(device.pop_error_scope());
                if err.is_none() {
                    Some(m)
                } else {
                    eprintln!("[Luma] 外部 primitives/stage.wgsl 校验未通过，已安全回退内置着色器");
                    None
                }
            })
            .unwrap_or_else(|| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("luma-6slot-stage-wgsl"),
                    source: wgpu::ShaderSource::Wgsl(builtin_wgsl.into()),
                })
            });

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stage-uniforms"),
            size: std::mem::size_of::<StageUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // 初始化 GPU 显存粒子缓冲（纯确定性种子，零运行时堆搬运）
        let mut init_particles = Vec::with_capacity(MAX_PARTICLE_CAPACITY as usize);
        let mut rng = 0x51A7_9E37_u64;
        let mut next_f = || -> f32 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            ((rng >> 40) as f32) / ((1u32 << 24) as f32)
        };
        for _ in 0..MAX_PARTICLE_CAPACITY {
            init_particles.push(GpuParticle {
                pos: [next_f() * 2.0 - 1.0, next_f() * 2.0 - 1.0],
                vel: [(next_f() - 0.5) * 0.05, (next_f() - 0.5) * 0.05],
                meta: [next_f(), 0.55 + next_f() * 1.1, 0.25 + next_f() * 0.65, 1.0],
            });
        }
        let particle_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gpu-particles-storage"),
            contents: bytemuck::cast_slice(&init_particles),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let flicker_init = GpuFlickerState {
            prev_luma: 0.15,
            slew_gain: 1.0,
            flash_count_1s: 0,
            write_idx: 0,
            history_times: [0.0; 16],
        };
        let flicker_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gpu-flicker-state"),
            contents: bytemuck::bytes_of(&flicker_init),
            usage: wgpu::BufferUsages::STORAGE,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        // BindGroupLayouts
        let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let particle_cs_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particle-cs-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let particle_render_bgl =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("particle-render-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });

        let bloom_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let flicker_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("flicker-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let present_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 9,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });

        // Pipelines（启动时一次性全部预编译，运行时零卡顿）
        let scene_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene-pl"),
            bind_group_layouts: &[&scene_bgl],
            push_constant_ranges: &[],
        });
        let scene_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("scene-rp"),
            layout: Some(&scene_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen_vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("scene_fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let particle_cs_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle-cs-pl"),
            bind_group_layouts: &[&particle_cs_bgl],
            push_constant_ranges: &[],
        });
        let particle_compute_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("particle-cp"),
                layout: Some(&particle_cs_pl),
                module: &shader,
                entry_point: Some("particle_cs"),
                compilation_options: Default::default(),
                cache: None,
            });
        let particle_render_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle-render-pl"),
            bind_group_layouts: &[&particle_render_bgl],
            push_constant_ranges: &[],
        });
        let particle_render_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("particle-rp"),
                layout: Some(&particle_render_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("particle_vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("particle_fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba16Float,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            });

        let bloom_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bloom-pl"),
            bind_group_layouts: &[&bloom_bgl],
            push_constant_ranges: &[],
        });
        let bloom_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bloom-rp"),
            layout: Some(&bloom_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen_vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("bloom_fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let glass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass-blur-rp"),
            layout: Some(&bloom_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen_vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("glass_fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let flicker_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("flicker-pl"),
            bind_group_layouts: &[&flicker_bgl],
            push_constant_ranges: &[],
        });
        let flicker_compute_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("flicker-cp"),
                layout: Some(&flicker_pl),
                module: &shader,
                entry_point: Some("flicker_cs"),
                compilation_options: Default::default(),
                cache: None,
            });

        let present_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present-pl"),
            bind_group_layouts: &[&present_bgl],
            push_constant_ranges: &[],
        });
        let present_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("present-rp"),
            layout: Some(&present_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("fullscreen_vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("present_fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let scene_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene-bg"),
            layout: &scene_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });
        let particle_cs_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle-cs-bg"),
            layout: &particle_cs_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: particle_buf.as_entire_binding(),
                },
            ],
        });
        let particle_render_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle-render-bg"),
            layout: &particle_render_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: particle_buf.as_entire_binding(),
                },
            ],
        });

        let bg_scale = tier.bg_scale();
        let (hdr_view, bloom_view, glass_view, ui_tex, ui_view, bloom_bg, flicker_bg, present_bg) =
            Self::create_size_targets(
                &device,
                &bloom_bgl,
                &flicker_bgl,
                &present_bgl,
                &uniform_buf,
                &flicker_buf,
                &sampler,
                width,
                height,
                bg_scale,
            );

        let egui_renderer = egui_wgpu::Renderer::new(&device, surface_format, None, 1, false);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            size,
            bg_scale,
            uniform_buf,
            _particle_buf: particle_buf,
            flicker_buf,
            sampler,
            egui_renderer,
            scene_pipeline,
            particle_compute_pipeline,
            particle_render_pipeline,
            bloom_pipeline,
            glass_pipeline,
            flicker_compute_pipeline,
            present_pipeline,
            bloom_bgl,
            flicker_bgl,
            present_bgl,
            scene_bg,
            particle_cs_bg,
            particle_render_bg,
            bloom_bg,
            flicker_bg,
            present_bg,
            hdr_view,
            bloom_view,
            glass_view,
            ui_tex,
            ui_view,
        })
    }

    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::type_complexity)]
    fn create_size_targets(
        device: &wgpu::Device,
        bloom_bgl: &wgpu::BindGroupLayout,
        flicker_bgl: &wgpu::BindGroupLayout,
        present_bgl: &wgpu::BindGroupLayout,
        uniform_buf: &wgpu::Buffer,
        flicker_buf: &wgpu::Buffer,
        sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
        bg_scale: f32,
    ) -> (
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::TextureView,
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::BindGroup,
        wgpu::BindGroup,
        wgpu::BindGroup,
    ) {
        let hdr_w = ((width as f32 * bg_scale) as u32).max(16);
        let hdr_h = ((height as f32 * bg_scale) as u32).max(16);
        let hdr_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr-scene-rgba16f"),
            size: wgpu::Extent3d {
                width: hdr_w,
                height: hdr_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let hdr_view = hdr_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let bloom_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr-bloom-half"),
            size: wgpu::Extent3d {
                width: (hdr_w / 2).max(8),
                height: (hdr_h / 2).max(8),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let bloom_view = bloom_tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Slot 3b: 1/4 分辨率 Liquid Glass 毛玻璃模糊缓冲（约 0.4MB 显存）
        let glass_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hdr-glass-quarter"),
            size: wgpu::Extent3d {
                width: (hdr_w / 4).max(8),
                height: (hdr_h / 4).max(8),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let glass_view = glass_tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Slot 5: 1.0 原生分辨率 DisplayList UI & 歌词直通纹理
        let ui_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("slot5-ui-rgba8"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let ui_view = ui_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let bloom_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom-bg"),
            layout: bloom_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });

        let flicker_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("flicker-bg"),
            layout: flicker_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: flicker_buf.as_entire_binding(),
                },
            ],
        });

        let present_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present-bg"),
            layout: present_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&hdr_view),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&bloom_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&ui_view),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: flicker_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: wgpu::BindingResource::TextureView(&glass_view),
                },
            ],
        });

        (hdr_view, bloom_view, glass_view, ui_tex, ui_view, bloom_bg, flicker_bg, present_bg)
    }

    pub fn resize(&mut self, new_size: winit::dpi::PhysicalSize<u32>, tier: QualityTier) {
        if new_size.width == 0 || new_size.height == 0 {
            return;
        }
        self.size = new_size;
        self.bg_scale = tier.bg_scale();
        self.config.width = new_size.width;
        self.config.height = new_size.height;
        self.surface.configure(&self.device, &self.config);
        let (hdr_view, bloom_view, glass_view, ui_tex, ui_view, bloom_bg, flicker_bg, present_bg) =
            Self::create_size_targets(
                &self.device,
                &self.bloom_bgl,
                &self.flicker_bgl,
                &self.present_bgl,
                &self.uniform_buf,
                &self.flicker_buf,
                &self.sampler,
                new_size.width,
                new_size.height,
                self.bg_scale,
            );
        self.hdr_view = hdr_view;
        self.bloom_view = bloom_view;
        self.glass_view = glass_view;
        self.ui_tex = ui_tex;
        self.ui_view = ui_view;
        self.bloom_bg = bloom_bg;
        self.flicker_bg = flicker_bg;
        self.present_bg = present_bg;
    }

    pub fn render(
        &mut self,
        time: f32,
        dt: f32,
        sig: &SignalSnapshot,
        palette: &CuratedPalette,
        params: &StageRenderParams,
        egui_frame: Option<EguiRenderFrame<'_>>,
    ) -> Result<(), wgpu::SurfaceError> {
        // 若资源治理器档位变更导致背景缩放比例变化，动态重建离屏缓冲
        if (params.tier.bg_scale() - self.bg_scale).abs() > 0.01 {
            let sz = self.size;
            self.resize(sz, params.tier);
        }

        let is_light = if palette.surface == SurfaceMode::Light { 1.0 } else { 0.0 };
        let uniforms = StageUniforms {
            resolution: [self.config.width as f32, self.config.height as f32],
            time,
            dt,
            audio_a: [sig.rms, sig.bass, sig.mid, sig.high],
            audio_b: [sig.energy, sig.centroid, sig.flux, sig.beat_env],
            col_bg: [palette.bg[0], palette.bg[1], palette.bg[2], 1.0],
            col_primary: [palette.primary[0], palette.primary[1], palette.primary[2], 1.0],
            col_secondary: [
                palette.secondary[0],
                palette.secondary[1],
                palette.secondary[2],
                1.0,
            ],
            col_accent: [palette.accent[0], palette.accent[1], palette.accent[2], 1.0],
            mode_flags: [
                params.bg_mode as f32,
                is_light,
                if params.tier.bloom_enabled() { 1.0 } else { 0.0 },
                params.force_mode as f32,
            ],
            fg_flags: [
                if params.has_halo { 1.0 } else { 0.0 },
                if params.has_orbital { 1.0 } else { 0.0 },
                if params.has_ribbon { 1.0 } else { 0.0 },
                if params.has_starfield { 1.0 } else { 0.0 },
            ],
            fx_params: [params.speed, params.turbulence, params.brightness, params.cue_pulse],
            particle_params: [
                params.active_ratio,
                params.particle_size,
                params.swirl,
                params.burst_impulse,
            ],
            glass_rect0: params.glass_rect0,
            glass_rect1: params.glass_rect1,
            glass_meta: [
                params.glass_radius0,
                params.glass_radius1,
                params.split_scrim,
                if params.lyrics_on_right { 1.0 } else { 0.0 },
            ],
            motif_params: [
                params.motif_id as f32,
                params.motif_strength,
                params.motif_phase,
                params.motif_pulse,
            ],
        };
        self.queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));

        let output = self.surface.get_current_texture()?;
        let swap_view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("luma-6slot-encoder"),
            });

        // 按当前歌词意象精准控制粒子密度（爱心/雪花/花瓣/蝴蝶用精致中大尺度适量密度，雨丝用饱满细密雨幕）
        let motif_active = params.motif_id > 0 && params.motif_strength > 0.04;
        let active_particles = if motif_active {
            let cap = params.tier.max_particles().min(MAX_PARTICLE_CAPACITY);
            let desired = match params.motif_id {
                1 | 9 => 1800, // 雨幕 / 雷雨
                2 => 110,      // 心动浮心（大尺度玻璃散景爱心，浪漫克制不杂乱）
                3 => 220,      // 六瓣雪花晶花
                4 => 160,      // 樱花花瓣
                5 => 220,      // 四角星芒
                6 => 520,      // 炽焰火星
                11 => 56,      // 振翅蝴蝶
                12 => 42,      // 霓虹散景光斑
                _ => 180,      // 海浪/明月/晨光伴生光尘
            };
            desired.min(cap)
        } else if params.has_particles {
            ((params.tier.max_particles() as f32 * params.active_ratio.clamp(0.05, 1.0)) as u32)
                .min(MAX_PARTICLE_CAPACITY)
        } else {
            0
        };

        // Pass 1 (Compute): 更新显存粒子物理状态
        if active_particles > 0 {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("particle-compute"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.particle_compute_pipeline);
            cpass.set_bind_group(0, &self.particle_cs_bg, &[]);
            cpass.dispatch_workgroups(active_particles.div_ceil(64), 1, 1);
        }

        // Pass 2 (Slot 0 + Slot 2): 线性 Rgba16Float HDR 场景 + GPU 粒子实例化叠加
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr-scene-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.hdr_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&self.scene_pipeline);
            rpass.set_bind_group(0, &self.scene_bg, &[]);
            rpass.draw(0..3, 0..1);

            if active_particles > 0 {
                rpass.set_pipeline(&self.particle_render_pipeline);
                rpass.set_bind_group(0, &self.particle_render_bg, &[]);
                rpass.draw(0..6, 0..active_particles);
            }
        }

        // Pass 3 (Slot 3): 半分辨率 HDR Bloom（L2/L3 开启）
        if params.tier.bloom_enabled() && palette.surface == SurfaceMode::Dark {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr-bloom-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.bloom_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&self.bloom_pipeline);
            rpass.set_bind_group(0, &self.bloom_bg, &[]);
            rpass.draw(0..3, 0..1);
        }

        // Pass 3b (Slot 3b): 仅当有毛玻璃抽屉/浮层打开时更新 1/4 分辨率模糊纹理
        if params.glass_rect0[2] > 1.0 || params.glass_rect1[2] > 1.0 {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr-glass-blur-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.glass_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&self.glass_pipeline);
            rpass.set_bind_group(0, &self.bloom_bg, &[]);
            rpass.draw(0..3, 0..1);
        }

        // Pass 4 (Slot 4a Compute): GPU 零 CPU Readback 闪烁限制器规约
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gpu-flicker-limiter"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.flicker_compute_pipeline);
            cpass.set_bind_group(0, &self.flicker_bg, &[]);
            cpass.dispatch_workgroups(1, 1, 1);
        }

        // Pass 5 (Slot 4b + Slot 5): AgX Tone Mapping + 胶片噪点 + 原生分辨率 UI/歌词叠加
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("agx-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &swap_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&self.present_pipeline);
            rpass.set_bind_group(0, &self.present_bg, &[]);
            rpass.draw(0..3, 0..1);
        }

        // Pass 6 (OpenAI Intelligent UI 矢量舞台 + DPI 自适应 egui UI 硬件叠层)
        let mut extra_cmds = Vec::new();
        let mut to_free = Vec::new();
        if let Some(ef) = egui_frame {
            for (id, delta) in &ef.textures_delta.set {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, *id, delta);
            }
            extra_cmds = self.egui_renderer.update_buffers(
                &self.device,
                &self.queue,
                &mut encoder,
                ef.clipped_primitives,
                &ef.screen_descriptor,
            );
            {
                let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("egui-intelligent-ui-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &swap_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                let mut rpass = rpass.forget_lifetime();
                self.egui_renderer.render(
                    &mut rpass,
                    ef.clipped_primitives,
                    &ef.screen_descriptor,
                );
            }
            to_free.extend_from_slice(&ef.textures_delta.free);
        }

        self.queue
            .submit(extra_cmds.into_iter().chain(std::iter::once(encoder.finish())));
        output.present();
        for id in &to_free {
            self.egui_renderer.free_texture(id);
        }
        Ok(())
    }

    pub fn reconfigure(&mut self, tier: QualityTier) {
        let size = self.size;
        self.resize(size, tier);
    }

    /// 退出前等待所有在途 GPU 指令完成，避免 DXGI SwapChain 晚于 HWND 释放触发 0xC0000005。
    pub fn wait_idle_and_drop(self) {
        self.device.poll(wgpu::Maintain::Wait);
        drop(self);
    }

    /// 诊断/视觉自检截图：将当前已合成的完整 HDR + Liquid Glass + OpenAI Intelligent UI 舞台导出为 PNG（绝不在常规帧调用）。
    pub fn capture_png(
        &mut self,
        path: &Path,
        egui_overlay: Option<(&[egui::ClippedPrimitive], &egui_wgpu::ScreenDescriptor)>,
    ) -> Result<(), String> {
        let w = self.config.width.max(1);
        let h = self.config.height.max(1);
        let cap_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("luma-screenshot-tex"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let cap_view = cap_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let unpadded_bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("luma-screenshot-readback"),
            size: (padded_bpr as u64) * (h as u64),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("luma-screenshot-enc"),
            });
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("luma-screenshot-present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &cap_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&self.present_pipeline);
            rpass.set_bind_group(0, &self.present_bg, &[]);
            rpass.draw(0..3, 0..1);
        }
        let mut extra_cmds = Vec::new();
        if let Some((prims, screen_desc)) = egui_overlay {
            extra_cmds = self.egui_renderer.update_buffers(
                &self.device,
                &self.queue,
                &mut encoder,
                prims,
                screen_desc,
            );
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("luma-screenshot-egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &cap_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut rpass = rpass.forget_lifetime();
            self.egui_renderer.render(&mut rpass, prims, screen_desc);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &cap_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue
            .submit(extra_cmds.into_iter().chain(std::iter::once(encoder.finish())));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| format!("{e}"))?
            .map_err(|e| format!("{e:?}"))?;

        let mapped = slice.get_mapped_range();
        let is_bgra = matches!(
            self.config.format,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for row in 0..(h as usize) {
            let src = &mapped[(row * padded_bpr as usize)..(row * padded_bpr as usize + unpadded_bpr as usize)];
            let dst = &mut rgba[(row * w as usize * 4)..((row + 1) * w as usize * 4)];
            if is_bgra {
                for (s, d) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
            } else {
                dst.copy_from_slice(src);
            }
        }
        drop(mapped);
        readback.unmap();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        image::save_buffer(path, &rgba, w, h, image::ColorType::Rgba8)
            .map_err(|e| format!("保存截图失败: {e}"))
    }
}

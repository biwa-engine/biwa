//! 描画の指示 (`core::draw::DrawList`) を GPU で描く (wgpu)。
//!
//! 外から見えるのは [`Renderer`] と [`RenderError`] だけで、wgpu / etagere の型は出さない。
//! 描く先は raw-window-handle のトレイトを実装したウィンドウなら何でもよい
//! (ウィンドウを作るのは `biwa-player-platform`)。
//!
//! 塗りの矩形もグリフも画像も「中心・大きさ・変換 (2x2 の行列) を持つインスタンスの矩形」として
//! 1 つのシェーダに流す。重なりの順は描画の指示の順のまま保たれる。パイプラインは合成方法 (`Blend`) ごとに 1 本ある。
//!
//! - canvas の転換 (`DrawItem::BeginLayer` 〜 `EndLayer`・`DrawItem::Transition`) は、前と後の画面を
//!   それぞれテクスチャに描いてから (画面より先の描画のパス)、転換のシェーダ (`transition.wgsl`) で混ぜて描く。
//!
//! - グリフはアルファだけのアトラス (`atlas.rs`) に載せ、色はシェーダで掛ける。
//! - 画像は 1 枚ずつテクスチャにする ([`Renderer::upload_image`])。テクスチャが替わるところで描画の呼び出しを区切る。
//! - 切り取り (`DrawItem::Clip`) は scissor にする。
//! - 描画の指示は描画先の中の矩形 (`area`。レターボックスの中身) に描く。外は黒で塗る。
//! - バックエンドは wgpu が選ぶ (Vulkan / Metal / DX12 / GL)。ノベルゲームに独立 GPU は要らないので省電力の GPU を選ぶ。
//! - vsync (`Fifo`) で描く。描き直しが要らないときに呼ばないのは呼ぶ側 (player) の仕事。

mod atlas;

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use biwa_player_core::draw::{Blend, DrawItem, DrawList, TransitionKind};
use biwa_player_core::geometry::{Color, Rect};
use biwa_player_core::image::{DecodedImage, ImageHandle};
use biwa_player_core::text::GlyphRasterizer;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};

use atlas::GlyphAtlas;

/// 1 フレームを描いた結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    /// 描いて画面に出した。
    Presented,
    /// ウィンドウが見えていないので描かなかった。見えるようになったら描き直すこと。
    Hidden,
    /// 描き先の準備がまだで描かなかった (大きさが変わった途中など)。すぐ描き直してよい。
    Retry,
}

/// 描画のエラー。
#[derive(Debug, Clone)]
pub struct RenderError(String);

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RenderError {}

fn error(context: &str, e: impl fmt::Display) -> RenderError {
    RenderError(format!("{context}: {e}"))
}

/// 描く先のウィンドウ。
pub trait RenderTarget: HasWindowHandle + HasDisplayHandle + fmt::Debug + Send + Sync + 'static {}

impl<T: HasWindowHandle + HasDisplayHandle + fmt::Debug + Send + Sync + 'static> RenderTarget for T {}

/// インスタンス 1 つ (= 矩形 1 つ)。シェーダの `Instance` と同じ並び。
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    /// 中心 (物理ピクセル)。
    center: [f32; 2],
    /// 幅と高さ (物理ピクセル)。
    size: [f32; 2],
    uv: [f32; 4],
    color: [f32; 4],
    mode: u32,
    /// 中心からの位置に掛ける 2x2 の行列 (a, b, c, d)。
    xform: [f32; 4],
    /// 角丸の半径と枠の太さ (物理ピクセル。塗りの矩形だけが使う。枠が 0 なら塗りつぶし)。
    radius: [f32; 4],
    border: f32,
    /// 角丸の枠の中心と半分の大きさ (cx, cy, hw, hh。インスタンスの中心と同じ座標)。半径も枠も 0 なら使わない。
    mask: [f32; 4],
}

const MODE_FILL: u32 = 0;
const MODE_GLYPH: u32 = 1;
const MODE_IMAGE: u32 = 2;

const IDENTITY: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// 転換のシェーダの `Params` と同じ並び。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct TransitionParams {
    rect: [f32; 4],
    progress: f32,
    kind: u32,
    param: f32,
    alpha: f32,
}

/// 描画の呼び出しが使うテクスチャ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// グリフのアトラス (塗りの矩形もこれで描く。テクスチャは読まない)。
    Atlas,
    Image(ImageHandle),
}

/// 描き方 1 つ。
#[derive(Debug, Clone, PartialEq)]
enum Command {
    Draw { binding: Binding, blend: Blend, instances: Range<u32> },
    Clip(Option<Rect>),
    Transition { old: u32, new: u32, rule: Option<ImageHandle>, params: TransitionParams },
}

/// 1 つの描く先 (画面か、転換のためのテクスチャ) への描き方の列。
#[derive(Debug, Default)]
struct Pass {
    commands: Vec<Command>,
}

/// 転換のために描くテクスチャ。
struct LayerTarget {
    size: (u32, u32),
    view: wgpu::TextureView,
    /// このテクスチャに描くときの `Globals`。
    globals: wgpu::Buffer,
    globals_group: wgpu::BindGroup,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    /// 合成方法ごとのパイプライン。
    pipelines: HashMap<Blend, wgpu::RenderPipeline>,
    transition_pipeline: wgpu::RenderPipeline,
    globals_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    transition_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    globals: wgpu::Buffer,
    globals_group: wgpu::BindGroup,
    atlas_bind_group: wgpu::BindGroup,
    images: HashMap<ImageHandle, (wgpu::TextureView, wgpu::BindGroup)>,
    /// ルール画像が無いときに代わりに使う 1x1 の白。
    blank: wgpu::TextureView,
    layers: HashMap<u32, LayerTarget>,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    atlas: GlyphAtlas,
    adapter: String,
}

/// 合成方法の、乗算済みアルファの上での式。
fn blend_state(blend: Blend) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
    let over = BlendComponent { src_factor: F::One, dst_factor: F::OneMinusSrcAlpha, operation: Op::Add };
    let color = match blend {
        Blend::Normal => over,
        // 足す (光)。
        Blend::Add => BlendComponent { src_factor: F::One, dst_factor: F::One, operation: Op::Add },
        // src × dst + dst × (1 - src_a)。透明な所は下がそのまま残る。
        Blend::Multiply => BlendComponent { src_factor: F::Dst, dst_factor: F::OneMinusSrcAlpha, operation: Op::Add },
        // src + dst × (1 - src) (= 1 - (1 - src)(1 - dst))。
        Blend::Screen => BlendComponent { src_factor: F::One, dst_factor: F::OneMinusSrc, operation: Op::Add },
    };
    let alpha = match blend {
        Blend::Add => BlendComponent { src_factor: F::Zero, dst_factor: F::One, operation: Op::Add },
        _ => over,
    };
    wgpu::BlendState { color, alpha }
}

impl Renderer {
    /// `target` に描く準備をする。`width` / `height` は物理ピクセル。
    pub fn new<T: RenderTarget>(target: Arc<T>, width: u32, height: u32) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(
            Box::new(target.clone()),
        ));
        let surface = instance.create_surface(target).map_err(|e| error("failed to create a surface", e))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| error("no GPU adapter is available", e))?;
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("biwa"),
            required_features: wgpu::Features::empty(),
            // GL (古い GPU の逃げ道) でも動く範囲に留める。
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| error("failed to open the GPU device", e))?;

        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or_else(|| RenderError("the surface is not supported by the GPU adapter".into()))?;
        let caps = surface.get_capabilities(&adapter);
        if let Some(format) = caps.formats.iter().copied().find(wgpu::TextureFormat::is_srgb) {
            config.format = format;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("biwa shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let uniform = |binding: u32, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let sampler_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa globals"),
            entries: &[uniform(0, wgpu::ShaderStages::VERTEX)],
        });
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa texture"),
            entries: &[texture(0), sampler_entry(1)],
        });
        let transition_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa transition"),
            entries: &[
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture(1),
                texture(2),
                texture(3),
                sampler_entry(4),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("biwa pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let make_pipeline = |blend: Blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("biwa pipeline"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<Instance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Uint32, 5 => Float32x4,
                            6 => Float32x4, 7 => Float32, 8 => Float32x4
                        ],
                    })],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: config.format,
                        blend: Some(blend_state(blend)),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines: HashMap<Blend, wgpu::RenderPipeline> =
            [Blend::Normal, Blend::Add, Blend::Multiply, Blend::Screen].into_iter().map(|b| (b, make_pipeline(b))).collect();

        let transition_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("biwa transition shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("transition.wgsl").into()),
        });
        let transition_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("biwa transition pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&transition_layout)],
            immediate_size: 0,
        });
        let transition_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("biwa transition pipeline"),
            layout: Some(&transition_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &transition_shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &transition_shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(blend_state(Blend::Normal)),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("biwa globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_group = globals_bind_group(&device, &globals_layout, &globals);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("biwa sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let atlas = GlyphAtlas::new(&device);
        let atlas_view = atlas.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let atlas_bind_group = bind_group(&device, &texture_layout, &atlas_view, &sampler, "biwa atlas");
        let blank = white_texture(&device, &queue);
        let instance_capacity = 1024;
        let instances = Self::instance_buffer(&device, instance_capacity);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipelines,
            transition_pipeline,
            globals_layout,
            texture_layout,
            transition_layout,
            sampler,
            globals,
            globals_group,
            atlas_bind_group,
            images: HashMap::new(),
            blank,
            layers: HashMap::new(),
            instances,
            instance_capacity,
            atlas,
            adapter: adapter_name,
        })
    }

    /// 選ばれた GPU (ログ用)。
    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// 描く先の大きさが変わった (物理ピクセル)。
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// 画像を GPU に上げる。以後、描画の指示の `DrawItem::Image` で描ける。
    pub fn upload_image(&mut self, image: ImageHandle, decoded: &DecodedImage) {
        let size = wgpu::Extent3d { width: decoded.width.max(1), height: decoded.height.max(1), depth_or_array_layers: 1 };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("biwa image"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // 画像は sRGB で書かれているので、読むときに GPU が線形に戻す。
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if decoded.width > 0 && decoded.height > 0 {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &decoded.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(decoded.width * 4),
                    rows_per_image: Some(decoded.height),
                },
                size,
            );
        }
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let group = bind_group(&self.device, &self.texture_layout, &view, &self.sampler, "biwa image");
        self.images.insert(image, (view, group));
    }

    /// 読み込んだ画像のテクスチャを全部捨てる (ゲームをやり直すとき。画像の番号が振り直されるため)。
    pub fn clear_images(&mut self) {
        self.images.clear();
    }

    /// 1 フレーム描く。グリフの画像が要れば `glyphs` に頼む。
    ///
    /// 描画の指示の座標は `area` (描画先の中の矩形、物理ピクセル) の左上を原点とする。
    /// `area` の外は黒で塗り、指示はその中だけに描く。
    pub fn render(
        &mut self,
        list: &DrawList,
        glyphs: &mut dyn GlyphRasterizer,
        area: Rect,
    ) -> Result<FrameStatus, RenderError> {
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            // macOS の wgpu は、ウィンドウが見えていない (作った直後でまだ画面に出ていない、最小化した ...) 間は
            // 描き先を渡さない (wgpu#8309 の回避)。見えるようになってから描き直してもらう。
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(FrameStatus::Hidden),
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(FrameStatus::Retry),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return Ok(FrameStatus::Retry);
            }
            other => return Err(RenderError(format!("failed to acquire a frame: {other:?}"))),
        };

        let (surface_w, surface_h) = (self.config.width, self.config.height);
        let area = clamp_area(area, surface_w, surface_h);
        let full = area == (0, 0, surface_w, surface_h);
        // 中身の背景。外 (レターボックスの帯) は下の clear の黒になる。
        let background = (!full).then(|| Instance {
            center: [area.2 as f32 / 2.0, area.3 as f32 / 2.0],
            size: [area.2 as f32, area.3 as f32],
            uv: [0.0; 4],
            color: linear(list.clear),
            mode: MODE_FILL,
            xform: IDENTITY,
            radius: [0.0; 4],
            mask: [0.0; 4],
            border: 0.0,
        });
        let (instances, surface_pass, layer_passes) = self.build(list, glyphs, background);
        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instances = Self::instance_buffer(&self.device, self.instance_capacity);
        }
        if !instances.is_empty() {
            self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));
        }
        let size = [surface_w as f32, surface_h as f32, area.0 as f32, area.1 as f32];
        self.queue.write_buffer(&self.globals, 0, bytemuck::cast_slice(&size));

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("biwa frame") });
        // 転換の前と後の画面を、画面より先にテクスチャに描く。
        self.prepare_layers(&layer_passes);
        for (layer, _, pass) in &layer_passes {
            let target = &self.layers[layer];
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("biwa layer"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_vertex_buffer(0, self.instances.slice(..));
            self.run(&mut rpass, &target.globals_group, pass, None, &mut std::iter::empty());
        }

        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        // 転換のシェーダの引数は、パスの外で作っておく (パスはそれを借りる)。
        let transition_groups = self.transition_groups(&surface_pass);
        {
            let clear = if full { linear(list.clear) } else { [0.0, 0.0, 0.0, 1.0] };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("biwa frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(clear[0]),
                            g: f64::from(clear[1]),
                            b: f64::from(clear[2]),
                            a: f64::from(clear[3]),
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if !surface_pass.commands.is_empty() {
                // はみ出した絵 (画面の外から滑り込む立ち絵など) が帯に描かれないよう、中身の範囲で切る。
                pass.set_scissor_rect(area.0, area.1, area.2, area.3);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                self.run(&mut pass, &self.globals_group, &surface_pass, Some(area), &mut transition_groups.iter());
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        let used: Vec<u32> = layer_passes.iter().map(|(l, _, _)| *l).collect();
        self.layers.retain(|l, _| used.contains(l));
        Ok(FrameStatus::Presented)
    }

    /// 1 つの描く先への描き方の列を流す。`area` は画面の中身の範囲 (切り取りの基準。テクスチャへ描くときは `None`)。
    fn run<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        globals: &'a wgpu::BindGroup,
        commands: &Pass,
        area: Option<(u32, u32, u32, u32)>,
        transitions: &mut dyn Iterator<Item = &'a wgpu::BindGroup>,
    ) {
        pass.set_bind_group(0, globals, &[]);
        for command in &commands.commands {
            match command {
                Command::Draw { binding, blend, instances } => {
                    let group = match binding {
                        Binding::Atlas => &self.atlas_bind_group,
                        Binding::Image(image) => &self.images[image].1,
                    };
                    pass.set_pipeline(&self.pipelines[blend]);
                    pass.set_bind_group(0, globals, &[]);
                    pass.set_bind_group(1, group, &[]);
                    pass.draw(0..6, instances.clone());
                }
                Command::Clip(clip) => {
                    if let Some(area) = area {
                        let (x, y, w, h) = scissor(*clip, area.2, area.3);
                        pass.set_scissor_rect(area.0 + x, area.1 + y, w, h);
                    }
                }
                Command::Transition { .. } => {
                    if let Some(group) = transitions.next() {
                        pass.set_pipeline(&self.transition_pipeline);
                        pass.set_bind_group(0, globals, &[]);
                        pass.set_bind_group(1, group, &[]);
                        pass.draw(0..6, 0..1);
                    }
                }
            }
        }
    }

    /// 転換のためのテクスチャを、要る大きさで用意する。
    fn prepare_layers(&mut self, passes: &[(u32, Rect, Pass)]) {
        for (layer, rect, _) in passes {
            let size = (rect.width.ceil().max(1.0) as u32, rect.height.ceil().max(1.0) as u32);
            if self.layers.get(layer).is_none_or(|t| t.size != size) {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("biwa layer"),
                    size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let globals = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("biwa layer globals"),
                    size: 16,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let globals_group = globals_bind_group(&self.device, &self.globals_layout, &globals);
                self.layers.insert(*layer, LayerTarget { size, view, globals, globals_group });
            }
            // テクスチャの左上が `rect` の左上になるよう、原点をずらす。
            let target = &self.layers[layer];
            let globals = [size.0 as f32, size.1 as f32, -rect.x, -rect.y];
            self.queue.write_buffer(&target.globals, 0, bytemuck::cast_slice(&globals));
        }
    }

    /// 画面のパスにある転換の、シェーダの引数 (順に)。
    fn transition_groups(&self, pass: &Pass) -> Vec<wgpu::BindGroup> {
        pass.commands
            .iter()
            .filter_map(|c| match c {
                Command::Transition { old, new, rule, params } => {
                    let (Some(old), Some(new)) = (self.layers.get(old), self.layers.get(new)) else {
                        return None;
                    };
                    let mut params = *params;
                    // ルール画像がまだ読めていなければクロスフェードにする。
                    let rule = match rule.and_then(|r| self.images.get(&r)) {
                        Some((view, _)) => view,
                        None => {
                            if params.kind == 2 {
                                params.kind = 0;
                            }
                            &self.blank
                        }
                    };
                    let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("biwa transition params"),
                        size: std::mem::size_of::<TransitionParams>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    self.queue.write_buffer(&buffer, 0, bytemuck::bytes_of(&params));
                    Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("biwa transition"),
                        layout: &self.transition_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&old.view) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&new.view) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(rule) },
                            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                        ],
                    }))
                }
                _ => None,
            })
            .collect()
    }

    /// 描画の指示をインスタンスの列と、描く先ごとの描き方の列にする。
    /// `BeginLayer` 〜 `EndLayer` の間は、そのテクスチャへのパスに入る。
    #[allow(clippy::type_complexity)]
    fn build(
        &mut self,
        list: &DrawList,
        glyphs: &mut dyn GlyphRasterizer,
        background: Option<Instance>,
    ) -> (Vec<Instance>, Pass, Vec<(u32, Rect, Pass)>) {
        let mut out = Vec::with_capacity(list.items.len() + 1);
        let mut surface = Pass::default();
        let mut layers: Vec<(u32, Rect, Pass)> = Vec::new();
        let mut in_layer = false;
        let push = |out: &mut Vec<Instance>, pass: &mut Pass, binding: Binding, blend: Blend, instance: Instance| {
            let index = out.len() as u32;
            out.push(instance);
            match pass.commands.last_mut() {
                Some(Command::Draw { binding: b, blend: m, instances }) if *b == binding && *m == blend => {
                    instances.end = index + 1
                }
                _ => pass.commands.push(Command::Draw { binding, blend, instances: index..index + 1 }),
            }
        };
        if let Some(bg) = background {
            push(&mut out, &mut surface, Binding::Atlas, Blend::Normal, bg);
        }

        for item in &list.items {
            let pass = if in_layer { &mut layers.last_mut().expect("in a layer").2 } else { &mut surface };
            match *item {
                DrawItem::Rect { rect, color } => push(
                    &mut out,
                    pass,
                    Binding::Atlas,
                    Blend::Normal,
                    Instance {
                        center: [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0],
                        size: [rect.width, rect.height],
                        uv: [0.0; 4],
                        color: linear(color),
                        mode: MODE_FILL,
                        xform: IDENTITY,
                        radius: [0.0; 4],
                        mask: [0.0; 4],
                        border: 0.0,
                    },
                ),
                DrawItem::RoundedRect { rect, color, radius, border } => push(
                    &mut out,
                    pass,
                    Binding::Atlas,
                    Blend::Normal,
                    Instance {
                        center: [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0],
                        size: [rect.width, rect.height],
                        uv: [0.0; 4],
                        color: linear(color),
                        mode: MODE_FILL,
                        xform: IDENTITY,
                        radius,
                        border,
                        mask: [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0, rect.width / 2.0, rect.height / 2.0],
                    },
                ),
                DrawItem::Glyph { key, x, y, color } => {
                    let Some(g) = self.atlas.get(key, glyphs, &self.queue) else {
                        continue;
                    };
                    // ピクセルの格子に合わせてにじまないようにする。
                    let left = (x + g.left).round();
                    let top = (y + g.top).round();
                    push(
                        &mut out,
                        pass,
                        Binding::Atlas,
                        Blend::Normal,
                        Instance {
                            center: [left + g.width / 2.0, top + g.height / 2.0],
                            size: [g.width, g.height],
                            uv: g.uv,
                            color: linear(color),
                            mode: MODE_GLYPH,
                            xform: IDENTITY,
                            radius: [0.0; 4],
                            mask: [0.0; 4],
                            border: 0.0,
                        },
                    );
                }
                DrawItem::Image { image, center_x, center_y, width, height, transform, alpha, mask, blend } => {
                    // まだ上がっていない画像は描かない (読み込みが終われば次のフレームで出る)。
                    if !self.images.contains_key(&image) {
                        continue;
                    }
                    push(
                        &mut out,
                        pass,
                        Binding::Image(image),
                        blend,
                        Instance {
                            center: [center_x, center_y],
                            size: [width, height],
                            uv: [0.0, 0.0, 1.0, 1.0],
                            color: [1.0, 1.0, 1.0, alpha],
                            mode: MODE_IMAGE,
                            xform: transform,
                            radius: mask.map_or([0.0; 4], |m| m.radius),
                            mask: mask.map_or([0.0; 4], |m| {
                                let r = m.rect;
                                [r.x + r.width / 2.0, r.y + r.height / 2.0, r.width / 2.0, r.height / 2.0]
                            }),
                            border: 0.0,
                        },
                    );
                }
                DrawItem::Solid { center_x, center_y, width, height, transform, color, blend } => push(
                    &mut out,
                    pass,
                    Binding::Atlas,
                    blend,
                    Instance {
                        center: [center_x, center_y],
                        size: [width, height],
                        uv: [0.0; 4],
                        color: linear(color),
                        mode: MODE_FILL,
                        xform: transform,
                        radius: [0.0; 4],
                        mask: [0.0; 4],
                        border: 0.0,
                    },
                ),
                DrawItem::Clip(clip) => pass.commands.push(Command::Clip(clip)),
                DrawItem::BeginLayer { layer, rect } => {
                    layers.push((layer, rect, Pass::default()));
                    in_layer = true;
                }
                DrawItem::EndLayer => in_layer = false,
                DrawItem::Transition { old, new, rect, kind, progress, param, rule, alpha } => {
                    pass.commands.push(Command::Transition {
                        old,
                        new,
                        rule,
                        params: TransitionParams {
                            rect: [rect.x, rect.y, rect.width, rect.height],
                            progress,
                            kind: match kind {
                                TransitionKind::Crossfade => 0,
                                TransitionKind::Wipe => 1,
                                TransitionKind::Rule => 2,
                            },
                            param,
                            alpha,
                        },
                    });
                }
            }
        }
        (out, surface, layers)
    }

    fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("biwa instances"),
            size: (capacity * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }
}

fn globals_bind_group(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, globals: &wgpu::Buffer) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("biwa globals"),
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
    })
}

/// 1x1 の白いテクスチャ。
fn white_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
    let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("biwa blank"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        &[255, 255, 255, 255],
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
        size,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// 中身の範囲を、描画先に収まる整数の矩形 (x, y, 幅, 高さ) にする。空なら描画先全体。
fn clamp_area(area: Rect, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = scissor(Some(area), width, height);
    if w == 0 || h == 0 { (0, 0, width, height) } else { (x, y, w, h) }
}

/// 切り取りの範囲を、描画先に収まる scissor の矩形 (x, y, 幅, 高さ) にする。
fn scissor(clip: Option<Rect>, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let Some(r) = clip else {
        return (0, 0, width, height);
    };
    let x0 = r.x.floor().clamp(0.0, width as f32) as u32;
    let y0 = r.y.floor().clamp(0.0, height as f32) as u32;
    let x1 = (r.x + r.width).ceil().clamp(0.0, width as f32) as u32;
    let y1 = (r.y + r.height).ceil().clamp(0.0, height as f32) as u32;
    (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
}

/// sRGB の 8 bit の色を、線形の 0〜1 にする (描画先は sRGB の形式なので GPU が戻す)。
fn linear(c: Color) -> [f32; 4] {
    let ch = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    [ch(c.r), ch(c.g), ch(c.b), f32::from(c.a) / 255.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scissor_is_clamped_to_the_target() {
        assert_eq!(scissor(None, 800, 600), (0, 0, 800, 600));
        assert_eq!(scissor(Some(Rect::new(10.2, 20.0, 100.0, 50.5)), 800, 600), (10, 20, 101, 51));
        assert_eq!(scissor(Some(Rect::new(-50.0, -50.0, 2000.0, 2000.0)), 800, 600), (0, 0, 800, 600));
        assert_eq!(scissor(Some(Rect::new(900.0, 0.0, 10.0, 10.0)), 800, 600), (800, 0, 0, 10));
    }
}

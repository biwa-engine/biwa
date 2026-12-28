//! 描画の指示 (`core::draw::DrawList`) を GPU で描く (wgpu)。
//!
//! 外から見えるのは [`Renderer`] と [`RenderError`] だけで、wgpu / etagere の型は出さない。
//! 描く先は raw-window-handle のトレイトを実装したウィンドウなら何でもよい
//! (ウィンドウを作るのは `biwa-player-platform`)。
//!
//! 塗りの矩形もグリフも画像も「中心・大きさ・変換 (2x2 の行列) を持つインスタンスの矩形」として
//! 1 つのシェーダに流す。重なりの順は描画の指示の順のまま保たれる。パイプラインは合成方法 (`Blend`) ごとに 1 本ある。
//!
//! - 色は sRGB の値のまま合成する (描く先も画像も sRGB でない形式にし、GPU に線形へ戻させない)。Web と同じ見え方になる。
//! - canvas の物体を描くテクスチャ (`DrawItem::BeginLayer` 〜 `EndLayer`。入れ子にしてよい) は、画面より先に、
//!   描き終わった順に描く。効果 (`DrawItem::Filter`、`effects.wgsl`)・マスク (`DrawItem::Mask`)・
//!   転換 (`DrawItem::Transition`、`transition.wgsl`) もテクスチャからテクスチャへの段で、同じ順に並ぶ。
//! - 描いたテクスチャは `DrawItem::Layer` で描く先に合成する。高度な合成 (4 以上) は、描く先の今の中身を写し
//!   (描画のパスを区切ってテクスチャを複製する)、`blend.wgsl` で混ぜて書き込む。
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

use biwa_player_core::draw::{Blend, DrawItem, DrawList, FilterOp, MaskMode, ParticleTexture, ShaderSource, TransitionKind};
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
pub trait RenderTarget:
    HasWindowHandle + HasDisplayHandle + fmt::Debug + Send + Sync + 'static
{
}

impl<T: HasWindowHandle + HasDisplayHandle + fmt::Debug + Send + Sync + 'static> RenderTarget
    for T
{
}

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
    /// 射影の行 (g, h, i)。`DrawItem::Image` の `perspective` (アフィンなら 0, 0, 1)。
    persp: [f32; 3],
}

const MODE_FILL: u32 = 0;
const MODE_GLYPH: u32 = 1;
const MODE_IMAGE: u32 = 2;
/// 乗算済みアルファのテクスチャ (canvas の物体を描いたもの)。
const MODE_LAYER: u32 = 3;

const IDENTITY: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const NO_PERSPECTIVE: [f32; 3] = [0.0, 0.0, 1.0];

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

/// ピクセルの式の shader の uniform の数 (箱 4 つ・スロット 64 個。`core::shader` の `Params`)。
const PROGRAM_UNIFORMS: usize = 68;

/// メッシュ・破片の shader の uniform の数 (箱 4・(幅, 高さ, 列, 行) 4・スロット 64)。
const GEOMETRY_UNIFORMS: usize = 72;

/// パーティクルの shader の uniform の数 (m0・m1・e0・e1・e2 の 20・スロット 64)。
const PARTICLE_UNIFORMS: usize = 88;

/// 図形のテクスチャか (番号が `FIGURE_IMAGE_BASE` から動画の番号の前まで)。
fn is_figure(image: ImageHandle) -> bool {
    (biwa_player_core::figure::FIGURE_IMAGE_BASE..0x8000_0000).contains(&image.0)
}

/// 効果のシェーダ (`effects.wgsl`) の `Params` と同じ並び。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct EffectParams {
    m: [[f32; 4]; 5],
    a: [f32; 4],
}

/// 高度な合成のシェーダ (`blend.wgsl`) の `Params` と同じ並び。
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct BlendParams {
    center: [f32; 2],
    size: [f32; 2],
    xform: [f32; 4],
    /// 射影の行 (g, h, i, -)。
    persp: [f32; 4],
    mode: u32,
    alpha: f32,
    _pad: [f32; 2],
}

/// 上げた画像 1 枚 (動画の絵は同じテクスチャに書き直す)。
struct GpuImage {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// 描画の呼び出しが使うテクスチャ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Binding {
    /// グリフのアトラス (塗りの矩形もこれで描く。テクスチャは読まない)。
    Atlas,
    Image(ImageHandle),
    /// canvas の物体を描いたテクスチャ。
    Layer(u32),
    /// ワイプのマスクの横のグラデーション。
    Ramp,
}

/// 描き方 1 つ。
#[derive(Debug, Clone, PartialEq)]
enum Command {
    Draw {
        binding: Binding,
        blend: Blend,
        instances: Range<u32>,
    },
    Clip(Option<Rect>),
    Transition {
        old: u32,
        new: u32,
        rule: Option<ImageHandle>,
        params: TransitionParams,
    },
    /// パーティクル (粒 `count` 個)。
    Particles {
        texture: ParticleTexture,
        key: u64,
        blend: Blend,
        uniforms: Vec<f32>,
        count: u32,
    },
    /// 高度な合成: 描く先の今の中身を写してから、`layer` を混ぜて書き込む。
    Advanced {
        layer: u32,
        params: BlendParams,
    },
}

/// 1 つの描く先 (画面か、テクスチャ) への描き方の列。
#[derive(Debug, Default)]
struct Pass {
    commands: Vec<Command>,
}

/// テクスチャからテクスチャへの段。描き終わった順に並ぶ。
#[derive(Debug)]
enum Step {
    /// テクスチャ `layer` に描く (`rect` は描く範囲。指示の座標の原点をその左上にずらす)。
    Layer { layer: u32, rect: Rect, pass: Pass },
    /// 効果かマスク (`effects.wgsl`)。`aux` はマスクのテクスチャ。
    Effect {
        src: u32,
        aux: Option<u32>,
        dst: u32,
        kind: EffectShader,
        params: EffectParams,
    },
    /// メッシュ・破片の式の shader (頂点を動かして `src` を貼る)。`uniforms` は 72 個。
    Geometry {
        src: u32,
        dst: u32,
        key: u64,
        uniforms: Vec<f32>,
        shape: GeometryShape,
    },
    /// ピクセルの式の shader (`core::shader` が生成した WGSL)。`uniforms` は箱 4 つ・スロット 64 個。
    Program {
        src: u32,
        dst: u32,
        key: u64,
        uniforms: Vec<f32>,
    },
}

/// メッシュ・破片の頂点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GeometryShape {
    /// `cols` × `rows` の格子。
    Mesh { cols: u32, rows: u32 },
    /// 破片の頂点の列 (`DrawList::geometries` の鍵)。
    Shatter { geometry: u64 },
}

/// 式から作る shader の使い方 (パイプラインの作り方が違う)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ProgramUse {
    Pixel,
    Mesh,
    Shard,
    Particle(Blend),
}

/// `effects.wgsl` の入口。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum EffectShader {
    Matrix,
    Blur,
    Mosaic,
    Mask,
}

/// canvas の物体を描くテクスチャ。
struct LayerTarget {
    size: (u32, u32),
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// このテクスチャに描くときの `Globals`。
    globals: wgpu::Buffer,
    globals_group: wgpu::BindGroup,
    /// このテクスチャを読むときの引数 (`texture_layout`)。
    sample_group: wgpu::BindGroup,
}

/// 描く先。
#[derive(Clone, Copy)]
enum Target<'a> {
    Surface(&'a wgpu::TextureView),
    Layer(u32),
}

pub struct Renderer {
    /// 描く先のウィンドウ。画面なしで描く ([`Renderer::headless`]) ときは `None`。
    surface: Option<wgpu::Surface<'static>>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    /// GPU の合成で描ける合成方法 (0〜3) ごとのパイプライン。
    pipelines: HashMap<Blend, wgpu::RenderPipeline>,
    transition_pipeline: wgpu::RenderPipeline,
    effect_pipelines: HashMap<EffectShader, wgpu::RenderPipeline>,
    /// 式から作った shader のパイプライン (鍵は `ShaderSource::key` と使い方)。作れなかったものは `None`。
    program_pipelines: HashMap<(u64, ProgramUse), Option<wgpu::RenderPipeline>>,
    /// パーティクルの shader の引数の形 (uniform・粒の画像・sampler)。
    particle_layout: wgpu::BindGroupLayout,
    /// メッシュの格子の頂点 (大きさごと) と、破片の頂点 (鍵ごと)。値は (バッファ, 頂点の数)。
    grid_buffers: HashMap<(u32, u32), (wgpu::Buffer, u32)>,
    shard_buffers: HashMap<u64, (wgpu::Buffer, u32)>,
    advanced_pipeline: wgpu::RenderPipeline,
    globals_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    transition_layout: wgpu::BindGroupLayout,
    effect_layout: wgpu::BindGroupLayout,
    advanced_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    globals: wgpu::Buffer,
    globals_group: wgpu::BindGroup,
    atlas_bind_group: wgpu::BindGroup,
    images: HashMap<ImageHandle, GpuImage>,
    /// 図形のテクスチャの中身の鍵 (同じなら描き直さない)。
    figure_keys: HashMap<ImageHandle, u64>,
    /// ルール画像が無いときに代わりに使う 1x1 の白。
    blank: wgpu::TextureView,
    /// ワイプのマスクの横のグラデーション (左が黒、右が白)。
    ramp_group: wgpu::BindGroup,
    layers: HashMap<u32, LayerTarget>,
    /// 高度な合成で、描く先の中身を写すテクスチャ (大きさごと)。
    backdrops: HashMap<(u32, u32), (wgpu::Texture, wgpu::TextureView)>,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    atlas: GlyphAtlas,
    adapter: String,
}

/// 合成方法の、乗算済みアルファの上での式 (0〜3。高度な合成は `blend.wgsl`)。
fn blend_state(blend: Blend) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation as Op};
    let over = BlendComponent {
        src_factor: F::One,
        dst_factor: F::OneMinusSrcAlpha,
        operation: Op::Add,
    };
    let color = match blend {
        // 足す (光)。
        Blend::Add => BlendComponent {
            src_factor: F::One,
            dst_factor: F::One,
            operation: Op::Add,
        },
        // src × dst + dst × (1 - src_a)。透明な所は下がそのまま残る。
        Blend::Multiply => BlendComponent {
            src_factor: F::Dst,
            dst_factor: F::OneMinusSrcAlpha,
            operation: Op::Add,
        },
        // src + dst × (1 - src) (= 1 - (1 - src)(1 - dst))。
        Blend::Screen => BlendComponent {
            src_factor: F::One,
            dst_factor: F::OneMinusSrc,
            operation: Op::Add,
        },
        _ => over,
    };
    let alpha = match blend {
        Blend::Add => BlendComponent {
            src_factor: F::Zero,
            dst_factor: F::One,
            operation: Op::Add,
        },
        _ => over,
    };
    wgpu::BlendState { color, alpha }
}

/// GPU の合成で描ける合成方法。
const BASIC_BLENDS: [Blend; 4] = [Blend::Normal, Blend::Add, Blend::Multiply, Blend::Screen];

impl Renderer {
    /// `target` に描く準備をする。`width` / `height` は物理ピクセル。
    pub fn new<T: RenderTarget>(
        target: Arc<T>,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(target.clone())),
        );
        let surface = instance
            .create_surface(target)
            .map_err(|e| error("failed to create a surface", e))?;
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
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| error("failed to open the GPU device", e))?;

        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or_else(|| RenderError("the surface is not supported by the GPU adapter".into()))?;
        let caps = surface.get_capabilities(&adapter);
        // sRGB の値のまま合成するので、GPU が線形と相互に直す sRGB の形式は避ける (Web と同じ見え方)。
        if let Some(format) = caps.formats.iter().copied().find(|f| !f.is_srgb()) {
            config.format = format;
        }
        config.present_mode = wgpu::PresentMode::Fifo;
        surface.configure(&device, &config);
        Ok(Self::with_device(
            Some(surface),
            device,
            queue,
            config,
            adapter_name,
        ))
    }

    /// 画面 (ウィンドウ) なしで描く準備をする。描いた絵は [`Renderer::render_offscreen`] で RGBA の画素として受け取る。
    /// テストとスクリーンショットのためのもので、GPU (ソフトウェアの実装でもよい) が無ければ誤り。
    pub fn headless(width: u32, height: u32) -> Result<Self, RenderError> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|e| error("no GPU adapter is available", e))?;
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("biwa headless"),
            required_features: wgpu::Features::empty(),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| error("failed to open the GPU device", e))?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: Vec::new(),
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        Ok(Self::with_device(None, device, queue, config, adapter_name))
    }

    /// デバイスを開いた後の準備 (パイプライン・テクスチャ・バッファ)。
    fn with_device(
        surface: Option<wgpu::Surface<'static>>,
        device: wgpu::Device,
        queue: wgpu::Queue,
        config: wgpu::SurfaceConfiguration,
        adapter_name: String,
    ) -> Self {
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
        let effect_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa effect"),
            entries: &[
                // メッシュ・破片の頂点 shader も読む。
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture(1),
                texture(2),
                sampler_entry(3),
            ],
        });
        let advanced_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa advanced blend"),
            entries: &[
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                texture(1),
                texture(2),
                sampler_entry(3),
            ],
        });
        let particle_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("biwa particles"),
            entries: &[
                uniform(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                sampler_entry(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("biwa pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let format = config.format;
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
                            6 => Float32x4, 7 => Float32, 8 => Float32x4, 9 => Float32x3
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
                        format,
                        blend: Some(blend_state(blend)),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines: HashMap<Blend, wgpu::RenderPipeline> = BASIC_BLENDS
            .into_iter()
            .map(|b| (b, make_pipeline(b)))
            .collect();

        // 頂点バッファを使わない、全面または 1 枚の矩形のパイプライン。
        let simple_pipeline = |label: &str,
                               module: &wgpu::ShaderModule,
                               layouts: &[Option<&wgpu::BindGroupLayout>],
                               fragment: &str,
                               blend: Option<wgpu::BlendState>| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: layouts,
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let transition_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("biwa transition shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("transition.wgsl").into()),
        });
        let transition_pipeline = simple_pipeline(
            "biwa transition pipeline",
            &transition_shader,
            &[Some(&globals_layout), Some(&transition_layout)],
            "fs_main",
            Some(blend_state(Blend::Normal)),
        );
        let effect_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("biwa effect shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("effects.wgsl").into()),
        });
        let effect_pipelines: HashMap<EffectShader, wgpu::RenderPipeline> = [
            (EffectShader::Matrix, "fs_matrix"),
            (EffectShader::Blur, "fs_blur"),
            (EffectShader::Mosaic, "fs_mosaic"),
            (EffectShader::Mask, "fs_mask"),
        ]
        .into_iter()
        .map(|(kind, entry)| {
            (
                kind,
                simple_pipeline(
                    "biwa effect pipeline",
                    &effect_shader,
                    &[Some(&effect_layout)],
                    entry,
                    None,
                ),
            )
        })
        .collect();
        let advanced_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("biwa advanced blend shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("blend.wgsl").into()),
        });
        // 結果は合成を済ませた色なので、そのまま書き込む。
        let advanced_pipeline = simple_pipeline(
            "biwa advanced blend pipeline",
            &advanced_shader,
            &[Some(&globals_layout), Some(&advanced_layout)],
            "fs_main",
            None,
        );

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
        let atlas_view = atlas
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let atlas_bind_group = bind_group(
            &device,
            &texture_layout,
            &atlas_view,
            &sampler,
            "biwa atlas",
        );
        let blank = rgba_texture(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let ramp_pixels: Vec<u8> = (0..256u32)
            .flat_map(|i| [i as u8, i as u8, i as u8, 255])
            .collect();
        let ramp = rgba_texture(&device, &queue, 256, 1, &ramp_pixels);
        let ramp_group = bind_group(&device, &texture_layout, &ramp, &sampler, "biwa ramp");
        let instance_capacity = 1024;
        let instances = Self::instance_buffer(&device, instance_capacity);

        Self {
            surface,
            device,
            queue,
            config,
            pipelines,
            transition_pipeline,
            effect_pipelines,
            program_pipelines: HashMap::new(),
            particle_layout,
            grid_buffers: HashMap::new(),
            shard_buffers: HashMap::new(),
            advanced_pipeline,
            globals_layout,
            texture_layout,
            transition_layout,
            effect_layout,
            advanced_layout,
            sampler,
            globals,
            globals_group,
            atlas_bind_group,
            images: HashMap::new(),
            figure_keys: HashMap::new(),
            blank,
            ramp_group,
            layers: HashMap::new(),
            backdrops: HashMap::new(),
            instances,
            instance_capacity,
            atlas,
            adapter: adapter_name,
        }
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
        if let Some(surface) = &self.surface {
            surface.configure(&self.device, &self.config);
        }
    }

    /// 画像を GPU に上げる。以後、描画の指示の `DrawItem::Image` で描ける。
    pub fn upload_image(&mut self, image: ImageHandle, decoded: &DecodedImage) {
        let size = wgpu::Extent3d {
            width: decoded.width.max(1),
            height: decoded.height.max(1),
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("biwa image"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // 画像の sRGB の値のまま読む (合成も sRGB の値の上で行う)。
            format: wgpu::TextureFormat::Rgba8Unorm,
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
        let group = bind_group(
            &self.device,
            &self.texture_layout,
            &view,
            &self.sampler,
            "biwa image",
        );
        self.images.insert(image, GpuImage { texture, view, group });
    }

    /// 画像を差し替える (動画の新しい絵)。大きさが同じなら今のテクスチャに書き込み、違えば作り直す。
    pub fn update_image(&mut self, image: ImageHandle, decoded: &DecodedImage) {
        let Some(gpu) = self.images.get(&image) else {
            self.upload_image(image, decoded);
            return;
        };
        let size = gpu.texture.size();
        if size.width != decoded.width || size.height != decoded.height || decoded.width == 0 || decoded.height == 0 {
            self.upload_image(image, decoded);
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &gpu.texture,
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

    /// 読み込んだ画像のテクスチャを全部捨てる (ゲームをやり直すとき。画像の番号が振り直されるため)。
    pub fn clear_images(&mut self) {
        self.images.clear();
        self.figure_keys.clear();
    }

    /// このフレームの図形をテクスチャに描く (中身が変わったものだけ)。描かなかった図形のテクスチャは捨てる。
    fn upload_figures(&mut self, list: &DrawList) {
        for r in &list.figures {
            if self.figure_keys.get(&r.image) != Some(&r.key) {
                let image = biwa_player_figure::rasterize(r);
                self.update_image(r.image, &image);
                self.figure_keys.insert(r.image, r.key);
            }
        }
        let live: std::collections::HashSet<ImageHandle> = list.figures.iter().map(|r| r.image).collect();
        self.figure_keys.retain(|h, _| live.contains(h));
        self.images.retain(|h, _| !is_figure(*h) || live.contains(h));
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
        let Some(surface) = &self.surface else {
            return Err(RenderError(
                "this renderer has no window; use render_offscreen".into(),
            ));
        };
        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame)
            | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            // macOS の wgpu は、ウィンドウが見えていない (作った直後でまだ画面に出ていない、最小化した ...) 間は
            // 描き先を渡さない (wgpu#8309 の回避)。見えるようになってから描き直してもらう。
            wgpu::CurrentSurfaceTexture::Occluded => return Ok(FrameStatus::Hidden),
            wgpu::CurrentSurfaceTexture::Timeout => return Ok(FrameStatus::Retry),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&self.device, &self.config);
                return Ok(FrameStatus::Retry);
            }
            other => return Err(RenderError(format!("failed to acquire a frame: {other:?}"))),
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let encoder = self.encode(&view, list, glyphs, area);
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Ok(FrameStatus::Presented)
    }

    /// 画面なしで 1 フレーム描き、RGBA (sRGB の値、1 画素 4 バイト、行の順) の画素を返す ([`Renderer::headless`])。
    pub fn render_offscreen(
        &mut self,
        list: &DrawList,
        glyphs: &mut dyn GlyphRasterizer,
        area: Rect,
    ) -> Result<Vec<u8>, RenderError> {
        let (w, h) = (self.config.width, self.config.height);
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("biwa offscreen frame"),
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
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.encode(&view, list, glyphs, area);
        // 行の長さは 256 バイトの倍数でなければならない。
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("biwa offscreen readback"),
            size: u64::from(row * h),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| error("failed to wait for the GPU", e))?;
        rx.recv()
            .map_err(|e| error("the GPU did not answer", e))?
            .map_err(|e| error("failed to read the frame", e))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| error("failed to read the frame", e))?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let start = (y * row) as usize;
            out.extend_from_slice(&data[start..start + (w * 4) as usize]);
        }
        Ok(out)
    }

    /// 1 フレームぶんの描き方を `view` (描く先) に向けて組む。
    fn encode(
        &mut self,
        view: &wgpu::TextureView,
        list: &DrawList,
        glyphs: &mut dyn GlyphRasterizer,
        area: Rect,
    ) -> wgpu::CommandEncoder {
        self.upload_figures(list);
        let (surface_w, surface_h) = (self.config.width, self.config.height);
        let area = clamp_area(area, surface_w, surface_h);
        let full = area == (0, 0, surface_w, surface_h);
        // 中身の背景。外 (レターボックスの帯) は下の clear の黒になる。
        let background = (!full).then(|| Instance {
            center: [area.2 as f32 / 2.0, area.3 as f32 / 2.0],
            size: [area.2 as f32, area.3 as f32],
            uv: [0.0; 4],
            color: rgba(list.clear),
            mode: MODE_FILL,
            xform: IDENTITY,
            persp: NO_PERSPECTIVE,
            radius: [0.0; 4],
            mask: [0.0; 4],
            border: 0.0,
        });
        let (instances, surface_pass, steps) = self.build(list, glyphs, background);
        if instances.len() > self.instance_capacity {
            self.instance_capacity = instances.len().next_power_of_two();
            self.instances = Self::instance_buffer(&self.device, self.instance_capacity);
        }
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));
        }
        let size = [
            surface_w as f32,
            surface_h as f32,
            area.0 as f32,
            area.1 as f32,
        ];
        self.queue
            .write_buffer(&self.globals, 0, bytemuck::cast_slice(&size));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("biwa frame"),
            });
        // テクスチャと shader を用意し、画面より先に、描き終わった順に描く。
        self.prepare_layers(&steps);
        self.prepare_programs(&list.shaders, &steps, &surface_pass);
        self.prepare_geometries(&list.geometries, &steps);
        for step in &steps {
            match step {
                Step::Layer { layer, pass, .. } => {
                    self.run_pass(
                        &mut encoder,
                        Target::Layer(*layer),
                        Some(wgpu::Color::TRANSPARENT),
                        pass,
                        None,
                    );
                }
                Step::Effect {
                    src,
                    aux,
                    dst,
                    kind,
                    params,
                } => self.run_effect(&mut encoder, *src, *aux, *dst, *kind, params),
                Step::Program {
                    src,
                    dst,
                    key,
                    uniforms,
                } => self.run_program(&mut encoder, *src, *dst, *key, uniforms),
                Step::Geometry {
                    src,
                    dst,
                    key,
                    uniforms,
                    shape,
                } => self.run_geometry(&mut encoder, *src, *dst, *key, uniforms, *shape),
            }
        }

        let clear = if full {
            rgba(list.clear)
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };
        let clear = wgpu::Color {
            r: f64::from(clear[0]),
            g: f64::from(clear[1]),
            b: f64::from(clear[2]),
            a: f64::from(clear[3]),
        };
        self.run_pass(
            &mut encoder,
            Target::Surface(view),
            Some(clear),
            &surface_pass,
            Some(area),
        );
        let used: Vec<u32> = steps
            .iter()
            .map(|s| match s {
                Step::Layer { layer, .. } => *layer,
                Step::Effect { dst, .. } | Step::Program { dst, .. } | Step::Geometry { dst, .. } => *dst,
            })
            .collect();
        self.layers.retain(|l, _| used.contains(l));
        encoder
    }

    /// 1 つの描く先への描き方の列を流す。`area` は画面の中身の範囲 (切り取りの基準。テクスチャへ描くときは `None`)。
    ///
    /// 高度な合成 (`Command::Advanced`) の前で描画のパスを区切り、描く先の中身を写してから続ける。
    fn run_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: Target<'_>,
        clear: Option<wgpu::Color>,
        commands: &Pass,
        area: Option<(u32, u32, u32, u32)>,
    ) {
        let (view, globals) = match target {
            Target::Surface(view) => (view, &self.globals_group),
            Target::Layer(layer) => {
                let Some(t) = self.layers.get(&layer) else {
                    return;
                };
                (&t.view, &t.globals_group)
            }
        };
        let mut load = clear.map_or(wgpu::LoadOp::Load, wgpu::LoadOp::Clear);
        let mut clip: Option<Rect> = None;
        let mut start = 0;
        loop {
            let end = commands.commands[start..]
                .iter()
                .position(|c| matches!(c, Command::Advanced { .. }))
                .map_or(commands.commands.len(), |i| start + i);
            let segment = &commands.commands[start..end];
            // パスが借りる引数は、パスの外で作っておく。
            let transitions: Vec<wgpu::BindGroup> = segment
                .iter()
                .filter_map(|c| match c {
                    Command::Transition {
                        old,
                        new,
                        rule,
                        params,
                    } => self.transition_group(*old, *new, *rule, *params),
                    _ => None,
                })
                .collect();
            let particles: Vec<Option<wgpu::BindGroup>> = segment
                .iter()
                .filter_map(|c| match c {
                    Command::Particles { texture, uniforms, .. } => Some(self.particle_group(*texture, uniforms)),
                    _ => None,
                })
                .collect();
            {
                let mut pass = begin_pass(encoder, view, load);
                if let Some(area) = area {
                    let (x, y, w, h) = scissor(clip, area.2, area.3);
                    pass.set_scissor_rect(area.0 + x, area.1 + y, w, h);
                }
                pass.set_vertex_buffer(0, self.instances.slice(..));
                self.run_segment(
                    &mut pass,
                    globals,
                    segment,
                    area,
                    &mut clip,
                    &mut transitions.iter(),
                    &mut particles.iter(),
                );
            }
            load = wgpu::LoadOp::Load;
            let Some(Command::Advanced { layer, params }) = commands.commands.get(end) else {
                break;
            };
            if let Target::Layer(target_layer) = target {
                self.draw_advanced(encoder, target_layer, *layer, params);
            }
            start = end + 1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_segment<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        globals: &'a wgpu::BindGroup,
        commands: &[Command],
        area: Option<(u32, u32, u32, u32)>,
        clip: &mut Option<Rect>,
        transitions: &mut dyn Iterator<Item = &'a wgpu::BindGroup>,
        particles: &mut dyn Iterator<Item = &'a Option<wgpu::BindGroup>>,
    ) {
        pass.set_bind_group(0, globals, &[]);
        for command in commands {
            match command {
                Command::Draw {
                    binding,
                    blend,
                    instances,
                } => {
                    let group = match binding {
                        Binding::Atlas => &self.atlas_bind_group,
                        Binding::Image(image) => &self.images[image].group,
                        Binding::Layer(layer) => match self.layers.get(layer) {
                            Some(t) => &t.sample_group,
                            None => continue,
                        },
                        Binding::Ramp => &self.ramp_group,
                    };
                    pass.set_pipeline(&self.pipelines[blend]);
                    pass.set_bind_group(0, globals, &[]);
                    pass.set_bind_group(1, group, &[]);
                    pass.draw(0..6, instances.clone());
                }
                Command::Clip(c) => {
                    *clip = *c;
                    if let Some(area) = area {
                        let (x, y, w, h) = scissor(*c, area.2, area.3);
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
                Command::Particles { key, blend, count, .. } => {
                    let group = particles.next();
                    if let (Some(Some(group)), Some(Some(pipeline))) =
                        (group, self.program_pipelines.get(&(*key, ProgramUse::Particle(*blend))))
                    {
                        pass.set_pipeline(pipeline);
                        pass.set_bind_group(0, globals, &[]);
                        pass.set_bind_group(1, group, &[]);
                        pass.draw(0..6, 0..*count);
                    }
                }
                Command::Advanced { .. } => unreachable!("segments end before an advanced blend"),
            }
        }
    }

    /// 高度な合成: テクスチャ `target` の今の中身を写し、`layer` を混ぜて書き込む。
    fn draw_advanced(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: u32,
        layer: u32,
        params: &BlendParams,
    ) {
        let (Some(t), Some(src)) = (self.layers.get(&target), self.layers.get(&layer)) else {
            return;
        };
        let Some((backdrop, backdrop_view)) = self.backdrops.get(&t.size) else {
            return;
        };
        encoder.copy_texture_to_texture(
            t.texture.as_image_copy(),
            backdrop.as_image_copy(),
            wgpu::Extent3d {
                width: t.size.0,
                height: t.size.1,
                depth_or_array_layers: 1,
            },
        );
        let buffer = self.uniform(bytemuck::bytes_of(params), "biwa advanced blend params");
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa advanced blend"),
            layout: &self.advanced_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&src.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(backdrop_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut pass = begin_pass(encoder, &t.view, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.advanced_pipeline);
        pass.set_bind_group(0, &t.globals_group, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..6, 0..1);
    }

    /// 効果・マスクの段: `src` (と `aux`) を読んで `dst` に描く。
    fn run_effect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src: u32,
        aux: Option<u32>,
        dst: u32,
        kind: EffectShader,
        params: &EffectParams,
    ) {
        let (Some(s), Some(d)) = (self.layers.get(&src), self.layers.get(&dst)) else {
            return;
        };
        let aux_view = aux
            .and_then(|a| self.layers.get(&a))
            .map_or(&self.blank, |t| &t.view);
        let buffer = self.uniform(bytemuck::bytes_of(params), "biwa effect params");
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa effect"),
            layout: &self.effect_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&s.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(aux_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let mut pass = begin_pass(
            encoder,
            &d.view,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        );
        pass.set_pipeline(&self.effect_pipelines[&kind]);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..6, 0..1);
    }

    /// 式から作った shader を、使い方ごとに、まだ無ければ作る。作れなければ (生成した WGSL の誤り) 名指しで叱り、その段は飛ばす。
    fn prepare_programs(&mut self, sources: &[ShaderSource], steps: &[Step], surface: &Pass) {
        let mut wanted: Vec<(u64, ProgramUse)> = Vec::new();
        let from_pass = |pass: &Pass, wanted: &mut Vec<(u64, ProgramUse)>| {
            for c in &pass.commands {
                if let Command::Particles { key, blend, .. } = c {
                    wanted.push((*key, ProgramUse::Particle(*blend)));
                }
            }
        };
        for step in steps {
            match step {
                Step::Program { key, .. } => wanted.push((*key, ProgramUse::Pixel)),
                Step::Geometry { key, shape: GeometryShape::Mesh { .. }, .. } => wanted.push((*key, ProgramUse::Mesh)),
                Step::Geometry { key, shape: GeometryShape::Shatter { .. }, .. } => {
                    wanted.push((*key, ProgramUse::Shard))
                }
                Step::Layer { pass, .. } => from_pass(pass, &mut wanted),
                Step::Effect { .. } => {}
            }
        }
        from_pass(surface, &mut wanted);
        for (key, usage) in wanted {
            if self.program_pipelines.contains_key(&(key, usage)) {
                continue;
            }
            let Some(source) = sources.iter().find(|s| s.key == key) else { continue };
            let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("biwa expression shader"),
                source: wgpu::ShaderSource::Wgsl(source.wgsl.as_ref().into()),
            });
            let layouts: Vec<Option<&wgpu::BindGroupLayout>> = match usage {
                ProgramUse::Particle(_) => vec![Some(&self.globals_layout), Some(&self.particle_layout)],
                _ => vec![Some(&self.effect_layout)],
            };
            let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("biwa expression shader"),
                bind_group_layouts: &layouts,
                immediate_size: 0,
            });
            let mesh_attrs = wgpu::vertex_attr_array![0 => Float32x2];
            let shard_attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32];
            let buffers: Vec<Option<wgpu::VertexBufferLayout>> = match usage {
                ProgramUse::Mesh => vec![Some(wgpu::VertexBufferLayout {
                    array_stride: 8,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &mesh_attrs,
                })],
                ProgramUse::Shard => vec![Some(wgpu::VertexBufferLayout {
                    array_stride: (biwa_player_core::shards::VERTEX_FLOATS * 4) as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &shard_attrs,
                })],
                _ => Vec::new(),
            };
            let blend = match usage {
                // ピクセルの式は合成を済ませた色をそのまま書く。
                ProgramUse::Pixel => None,
                ProgramUse::Particle(b) => Some(blend_state(basic(b))),
                _ => Some(blend_state(Blend::Normal)),
            };
            let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("biwa expression shader"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: self.config.format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let failed = pollster::block_on(scope.pop());
            if let Some(e) = &failed {
                eprintln!("[biwa] an expression could not be made into a shader: {e}");
            }
            self.program_pipelines.insert((key, usage), failed.is_none().then_some(pipeline));
        }
    }

    /// メッシュの格子と破片の頂点のバッファを用意する。
    fn prepare_geometries(&mut self, geometries: &[biwa_player_core::draw::GeometrySource], steps: &[Step]) {
        let mut used_shards = Vec::new();
        for step in steps {
            let Step::Geometry { shape, .. } = step else { continue };
            match *shape {
                GeometryShape::Mesh { cols, rows } => {
                    if self.grid_buffers.contains_key(&(cols, rows)) {
                        continue;
                    }
                    let mut v: Vec<f32> = Vec::with_capacity((cols * rows * 12) as usize);
                    for r in 0..rows {
                        for c in 0..cols {
                            let (x0, x1) = (c as f32 / cols as f32, (c + 1) as f32 / cols as f32);
                            let (y0, y1) = (r as f32 / rows as f32, (r + 1) as f32 / rows as f32);
                            v.extend([x0, y0, x1, y0, x0, y1, x0, y1, x1, y0, x1, y1]);
                        }
                    }
                    let buffer = self.vertex_buffer(&v, "biwa mesh grid");
                    self.grid_buffers.insert((cols, rows), (buffer, cols * rows * 6));
                }
                GeometryShape::Shatter { geometry } => {
                    used_shards.push(geometry);
                    if self.shard_buffers.contains_key(&geometry) {
                        continue;
                    }
                    let Some(g) = geometries.iter().find(|g| g.key == geometry) else { continue };
                    if g.vertices.is_empty() {
                        continue;
                    }
                    let buffer = self.vertex_buffer(&g.vertices, "biwa shards");
                    let count = (g.vertices.len() / biwa_player_core::shards::VERTEX_FLOATS) as u32;
                    self.shard_buffers.insert(geometry, (buffer, count));
                }
            }
        }
        // 使わなくなった破片の頂点は捨てる (作り直した形の古いものが溜まらないように)。
        self.shard_buffers.retain(|k, _| used_shards.contains(k));
    }

    fn vertex_buffer(&self, data: &[f32], label: &str) -> wgpu::Buffer {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (data.len() * 4) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, bytemuck::cast_slice(data));
        buffer
    }

    /// メッシュ・破片の段: `src` を頂点で動かして `dst` に描く。
    fn run_geometry(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src: u32,
        dst: u32,
        key: u64,
        uniforms: &[f32],
        shape: GeometryShape,
    ) {
        let (Some(s), Some(d)) = (self.layers.get(&src), self.layers.get(&dst)) else { return };
        let (usage, vertices) = match shape {
            GeometryShape::Mesh { cols, rows } => (ProgramUse::Mesh, self.grid_buffers.get(&(cols, rows))),
            GeometryShape::Shatter { geometry } => (ProgramUse::Shard, self.shard_buffers.get(&geometry)),
        };
        let Some(Some(pipeline)) = self.program_pipelines.get(&(key, usage)) else { return };
        let buffer = self.uniform(bytemuck::cast_slice(uniforms), "biwa geometry params");
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa geometry"),
            layout: &self.effect_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&s.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.blank) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut pass = begin_pass(encoder, &d.view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let Some((vb, count)) = vertices else { return };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_vertex_buffer(0, vb.slice(..));
        pass.draw(0..*count, 0..1);
    }

    /// パーティクルの shader の引数。粒の絵 (元を描いたテクスチャ) がまだ無ければ `None`。
    fn particle_group(&self, texture: ParticleTexture, uniforms: &[f32]) -> Option<wgpu::BindGroup> {
        let view = match texture {
            ParticleTexture::Layer(layer) => &self.layers.get(&layer)?.view,
            ParticleTexture::None => &self.blank,
        };
        let buffer = self.uniform(bytemuck::cast_slice(uniforms), "biwa particle params");
        Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa particles"),
            layout: &self.particle_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        }))
    }

    /// ピクセルの式の段: `src` を読んで `dst` に描く。
    fn run_program(&self, encoder: &mut wgpu::CommandEncoder, src: u32, dst: u32, key: u64, uniforms: &[f32]) {
        let (Some(s), Some(d)) = (self.layers.get(&src), self.layers.get(&dst)) else { return };
        let Some(Some(pipeline)) = self.program_pipelines.get(&(key, ProgramUse::Pixel)) else { return };
        let buffer = self.uniform(bytemuck::cast_slice(uniforms), "biwa pixel expression params");
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa pixel expression"),
            layout: &self.effect_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&s.view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.blank) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        let mut pass = begin_pass(encoder, &d.view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..6, 0..1);
    }

    fn uniform(&self, bytes: &[u8], label: &str) -> wgpu::Buffer {
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, bytes);
        buffer
    }

    /// テクスチャを、要る大きさで用意する。効果・マスクの描く先は読む元と同じ大きさ。
    fn prepare_layers(&mut self, steps: &[Step]) {
        let mut sizes: HashMap<u32, (u32, u32)> = HashMap::new();
        // (テクスチャ, 大きさ, 描く範囲の左上, 高度な合成の写しが要るか)。
        struct Want {
            layer: u32,
            size: (u32, u32),
            origin: (f32, f32),
            advanced: bool,
        }
        let mut want: Vec<Want> = Vec::new();
        for step in steps {
            match step {
                Step::Layer { layer, rect, pass } => {
                    let size = (
                        rect.width.ceil().max(1.0) as u32,
                        rect.height.ceil().max(1.0) as u32,
                    );
                    sizes.insert(*layer, size);
                    let advanced = pass
                        .commands
                        .iter()
                        .any(|c| matches!(c, Command::Advanced { .. }));
                    want.push(Want {
                        layer: *layer,
                        size,
                        origin: (rect.x, rect.y),
                        advanced,
                    });
                }
                Step::Effect { src, dst, .. } | Step::Program { src, dst, .. } | Step::Geometry { src, dst, .. } => {
                    let size = sizes.get(src).copied().unwrap_or((1, 1));
                    sizes.insert(*dst, size);
                    want.push(Want {
                        layer: *dst,
                        size,
                        origin: (0.0, 0.0),
                        advanced: false,
                    });
                }
            }
        }
        for Want {
            layer,
            size,
            origin,
            advanced,
        } in want
        {
            if self.layers.get(&layer).is_none_or(|t| t.size != size) {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("biwa layer"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let globals = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("biwa layer globals"),
                    size: 16,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let globals_group =
                    globals_bind_group(&self.device, &self.globals_layout, &globals);
                let sample_group = bind_group(
                    &self.device,
                    &self.texture_layout,
                    &view,
                    &self.sampler,
                    "biwa layer",
                );
                self.layers.insert(
                    layer,
                    LayerTarget {
                        size,
                        texture,
                        view,
                        globals,
                        globals_group,
                        sample_group,
                    },
                );
            }
            // テクスチャの左上が描く範囲の左上になるよう、原点をずらす。
            let target = &self.layers[&layer];
            let globals = [size.0 as f32, size.1 as f32, -origin.0, -origin.1];
            self.queue
                .write_buffer(&target.globals, 0, bytemuck::cast_slice(&globals));
            if advanced && !self.backdrops.contains_key(&size) {
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("biwa backdrop"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                self.backdrops.insert(size, (texture, view));
            }
        }
        // 使わなくなった大きさの写しは捨てる (大きさの変わる物体で溜まらないように)。
        let used: Vec<(u32, u32)> = self.layers.values().map(|t| t.size).collect();
        self.backdrops.retain(|size, _| used.contains(size));
    }

    /// 転換のシェーダの引数。前後のテクスチャが無ければ `None`。
    fn transition_group(
        &self,
        old: u32,
        new: u32,
        rule: Option<ImageHandle>,
        mut params: TransitionParams,
    ) -> Option<wgpu::BindGroup> {
        let (Some(old), Some(new)) = (self.layers.get(&old), self.layers.get(&new)) else {
            return None;
        };
        // ルール画像がまだ読めていなければクロスフェードにする。
        let rule = match rule.and_then(|r| self.images.get(&r)) {
            Some(gpu) => &gpu.view,
            None => {
                if params.kind == 2 {
                    params.kind = 0;
                }
                &self.blank
            }
        };
        let buffer = self.uniform(bytemuck::bytes_of(&params), "biwa transition params");
        Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("biwa transition"),
            layout: &self.transition_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&old.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&new.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(rule),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }))
    }

    /// 描画の指示をインスタンスの列と、画面への描き方の列と、テクスチャへの段の列にする。
    /// `BeginLayer` 〜 `EndLayer` の間は、そのテクスチャへのパスに入る (入れ子は内側から先に終わる)。
    fn build(
        &mut self,
        list: &DrawList,
        glyphs: &mut dyn GlyphRasterizer,
        background: Option<Instance>,
    ) -> (Vec<Instance>, Pass, Vec<Step>) {
        let mut out = Vec::with_capacity(list.items.len() + 1);
        let mut surface = Pass::default();
        let mut stack: Vec<(u32, Rect, Pass)> = Vec::new();
        let mut steps: Vec<Step> = Vec::new();
        let push = |out: &mut Vec<Instance>,
                    pass: &mut Pass,
                    binding: Binding,
                    blend: Blend,
                    instance: Instance| {
            let index = out.len() as u32;
            out.push(instance);
            match pass.commands.last_mut() {
                Some(Command::Draw {
                    binding: b,
                    blend: m,
                    instances,
                }) if *b == binding && *m == blend => instances.end = index + 1,
                _ => pass.commands.push(Command::Draw {
                    binding,
                    blend,
                    instances: index..index + 1,
                }),
            }
        };
        if let Some(bg) = background {
            push(&mut out, &mut surface, Binding::Atlas, Blend::Normal, bg);
        }
        let quad =
            |center: [f32; 2], size: [f32; 2], mode: u32, color: [f32; 4], xform: [f32; 4], persp: [f32; 3]| {
                Instance {
                    center,
                    size,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color,
                    mode,
                    xform,
                    persp,
                    radius: [0.0; 4],
                    mask: [0.0; 4],
                    border: 0.0,
                }
            };

        for item in &list.items {
            let pass = match stack.last_mut() {
                Some((_, _, pass)) => pass,
                None => &mut surface,
            };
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
                        color: rgba(color),
                        mode: MODE_FILL,
                        xform: IDENTITY,
                        persp: NO_PERSPECTIVE,
                        radius: [0.0; 4],
                        mask: [0.0; 4],
                        border: 0.0,
                    },
                ),
                DrawItem::RoundedRect {
                    rect,
                    color,
                    radius,
                    border,
                } => push(
                    &mut out,
                    pass,
                    Binding::Atlas,
                    Blend::Normal,
                    Instance {
                        center: [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0],
                        size: [rect.width, rect.height],
                        uv: [0.0; 4],
                        color: rgba(color),
                        mode: MODE_FILL,
                        xform: IDENTITY,
                        persp: NO_PERSPECTIVE,
                        radius,
                        border,
                        mask: [
                            rect.x + rect.width / 2.0,
                            rect.y + rect.height / 2.0,
                            rect.width / 2.0,
                            rect.height / 2.0,
                        ],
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
                            color: rgba(color),
                            mode: MODE_GLYPH,
                            xform: IDENTITY,
                            persp: NO_PERSPECTIVE,
                            radius: [0.0; 4],
                            mask: [0.0; 4],
                            border: 0.0,
                        },
                    );
                }
                DrawItem::Image {
                    image,
                    center_x,
                    center_y,
                    width,
                    height,
                    transform,
                    perspective,
                    alpha,
                    mask,
                    blend,
                } => {
                    // まだ上がっていない画像は描かない (読み込みが終われば次のフレームで出る)。
                    if !self.images.contains_key(&image) {
                        continue;
                    }
                    push(
                        &mut out,
                        pass,
                        Binding::Image(image),
                        basic(blend),
                        Instance {
                            center: [center_x, center_y],
                            size: [width, height],
                            uv: [0.0, 0.0, 1.0, 1.0],
                            color: [1.0, 1.0, 1.0, alpha],
                            mode: MODE_IMAGE,
                            xform: transform,
                            persp: perspective,
                            radius: mask.map_or([0.0; 4], |m| m.radius),
                            mask: mask.map_or([0.0; 4], |m| {
                                let r = m.rect;
                                [
                                    r.x + r.width / 2.0,
                                    r.y + r.height / 2.0,
                                    r.width / 2.0,
                                    r.height / 2.0,
                                ]
                            }),
                            border: 0.0,
                        },
                    );
                }
                DrawItem::Solid {
                    center_x,
                    center_y,
                    width,
                    height,
                    transform,
                    perspective,
                    color,
                    blend,
                } => push(
                    &mut out,
                    pass,
                    Binding::Atlas,
                    basic(blend),
                    Instance {
                        center: [center_x, center_y],
                        size: [width, height],
                        uv: [0.0; 4],
                        color: rgba(color),
                        mode: MODE_FILL,
                        xform: transform,
                        persp: perspective,
                        radius: [0.0; 4],
                        mask: [0.0; 4],
                        border: 0.0,
                    },
                ),
                DrawItem::Ramp {
                    center_x,
                    center_y,
                    width,
                    height,
                    transform,
                    perspective,
                } => push(
                    &mut out,
                    pass,
                    Binding::Ramp,
                    Blend::Normal,
                    quad(
                        [center_x, center_y],
                        [width, height],
                        MODE_IMAGE,
                        [1.0; 4],
                        transform,
                        perspective,
                    ),
                ),
                DrawItem::Layer {
                    layer,
                    center_x,
                    center_y,
                    width,
                    height,
                    transform,
                    perspective,
                    alpha,
                    blend,
                } => {
                    if blend.is_advanced() {
                        pass.commands.push(Command::Advanced {
                            layer,
                            params: BlendParams {
                                center: [center_x, center_y],
                                size: [width, height],
                                xform: transform,
                                persp: [perspective[0], perspective[1], perspective[2], 0.0],
                                mode: blend.raw(),
                                alpha,
                                _pad: [0.0; 2],
                            },
                        });
                    } else {
                        push(
                            &mut out,
                            pass,
                            Binding::Layer(layer),
                            blend,
                            quad(
                                [center_x, center_y],
                                [width, height],
                                MODE_LAYER,
                                [1.0, 1.0, 1.0, alpha],
                                transform,
                                perspective,
                            ),
                        );
                    }
                }
                DrawItem::Clip(clip) => pass.commands.push(Command::Clip(clip)),
                DrawItem::BeginLayer { layer, rect } => stack.push((layer, rect, Pass::default())),
                DrawItem::EndLayer => {
                    if let Some((layer, rect, pass)) = stack.pop() {
                        steps.push(Step::Layer { layer, rect, pass });
                    }
                }
                DrawItem::Particles { texture, key, uniforms, count, origin_x, origin_y, blend } => {
                    let at = uniforms as usize;
                    let mut values: Vec<f32> =
                        list.uniforms.get(at..at + PARTICLE_UNIFORMS).map_or_else(Vec::new, <[f32]>::to_vec);
                    values.resize(PARTICLE_UNIFORMS, 0.0);
                    // m1 の平行移動 (変換の tx, ty)。
                    values[4] = origin_x;
                    values[5] = origin_y;
                    pass.commands.push(Command::Particles { texture, key, blend, uniforms: values, count });
                }
                DrawItem::Filter { src, dst, op: FilterOp::Mesh { key, uniforms, cols, rows } } => {
                    let at = uniforms as usize;
                    let mut values: Vec<f32> =
                        list.uniforms.get(at..at + GEOMETRY_UNIFORMS).map_or_else(Vec::new, <[f32]>::to_vec);
                    values.resize(GEOMETRY_UNIFORMS, 0.0);
                    steps.push(Step::Geometry { src, dst, key, uniforms: values, shape: GeometryShape::Mesh { cols, rows } });
                }
                DrawItem::Filter { src, dst, op: FilterOp::Shatter { key, uniforms, geometry } } => {
                    let at = uniforms as usize;
                    let mut values: Vec<f32> =
                        list.uniforms.get(at..at + GEOMETRY_UNIFORMS).map_or_else(Vec::new, <[f32]>::to_vec);
                    values.resize(GEOMETRY_UNIFORMS, 0.0);
                    steps.push(Step::Geometry { src, dst, key, uniforms: values, shape: GeometryShape::Shatter { geometry } });
                }
                DrawItem::Filter {
                    src,
                    dst,
                    op: FilterOp::Shader { key, uniforms },
                } => {
                    let at = uniforms as usize;
                    let mut values: Vec<f32> = list.uniforms.get(at..at + PROGRAM_UNIFORMS).map_or_else(Vec::new, <[f32]>::to_vec);
                    values.resize(PROGRAM_UNIFORMS, 0.0);
                    steps.push(Step::Program { src, dst, key, uniforms: values });
                }
                DrawItem::Filter { src, dst, op } => {
                    let (kind, params) = filter_params(op);
                    steps.push(Step::Effect {
                        src,
                        aux: None,
                        dst,
                        kind,
                        params,
                    });
                }
                DrawItem::Mask {
                    src,
                    mask,
                    dst,
                    mode,
                    invert,
                    progress,
                    vague,
                } => {
                    let mut m = [[0.0; 4]; 5];
                    let mode = match mode {
                        MaskMode::Alpha => 0.0,
                        MaskMode::Luminance => 1.0,
                        MaskMode::Rule => 2.0,
                        MaskMode::ColorKey { color, ranges } => {
                            m[0] = color;
                            m[1] = ranges;
                            3.0
                        }
                    };
                    let params = EffectParams { m, a: [mode, if invert { 1.0 } else { 0.0 }, progress, vague] };
                    steps.push(Step::Effect {
                        src,
                        aux: Some(mask),
                        dst,
                        kind: EffectShader::Mask,
                        params,
                    });
                }
                DrawItem::Transition {
                    old,
                    new,
                    rect,
                    kind,
                    progress,
                    param,
                    rule,
                    alpha,
                } => {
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
        (out, surface, steps)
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

/// 画像・単色の面の合成方法。高度な合成はテクスチャを通して描かれる (`DrawItem::Layer`) ので、ここに来たら normal にする。
fn basic(blend: Blend) -> Blend {
    if blend.is_advanced() {
        Blend::Normal
    } else {
        blend
    }
}

/// 効果 1 つを、`effects.wgsl` の入口と引数にする。
fn filter_params(op: FilterOp) -> (EffectShader, EffectParams) {
    match op {
        FilterOp::ColorMatrix(m) => {
            // 行の順 (R' = m0 R + m1 G + ...) を、入力の成分ごとの列にする。
            let col = |c: usize| [m[c], m[5 + c], m[10 + c], m[15 + c]];
            (
                EffectShader::Matrix,
                EffectParams {
                    m: [col(0), col(1), col(2), col(3), col(4)],
                    a: [0.0; 4],
                },
            )
        }
        FilterOp::Blur { dx, dy, sigma } => (
            EffectShader::Blur,
            EffectParams {
                m: [[0.0; 4]; 5],
                a: [dx, dy, sigma, 0.0],
            },
        ),
        FilterOp::Shader { .. } | FilterOp::Mesh { .. } | FilterOp::Shatter { .. } => {
            unreachable!("expression shaders are built as their own steps")
        }
        FilterOp::Mosaic {
            block_w,
            block_h,
            origin_x,
            origin_y,
        } => (
            EffectShader::Mosaic,
            EffectParams {
                m: [[0.0; 4]; 5],
                a: [block_w, block_h, origin_x, origin_y],
            },
        ),
    }
}

fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &'a wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("biwa pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

fn globals_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    globals: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("biwa globals"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: globals.as_entire_binding(),
        }],
    })
}

/// 小さな RGBA のテクスチャ (1x1 の白・ワイプのグラデーション)。
fn rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("biwa small texture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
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
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

/// 中身の範囲を、描画先に収まる整数の矩形 (x, y, 幅, 高さ) にする。空なら描画先全体。
fn clamp_area(area: Rect, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = scissor(Some(area), width, height);
    if w == 0 || h == 0 {
        (0, 0, width, height)
    } else {
        (x, y, w, h)
    }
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

/// sRGB の 8 bit の色を 0〜1 にする (線形には直さない。合成は sRGB の値の上で行う)。
fn rgba(c: Color) -> [f32; 4] {
    [
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        f32::from(c.a) / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scissor_is_clamped_to_the_target() {
        assert_eq!(scissor(None, 800, 600), (0, 0, 800, 600));
        assert_eq!(
            scissor(Some(Rect::new(10.2, 20.0, 100.0, 50.5)), 800, 600),
            (10, 20, 101, 51)
        );
        assert_eq!(
            scissor(Some(Rect::new(-50.0, -50.0, 2000.0, 2000.0)), 800, 600),
            (0, 0, 800, 600)
        );
        assert_eq!(
            scissor(Some(Rect::new(900.0, 0.0, 10.0, 10.0)), 800, 600),
            (800, 0, 0, 10)
        );
    }

    /// シェーダが読めて、検査を通る (wgpu はパイプラインを作るときまで検査しない)。
    #[test]
    fn shaders_are_valid() {
        for (name, source) in [
            ("shader.wgsl", include_str!("shader.wgsl")),
            ("transition.wgsl", include_str!("transition.wgsl")),
            ("effects.wgsl", include_str!("effects.wgsl")),
            ("blend.wgsl", include_str!("blend.wgsl")),
        ] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    /// ピクセルの式から生成した WGSL も検査を通る。
    #[test]
    fn generated_pixel_shaders_are_valid() {
        use biwa_player_core::expr::Op;
        let mut ops = Vec::new();
        for ch in 0..4 {
            ops.extend([Op::U, Op::Time, Op::Const(300.0), Op::Div, Op::Sin, Op::Add, Op::V, Op::Const(3.0), Op::Div]);
            ops.extend([Op::Sample(ch), Op::U, Op::V, Op::Const(1.0), Op::Hash, Op::Mul]);
            ops.extend([Op::U, Op::V, Op::Param(1), Op::Noise, Op::Mul, Op::EaseInOut, Op::WaveTriangle]);
        }
        ops.push(Op::Pack(4));
        let program = biwa_player_core::shader::PixelProgram::build(ops).unwrap();
        let module = naga::front::wgsl::parse_str(&program.wgsl).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&program.wgsl)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}\n{}", program.wgsl));
    }

    #[test]
    fn color_matrices_become_input_columns() {
        let mut m = [0.0; 20];
        // R' = 0.5 G + 0.25 (行 0 の G 列と足す値)。
        m[1] = 0.5;
        m[4] = 0.25;
        let (kind, params) = filter_params(FilterOp::ColorMatrix(m));
        assert_eq!(kind, EffectShader::Matrix);
        assert_eq!(params.m[1], [0.5, 0.0, 0.0, 0.0]);
        assert_eq!(params.m[4], [0.25, 0.0, 0.0, 0.0]);
    }
}

import {
  Assets,
  Buffer,
  BufferUsage,
  Container,
  Geometry,
  GlProgram,
  Matrix,
  Mesh,
  RenderTexture,
  Shader,
  Sprite,
  Text,
  Texture,
  UniformGroup,
  VideoSource,
  type BLEND_MODES,
  type Renderer,
} from "pixi.js";
import { resolveAssetUrl } from "../api/assets";
import { fontRegistry, parseFontStack, type FontStack } from "../ui/fonts";
import { Animations, Composite } from "./Animations";
import { Expr, type Instr } from "./expr";
import type { CanvasSurface, CanvasSurfaces, TransitionView } from "./CanvasSurfaces";
import { ADVANCED_BLENDS } from "./AdvancedBlends";
import { BlurPass, ColorMatrixPass, MaskPass, MosaicPass } from "./EffectFilters";
import { TransitionFilter } from "./TransitionFilter";
import { GEOMETRY_FRAGMENT, MAX_SLOTS, PARTICLE_FRAGMENT, PixelProgram, ProgramPass } from "./shadergen";
import { ProjectiveQuad } from "./ProjectiveQuad";
import { Playback } from "./Videos";
import {
  DEFAULT_STYLE,
  FILL_COLOR,
  STROKE_COLOR,
  lengthPx,
  pathCmdFromRaw,
  pxPath,
  rasterKey,
  rasterize,
  segBounds,
  strokePad,
  styleFromRaw,
  transformSegs,
  type FigureRaster,
  type FigureSpec,
  type Length,
} from "./figure";
import { VERTEX_FLOATS, addShardPoint, shardPatternFromRaw, triangulate, type ShardPattern } from "./shards";
import {
  BLUR_EXTENT,
  EffectKind,
  colorMatrix,
  compose,
  initialParams,
  isEffectKind,
  isIdentity,
  paramCount,
} from "./effects";
import {
  Fit,
  Frame,
  GROUP_UNITS,
  MaskKind,
  PARAM_COUNT,
  Param,
  UNIT_H,
  UNIT_W,
  UNIT_X,
  UNIT_Y,
  DEFAULT_PERSPECTIVE,
  PROJECTIVE_IDENTITY,
  boxBounds,
  fromAffine,
  isMaskKind,
  projInverse,
  linearize,
  magnitudeOver,
  projMultiply,
  toAffine,
  union,
  type Bounds,
  type Projective,
  type BoxPx,
  type GeoObject,
  type GeoValues,
  type Kind,
} from "./geometry";

export { Param } from "./geometry";

/** GPU の合成で描ける合成方法の番号 (`sys_canvas_object_set_blend`)。4 以上は `AdvancedBlends`。 */
const BASIC_BLENDS: readonly BLEND_MODES[] = ["normal", "add", "multiply", "screen"];

function blendName(blend: number): BLEND_MODES {
  return (BASIC_BLENDS[blend] ?? ADVANCED_BLENDS[blend] ?? "normal") as BLEND_MODES;
}

/** 転換のかかり方の番号 (`sys_canvas_transition_add`)。 */
const TRANSITION_KINDS = 3;

/** テクスチャの 1 辺の上限 [px] (ネイティブの `MAX_TEXTURE` と同じ)。 */
const MAX_TEXTURE = 4096;

/** グループの転換の前の中身 (写し取ったテクスチャ)。`region` は物体の中の座標 [px]、`scale` はその解像度。 */
interface Captured {
  texture: RenderTexture;
  region: Bounds;
  scale: number;
}

/**
 * canvas に置かれたもの 1 つ (画像・単色の面・グループ・マスク・パーティクルの発生源)。
 *
 * biwa 側のパラメータを正とし、PixiJS へは毎フレーム射影する。座標系も単位も両者で違うためである。
 *
 * - `node` は親の中での変換 (位置・回転・拡大率) を持つ。
 * - `content` は中身: 画像・単色の面・マスクでは Sprite、グループでは子の `node` を入れる Container。
 * - テクスチャに描くとき (`CanvasObjects.offscreen`) は、`content` を `node` から外して RenderTexture に描き、
 *   効果・マスクを掛けたものを `display` (Sprite) にして `node` に置く。
 */
class CanvasObject implements GeoObject {
  readonly id: number;
  readonly kind: Kind;
  readonly canvasId: number;
  readonly surface: CanvasSurface;
  readonly parentId: number | null;
  readonly zIndex: number;
  readonly order: number;
  readonly units: number;
  readonly fit: number;
  readonly sized: boolean;
  readonly hasImage: boolean;
  readonly node = new Container();
  readonly content: Container;
  /** 画像・単色の面・マスクの Sprite (グループでは null)。 */
  readonly sprite: Sprite | null;
  /** 消えたら false (読み込みの完了が後から来ても触らない)。 */
  alive = true;
  /** テクスチャの元のサイズ [px]。画像は読み込みが終わるまで null。 */
  natural: { w: number; h: number } | null = null;
  resolved = false;
  /** 削除予定時刻。null なら予定なし。 */
  deleteAt: number | null = null;
  blend = 0;
  clip = false;
  effects: number[] = [];
  mask: number | null = null;
  maskKind = 0;
  invert = false;
  /** テクスチャに描いているときの Sprite。 */
  display: Sprite | null = null;
  /** テクスチャを射影で貼るときの四角形 (親の中への変換が射影のとき)。 */
  quad: ProjectiveQuad | null = null;
  /** テクスチャに描く段ごとの RenderTexture (使い回す)。 */
  readonly targets: RenderTexture[] = [];
  /** パーティクルの発生源の出し方 (`kind` が "particles" のときだけ)。 */
  particles: ParticleSpec | null = null;
  /** 文字の中身 (`kind` が "text" のときだけ)。 */
  text: TextState | null = null;
  /** 動画の中身 (動画の画像のときだけ)。 */
  video: VideoState | null = null;
  /** 描かない物体 (参照。ABI 18)。`node` は場面の木に入れない。 */
  reference = false;
  /** 図形の中身 (`kind` が "figure" のときだけ)。 */
  figure: FigureSpec | null = null;
  /** 図形を描いたテクスチャ (中身の鍵が変わったら描き直す)。 */
  figureView: { canvas: HTMLCanvasElement; texture: Texture | null; key: string } | null = null;
  /** 物体を元にしたマスクの元と値の取り方 (`kind` が "nodemask" のときだけ)。 */
  nodeMask: { source: number; mode: number; key: { color: number[]; ranges: number[] } | null } | null = null;
  /** パーティクルの粒の元を描くテクスチャ (使い回す。元の物体の `targets` とは別)。 */
  readonly sourceTargets: RenderTexture[] = [];

  constructor(init: {
    id: number;
    kind: Kind;
    canvasId: number;
    surface: CanvasSurface;
    parentId: number | null;
    zIndex: number;
    order: number;
    units: number;
    fit: number;
    sized: boolean;
    hasImage: boolean;
    content: Container;
    sprite: Sprite | null;
  }) {
    this.id = init.id;
    this.kind = init.kind;
    this.canvasId = init.canvasId;
    this.surface = init.surface;
    this.parentId = init.parentId;
    this.zIndex = init.zIndex;
    this.order = init.order;
    this.units = init.units;
    this.fit = init.fit;
    this.sized = init.sized;
    this.hasImage = init.hasImage;
    this.content = init.content;
    this.sprite = init.sprite;
    this.node.addChild(this.content);
  }

  /** パラメータの表 (`Animations`) での持ち主の鍵。 */
  get key(): string {
    return key(this.id);
  }
}

/** 効果 1 つ。パラメータは `Animations` の同じ表 (`key(id)`) に入る。 */
interface Effect {
  object: number;
  kind: number;
  /** 式 (`EffectKind.Shader` はピクセルの式、`Mesh` / `Shatter` は頂点の式)。 */
  program?: PixelProgram;
  /** 足した時刻 [ms] (式の `time` の起点)。 */
  created: number;
  /** メッシュ・破片の効果の形。 */
  shape?: EffectShape;
}

/** メッシュ・破片の効果の形と、外へ広げる幅 (canvas の単位)。 */
type EffectShape =
  | { kind: "mesh"; cols: number; rows: number; margin: [number, number] }
  | { kind: "shatter"; pattern: ShardPattern; geometry: Geometry | null; margin: [number, number] };

/** パーティクルの出し方 (`sys_canvas_particles_create`。ネイティブの `ParticleSpec`)。 */
interface ParticleSpec {
  program: PixelProgram;
  /** 粒が生まれる間隔と寿命 [ms]。 */
  interval: number;
  lifetime: number;
  /** 生む時間 [ms] (負ならずっと)。 */
  emitFor: number;
  /** 粒の高さ (canvas の単位)。 */
  height: number;
  /** 置いた時刻 [ms]。 */
  created: number;
  /** 粒の元の物体 (ABI 18)。消えたら描かない。 */
  source: number;
  /** 粒を描く Mesh (`content`) と、その shader (粒の絵を毎フレーム結ぶ)。 */
  mesh: Mesh<Geometry, Shader>;
  shader: Shader;
  uniforms: UniformGroup;
  /** 今の Geometry の粒の数。 */
  count: number;
}

/** 文字の物体の書式 (`sys_canvas_text_create`)。 */
export interface TextInit {
  /** 文字の大きさ (canvas の高さの単位)。 */
  size: number;
  weight: number;
  /** 0xRRGGBB。 */
  rgb: number;
  /** `sys_message_push_text` と同じ形式の候補の列 (空なら既定)。 */
  font: string;
  /** 折り返す幅 (canvas の幅の単位)。負なら折り返さない。 */
  maxWidth: number;
  /** 0 左・1 中央・2 右。 */
  align: number;
}

/** 文字の物体の状態。 */
interface TextState {
  init: TextInit;
  stack: FontStack | null;
  text: string;
  node: Text;
  /** 書式を当てたときの canvas の単位 (変われば当て直す)。 */
  unit: [number, number];
  /** 文字列やフォントの読み込みが変わり、測り直しが要る。 */
  dirty: boolean;
  /** 今の解像度 (拡大されてもにじまないように、画面の上の拡大率に合わせる)。 */
  resolution: number;
}

const TEXT_ALIGNS = ["left", "center", "right"] as const;

/** 動画の物体の状態。絵は `<video>` (音は消してある。音は std が同じファイルを音として鳴らす)。 */
interface VideoState {
  element: HTMLVideoElement;
  source: VideoSource;
  playback: Playback;
  /** 前のフレームで見せた時刻 [s] (エンジン時計が止まっている間は `<video>` も止める)。 */
  lastTime: number | null;
}

/** `<video>` の位置がエンジンの時刻からこれ以上ずれたら合わせ直す [s]。 */
const VIDEO_DRIFT = 0.2;

/** パーティクルの式のパラメータ 0..15 は、物体のパラメータ 32..47 (ネイティブの `PARTICLE_PARAMS`)。 */
const PARTICLE_PARAMS = 32;
/** 粒の数の上限。 */
const MAX_PARTICLES = 4096;

/** メッシュの格子の細かさ。0 なら 16 px ごと (1〜128)。 */
function gridCells(given: number, len: number): number {
  return given > 0 ? Math.min(given, 128) : clamp(Math.ceil(len / 16), 1, 128);
}

/** `cols` × `rows` の格子 (aGrid は 0〜1、左上が 0)。 */
function gridGeometry(cols: number, rows: number): Geometry {
  const grid = new Float32Array((cols + 1) * (rows + 1) * 2);
  for (let r = 0; r <= rows; r++) {
    for (let c = 0; c <= cols; c++) {
      const i = (r * (cols + 1) + c) * 2;
      grid[i] = c / cols;
      grid[i + 1] = r / rows;
    }
  }
  const indices = new Uint32Array(cols * rows * 6);
  let k = 0;
  for (let r = 0; r < rows; r++) {
    for (let c = 0; c < cols; c++) {
      const a = r * (cols + 1) + c;
      const b = a + 1;
      const d = a + cols + 1;
      const e = d + 1;
      indices.set([a, b, d, d, b, e], k);
      k += 6;
    }
  }
  return new Geometry({ attributes: { aGrid: { buffer: grid, format: "float32x2" } }, indexBuffer: indices });
}

/** 破片の三角形 (`shards.ts` の頂点の列)。三角形が無ければ null。 */
function shardGeometry(vertices: Float32Array): Geometry | null {
  if (vertices.length === 0) return null;
  const buffer = new Buffer({ data: vertices, usage: BufferUsage.VERTEX });
  const stride = VERTEX_FLOATS * 4;
  return new Geometry({
    attributes: {
      aRest: { buffer, format: "float32x2", stride, offset: 0 },
      aCenter: { buffer, format: "float32x2", stride, offset: 8 },
      aIndex: { buffer, format: "float32", stride, offset: 16 },
    },
  });
}

/** パーティクルの四角形 (6 頂点) を `count` 個の粒に使う Geometry。 */
function particleGeometry(count: number): Geometry {
  const slots = new Float32Array(count);
  for (let i = 0; i < count; i++) slots[i] = i;
  return new Geometry({
    attributes: {
      aCorner: { buffer: new Float32Array([0, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 1]), format: "float32x2" },
      aSlot: { buffer: slots, format: "float32", instance: true },
    },
    instanceCount: count,
  });
}

function slotArray(slots: readonly number[]): Float32Array {
  const values = new Float32Array(MAX_SLOTS);
  values.set(slots.slice(0, MAX_SLOTS));
  return values;
}

/** パラメータの表の鍵 (物体と効果は同じ id の空間)。 */
function key(id: number): string {
  return `obj:${id}`;
}

interface TransitionSpec {
  kind: number;
  rule: Texture | null;
  param: number;
  duration: number;
}

interface Running {
  spec: TransitionSpec;
  startAt: number;
  sync: boolean;
}

/** 出力先の Canvas ごとの転換の状態。 */
interface Screen {
  /** 写し取った前の画面。 */
  frozen: Texture | null;
  pending: TransitionSpec | null;
  running: Running | null;
}

/** グループごとの転換の状態。 */
interface GroupScreen {
  frozen: Captured | null;
  pending: TransitionSpec | null;
  running: Running | null;
}

/** ワイプのマスクの横のグラデーション (左が黒、右が白)。最初に使うときに作る。 */
let rampTexture: Texture | null = null;

function ramp(): Texture {
  if (rampTexture !== null) return rampTexture;
  const canvas = document.createElement("canvas");
  canvas.width = 256;
  canvas.height = 1;
  const ctx = canvas.getContext("2d");
  if (ctx !== null) {
    const image = ctx.createImageData(256, 1);
    for (let i = 0; i < 256; i++) image.data.set([i, i, i, 255], i * 4);
    ctx.putImageData(image, 0, 0);
  }
  rampTexture = Texture.from(canvas);
  return rampTexture;
}

/**
 * canvas オブジェクト・効果・マスク・パーティクル・アニメーション・転換の管理 (ABI 15)。
 *
 * PixiJS の Ticker に登録するコールバックは **`update` の 1 つだけ**である。
 * オブジェクトごとに Ticker を生やさないのは、リークを避けるためでもあるし、
 * ポーズ・オート・スキップを 1 箇所の時間操作で効かせるためでもある。
 *
 * 規則はネイティブの `crates/core/src/canvas.rs` と同じ。設計は `docs/media-object-model.md`。
 */
export class CanvasObjects {
  private readonly surfaces: CanvasSurfaces;
  private readonly objects = new Map<number, CanvasObject>();
  private readonly effects = new Map<number, Effect>();
  /** 組んでいる途中のアニメーションの式。 */
  private readonly expressions = new Map<number, Instr[]>();
  private readonly screens = new Map<number, Screen>();
  private readonly groupScreens = new Map<number, GroupScreen>();
  private nextOrder = 0;

  /**
   * エンジン時計 [ms]。
   *
   * `performance.now()` ではなく Ticker の差分を積む。
   * ポーズは進めない、早送りは `timeScale` を上げる、
   * 演出のスキップは区間の `startAt` をずらす、という形で
   * 時間まわりの操作がここに集まる。
   */
  private now = 0;
  timeScale = 1;

  private readonly params = new Animations();
  private waiters: Array<() => void> = [];
  /** sync 印の演出の待ちに加わる、canvas の外のもの (音)。 */
  private readonly syncPeers: Array<{ hasSync(): boolean }> = [];
  /** エンジン時計の上の時間切れ (`sleep`) を待っているもの。 */
  private timers: Array<{ at: number; resolve: () => void }> = [];

  /** 効果を掛けるときに使い回すフィルタ。 */
  private readonly passes = {
    matrix: null as ColorMatrixPass | null,
    blur: null as BlurPass | null,
    mosaic: null as MosaicPass | null,
    mask: null as MaskPass | null,
    transition: null as TransitionFilter | null,
  };
  /** ピクセルの式の Filter (生成した GLSL ごと)。 */
  private readonly programPasses = new Map<string, ProgramPass>();
  /** フィルタを掛けるための Sprite (使い回す)。 */
  private readonly passSprite = new Sprite();
  /** 写し取った前の中身を描く Sprite (使い回す)。 */
  private readonly capturedSprite = new Sprite();
  /** テクスチャに描くときの入れ物 (`draw`)。 */
  private readonly holder = new Container();
  /** メッシュ・破片の効果の shader (生成した GLSL ごと) と、その uniform。 */
  private readonly geometryShaders = new Map<string, { shader: Shader; uniforms: UniformGroup }>();
  /** メッシュの格子 (`cols`x`rows` ごと)。 */
  private readonly grids = new Map<string, Geometry>();
  /** メッシュ・破片の効果を描くための Mesh (使い回す)。 */
  private geometryMesh: Mesh<Geometry, Shader> | null = null;

  /** 射影している途中の物体 (マスクや粒の元に自分を含むものを描いて回り続けないように)。 */
  private readonly visiting = new Set<number>();

  private readonly values: GeoValues = {
    value: (id, p) => this.params.get(key(id), p) ?? 0,
    base: (id, p) => this.params.base(key(id), p) ?? 0,
  };

  constructor(surfaces: CanvasSurfaces) {
    this.surfaces = surfaces;
    // 同梱したフォントが読めたら、文字を測り直す (読めるまでは代わりのフォントで描いている)。
    fontRegistry.onChange(() => {
      for (const o of this.objects.values()) if (o.text !== null) o.text.dirty = true;
    });
  }

  // --- syscall の実体 ---------------------------------------------------

  /**
   * 画像を置く。テクスチャの読み込みは非同期だが、**オブジェクトは同期に作る**
   * (`create` は積んで返る syscall なので、読み込みが終わる前にアニメーションが届くのが普通である)。
   */
  createImage(
    id: number,
    canvasId: number,
    parent: number,
    path: string,
    zIndex: number,
    values: readonly number[],
    units: number,
    fit: number,
  ): void {
    if (fit !== Fit.Exact && fit !== Fit.Contain) {
      console.error(`[biwa] unknown canvas fit: ${fit}`);
      return;
    }
    const sprite = new Sprite(Texture.EMPTY);
    sprite.anchor.set(0.5);
    // 読み込みが終わるまで出さない。Texture.EMPTY はサイズ 0 なので、この間に大きさを書くと scale が壊れる。
    sprite.visible = false;
    const object = this.insert({ id, kind: "image", canvasId, parent, zIndex, values, units, fit, sprite, hasImage: true });
    if (object === null) return;
    this.load(object, path);
  }

  /** 単色の面を置く。`rgb` は 0xRRGGBB。 */
  createColor(
    id: number,
    canvasId: number,
    parent: number,
    zIndex: number,
    values: readonly number[],
    rgb: number,
    units: number,
  ): void {
    const sprite = new Sprite(Texture.WHITE);
    sprite.anchor.set(0.5);
    sprite.tint = rgb & 0xffffff;
    const object = this.insert({
      id, kind: "color", canvasId, parent, zIndex, values, units, fit: Fit.Exact, sprite, hasImage: false,
    });
    if (object !== null) object.natural = { w: Texture.WHITE.width, h: Texture.WHITE.height };
  }

  /** グループ (オブジェクトの入れ物) を置く。`values` の w / h が負なら箱は子から決まる (Auto)。 */
  createGroup(id: number, canvasId: number, parent: number, zIndex: number, values: readonly number[], units: number): void {
    const sized = values[2] >= 0 && values[3] >= 0;
    const v = sized ? values : [values[0], values[1], -1, -1, values[4], values[5]];
    this.insert({ id, kind: "group", canvasId, parent, zIndex, values: v, units, fit: Fit.Exact, sprite: null, hasImage: false, sized });
  }

  /** 物体 `objectId` のマスクを置く (前のマスクは消える)。`path` が空なら画像なし (ワイプ)。 */
  createMask(
    id: number,
    objectId: number,
    path: string,
    kind: number,
    invert: number,
    values: readonly number[],
    units: number,
    fit: number,
  ): void {
    const target = this.objects.get(objectId);
    if (target === undefined) {
      console.error(`[biwa] no such canvas object: ${objectId}`);
      return;
    }
    if (isMaskKind(target.kind)) {
      console.error(`[biwa] canvas object ${objectId} is a mask and cannot have a mask`);
      return;
    }
    if (!Object.values(MaskKind).includes(kind as never)) {
      console.error(`[biwa] unknown canvas mask kind: ${kind}`);
      return;
    }
    if (target.mask !== null) {
      const old = this.objects.get(target.mask);
      if (old !== undefined) this.destroy(old);
    }
    const hasImage = path !== "";
    const sprite = new Sprite(hasImage ? Texture.EMPTY : ramp());
    sprite.anchor.set(0.5);
    const object = this.insert({
      id, kind: "mask", canvasId: target.canvasId, parent: objectId, zIndex: 0, values, units, fit, sprite, hasImage,
    });
    if (object === null) return;
    object.maskKind = kind;
    object.invert = invert !== 0;
    this.params.define(object.key, Param.MaskProgress, 0);
    this.params.define(object.key, Param.MaskVague, 0);
    target.mask = id;
    if (hasImage) this.load(object, path);
  }

  /**
   * 図形を置く (ABI 18)。パス (`addFigurePath`) と書式 (`setFigureStyle`) は続けて届く。`x` / `y` は図形の位置 (箱の中心。
   * パスの点はここからのずれ)、`half` は箱の半分の幅・高さ。
   */
  createFigure(
    id: number,
    canvasId: number,
    parent: number,
    zIndex: number,
    x: number,
    y: number,
    units: number,
    half: [Length, Length],
    ellipse: boolean,
  ): void {
    const sprite = new Sprite(Texture.EMPTY);
    sprite.anchor.set(0.5);
    sprite.visible = false;
    const object = this.insert({
      id, kind: "figure", canvasId, parent, zIndex, values: [x, y, -1, -1, 255, 0], units: units & (UNIT_X | UNIT_Y),
      fit: Fit.Exact, sprite, hasImage: false,
    });
    if (object === null) return;
    object.figure = { ellipse, half, path: [], style: { ...DEFAULT_STYLE } };
    // 色は白で始まる (std がすぐ決める)。
    for (let i = 0; i < 4; i++) {
      this.params.define(object.key, FILL_COLOR + i, 255);
      this.params.define(object.key, STROKE_COLOR + i, 255);
    }
  }

  private figureOrLog(id: number): FigureSpec | null {
    const figure = this.objects.get(id)?.figure ?? null;
    if (figure === null) console.error(`[biwa] canvas object ${id} is not a figure`);
    return figure;
  }

  /** 図形のパスに命令を 1 つ足す。 */
  addFigurePath(id: number, op: number, values: readonly number[], units: number): void {
    const figure = this.figureOrLog(id);
    if (figure === null) return;
    const cmd = pathCmdFromRaw(op, values, units);
    if (cmd === null) {
      console.error(`[biwa] unknown figure path op: ${op}`);
      return;
    }
    figure.path.push(cmd);
  }

  /** 図形の書式を決める。 */
  setFigureStyle(
    id: number,
    fill: number,
    strokeWidth: number,
    strokeUnit: number,
    cap: number,
    join: number,
    miterLimit: number,
    corner: [number, number],
    softness: [number, number],
  ): void {
    const figure = this.figureOrLog(id);
    if (figure === null) return;
    const style = styleFromRaw(fill, strokeWidth, strokeUnit, cap, join, miterLimit, corner, softness);
    if (style === null) {
      console.error(`[biwa] bad figure style for canvas object ${id}`);
      return;
    }
    figure.style = style;
  }

  /** 描かない物体 (参照) にする (作った直後に呼ぶ)。`node` を場面の木から外す。 */
  setReference(id: number, reference: boolean): void {
    const object = this.objectOrLog(id);
    if (object === null || !reference) return;
    object.reference = true;
    object.node.removeFromParent();
  }

  /**
   * 物体 `objectId` に、物体 `source` を元にしたマスクを付ける (前のマスクは消える)。元は同じ canvas の物体かグループで、
   * `objectId` 自身とその祖先は元にできない。`mode` は 0 alpha・1 luminance・2 色キー。
   */
  createNodeMask(
    id: number,
    objectId: number,
    source: number,
    mode: number,
    invert: number,
    key: { color: number[]; ranges: number[] },
  ): void {
    const target = this.objects.get(objectId);
    if (target === undefined) {
      console.error(`[biwa] no such canvas object: ${objectId}`);
      return;
    }
    if (isMaskKind(target.kind)) {
      console.error(`[biwa] canvas object ${objectId} is a mask and cannot have a mask`);
      return;
    }
    const src = this.objects.get(source);
    if (src === undefined || src.canvasId !== target.canvasId || isMaskKind(src.kind)) {
      console.error(`[biwa] canvas object ${source} cannot be the source of a mask of ${objectId}`);
      return;
    }
    for (let at: number | null = objectId; at !== null; at = this.objects.get(at)?.parentId ?? null) {
      if (at === source) {
        console.error(`[biwa] canvas object ${source} contains ${objectId} and cannot be its mask`);
        return;
      }
    }
    if (!(mode >= 0 && mode <= 2)) {
      console.error(`[biwa] unknown node mask mode: ${mode}`);
      return;
    }
    if (target.mask !== null) {
      const old = this.objects.get(target.mask);
      if (old !== undefined) this.destroy(old);
    }
    const object = this.insert({
      id, kind: "nodemask", canvasId: target.canvasId, parent: objectId, zIndex: 0, values: [0, 0, -1, -1, 255, 0], units: 0,
      fit: Fit.Exact, sprite: null, hasImage: false,
    });
    if (object === null) return;
    object.invert = invert !== 0;
    object.nodeMask = { source, mode, key: mode === 2 ? key : null };
    target.mask = id;
  }

  private load(object: CanvasObject, path: string): void {
    let url: string;
    try {
      url = resolveAssetUrl(path);
    } catch (e: unknown) {
      console.error(`[biwa] bad asset path "${path}":`, e);
      return;
    }
    void Assets.load(url)
      .then((texture: Texture) => {
        if (!object.alive || object.sprite === null) return;
        object.sprite.texture = texture;
        object.natural = { w: texture.width, h: texture.height };
        object.sprite.visible = true;
      })
      .catch((e: unknown) => {
        console.error(
          `[biwa] failed to load "${path}" (looked for ${url}; ` +
            "paths are relative to the package's `assets/`):",
          e,
        );
      });
  }

  private insert(init: {
    id: number;
    kind: Kind;
    canvasId: number;
    parent: number;
    zIndex: number;
    values: readonly number[];
    units: number;
    fit: number;
    sprite: Sprite | null;
    /** `sprite` でもグループの入れ物でもない中身 (パーティクルの Mesh)。 */
    content?: Container;
    hasImage: boolean;
    sized?: boolean;
  }): CanvasObject | null {
    const { id, kind, canvasId, parent: parentId, zIndex } = init;
    if (this.objects.has(id) || this.effects.has(id)) {
      console.error(`[biwa] canvas object ${id} already exists`);
      return null;
    }
    const surface = this.surfaces.get(canvasId);
    if (surface === null) return null;
    let parent: CanvasObject | null = null;
    if (parentId !== 0) {
      const found = this.objects.get(parentId);
      if (found === undefined || found.canvasId !== canvasId) {
        console.error(`[biwa] canvas object ${parentId} is not on the same Canvas`);
        return null;
      }
      if (!isMaskKind(kind) && found.kind !== "group") {
        console.error(`[biwa] canvas object ${parentId} is not a group`);
        return null;
      }
      parent = found;
    }
    let content: Container;
    if (init.content !== undefined) {
      content = init.content;
    } else if (init.sprite !== null) {
      content = init.sprite;
    } else {
      content = new Container();
      content.sortableChildren = true;
    }
    const object = new CanvasObject({
      id,
      kind,
      canvasId,
      surface,
      parentId: parent?.id ?? null,
      zIndex,
      order: this.nextOrder++,
      units: init.units & (UNIT_X | UNIT_Y | UNIT_W | UNIT_H),
      fit: init.fit,
      sized: init.sized ?? false,
      hasImage: init.hasImage,
      content,
      sprite: init.sprite,
    });
    init.values.forEach((value, param) => this.params.define(object.key, param, value));
    this.params.define(object.key, Param.AnchorX, 0);
    this.params.define(object.key, Param.AnchorY, 0);
    this.params.define(object.key, Param.ScaleX, 1);
    this.params.define(object.key, Param.ScaleY, 1);
    for (const p of [Param.Phi, Param.Psi, Param.ShearX, Param.ShearY]) this.params.define(object.key, p, 0);
    if (kind === "group") this.params.define(object.key, Param.Perspective, DEFAULT_PERSPECTIVE);
    this.objects.set(id, object);
    // マスクは描かない (テクスチャに描くときだけ使う)。
    if (!isMaskKind(kind)) {
      if (parent === null) {
        surface.root(zIndex).addChild(object.node);
      } else {
        object.node.zIndex = zIndex;
        parent.content.addChild(object.node);
      }
    }
    return object;
  }

  private objectOrLog(id: number): CanvasObject | null {
    const object = this.objects.get(id);
    if (object === undefined) {
      console.error(`[biwa] no such canvas object: ${id}`);
      return null;
    }
    return object;
  }

  setBlend(id: number, blend: number): void {
    const object = this.objectOrLog(id);
    if (object === null) return;
    if (!Number.isInteger(blend) || blend < 0 || blend > 17) {
      console.error(`[biwa] unknown blend mode: ${blend}`);
      return;
    }
    object.blend = blend;
  }

  /** 箱の外を切るか。 */
  setOverflow(id: number, clip: number): void {
    const object = this.objectOrLog(id);
    if (object !== null) object.clip = clip !== 0;
  }

  /** パラメータの落ち着いた値をすぐ変える (物体でも効果でもよい)。 */
  setParam(id: number, param: number, value: number): void {
    const error = this.checkParam(id, param);
    if (error !== null) {
      console.error(`[biwa] ${error}`);
      return;
    }
    this.params.setBase(key(id), param, value);
  }

  /** `id` (物体か効果) のパラメータ番号を確かめる。誤りなら理由。 */
  private checkParam(id: number, param: number): string | null {
    const effect = this.effects.get(id);
    if (effect !== undefined) {
      return Number.isInteger(param) && param >= 0 && param < paramCount(effect.kind)
        ? null
        : `effect ${effect.kind} has no parameter ${param}`;
    }
    const object = this.objects.get(id);
    if (object === undefined) return `no such canvas object or effect: ${id}`;
    if (object.kind === "particles" && Number.isInteger(param) && param >= PARTICLE_PARAMS && param < PARTICLE_PARAMS + 16) {
      return null;
    }
    if (object.kind === "figure" && Number.isInteger(param) && param >= FILL_COLOR && param < STROKE_COLOR + 4) return null;
    if (!Number.isInteger(param) || param < 0 || param >= PARAM_COUNT) return `unknown canvas param: ${param}`;
    if (param === Param.Perspective && object.kind !== "group") {
      return `canvas object ${id} is not a group (param ${param} belongs to groups)`;
    }
    if ((param === Param.MaskProgress || param === Param.MaskVague) && object.kind !== "mask") {
      return `canvas object ${id} is not a mask (param ${param} belongs to masks)`;
    }
    return null;
  }

  /**
   * 文字を置く。箱は整形した大きさで、描く前に測る (`measureTexts`)。PixiJS の Text (canvas 2D の文字) で描くので、
   * 折り返しの位置はネイティブ (CSS に合わせた組版) と少し違うことがある。
   */
  createText(
    id: number,
    canvasId: number,
    parent: number,
    text: string,
    zIndex: number,
    x: number,
    y: number,
    units: number,
    init: TextInit,
  ): void {
    if (!(init.align >= 0 && init.align <= 2)) {
      console.error(`[biwa] unknown text align: ${init.align}`);
      return;
    }
    const node = new Text({ text, style: { fontSize: 16 } });
    node.anchor.set(0.5);
    const object = this.insert({
      id,
      kind: "text",
      canvasId,
      parent,
      zIndex,
      values: [x, y, -1, -1, 255, 0],
      units: units & (UNIT_X | UNIT_Y),
      fit: Fit.Exact,
      sprite: null,
      content: node,
      hasImage: false,
    });
    if (object === null) {
      node.destroy();
      return;
    }
    object.text = { init, stack: parseFontStack(init.font), text, node, unit: [0, 0], dirty: true, resolution: 1 };
  }

  /**
   * 動画を置く (まだ流れない)。大きさの決め方は画像と同じで、絵の大きさが分かるまで描かない。
   * `<video>` は音を消して流し、時刻はエンジン時計 (`Videos.ts` の `Playback`) に合わせる。
   */
  createVideo(
    id: number,
    canvasId: number,
    parent: number,
    path: string,
    zIndex: number,
    values: readonly number[],
    units: number,
    fit: number,
  ): void {
    if (fit !== Fit.Exact && fit !== Fit.Contain) {
      console.error(`[biwa] unknown canvas fit: ${fit}`);
      return;
    }
    let url: string;
    try {
      url = resolveAssetUrl(path);
    } catch (e: unknown) {
      console.error(`[biwa] bad asset path "${path}":`, e);
      return;
    }
    const sprite = new Sprite(Texture.EMPTY);
    sprite.anchor.set(0.5);
    sprite.visible = false;
    const object = this.insert({ id, kind: "image", canvasId, parent, zIndex, values, units, fit, sprite, hasImage: true });
    if (object === null) return;
    const element = document.createElement("video");
    element.muted = true;
    element.playsInline = true;
    element.preload = "auto";
    element.src = url;
    const source = new VideoSource({ resource: element, autoPlay: false });
    const playback = new Playback();
    object.video = { element, source, playback, lastTime: null };
    element.addEventListener("loadedmetadata", () => {
      if (!object.alive) return;
      object.natural = { w: element.videoWidth, h: element.videoHeight };
      playback.setDuration(element.duration * 1000);
      sprite.texture = new Texture({ source });
      sprite.visible = true;
    });
    element.addEventListener("error", () => {
      const detail = element.error === null ? "" : ` (${element.error.code}: ${element.error.message})`;
      console.error(`[biwa] failed to load the video "${path}"${detail} (looked for ${url}; use WebM with AV1 or VP9)`);
      playback.setDuration(0);
    });
  }

  private playbackOrLog(id: number): Playback | null {
    const playback = this.objects.get(id)?.video?.playback;
    if (playback === undefined) {
      console.error(`[biwa] canvas object ${id} is not a video`);
      return null;
    }
    return playback;
  }

  /** 動画の開始を積む (次の発火で始まる)。`repeat` が 0 ならずっと流す。 */
  videoAddStart(id: number, after: number, offset: number, repeat: number): void {
    this.playbackOrLog(id)?.addStart(after, offset, repeat > 0 ? repeat : null);
  }

  /** 動画の停止を積む (その絵で止まる)。 */
  videoAddStop(id: number, after: number): void {
    this.playbackOrLog(id)?.addStop(after);
  }

  /** `<video>` をエンジンの時刻に合わせる。 */
  private syncVideo(state: VideoState): void {
    const { element, playback } = state;
    const t = playback.time(this.now) / 1000;
    if (element.readyState < 1) return;
    const advancing = playback.isRunning() && state.lastTime !== null && t !== state.lastTime;
    if (advancing) {
      if (element.paused) void element.play().catch(() => {});
      element.playbackRate = clamp(this.timeScale, 0.0625, 16);
      if (Math.abs(element.currentTime - t) > VIDEO_DRIFT) element.currentTime = t;
    } else {
      if (!element.paused) element.pause();
      if (Math.abs(element.currentTime - t) > 0.02) element.currentTime = t;
    }
    state.lastTime = t;
  }

  /** 文字の物体の文字列を変える。 */
  setText(id: number, text: string): void {
    const state = this.objects.get(id)?.text;
    if (state === undefined || state === null) {
      console.error(`[biwa] canvas object ${id} is not text`);
      return;
    }
    state.text = text;
    state.dirty = true;
  }

  /** 文字の物体に今の canvas の単位で書式を当てて測る (箱が決まる)。変わったものだけ。 */
  private measureTexts(surface: CanvasSurface): void {
    const unit: [number, number] = [surface.width / 100, surface.height / 100];
    for (const o of this.objects.values()) {
      const t = o.text;
      if (t === null || o.surface !== surface) continue;
      if (!t.dirty && t.unit[0] === unit[0] && t.unit[1] === unit[1]) continue;
      const { init } = t;
      t.node.style = {
        fontFamily: fontRegistry.css(t.stack),
        fontSize: Math.max(init.size * unit[1], 0),
        fontWeight: String(Math.min(Math.max(Math.round(init.weight / 100) * 100, 100), 900)) as "400",
        fill: init.rgb & 0xffffff,
        align: TEXT_ALIGNS[init.align],
        wordWrap: init.maxWidth >= 0,
        wordWrapWidth: Math.max(init.maxWidth * unit[0], 0),
        breakWords: true,
      };
      t.node.text = t.text;
      t.node.scale.set(1);
      o.natural = { w: t.node.width, h: t.node.height };
      t.unit = unit;
      t.dirty = false;
    }
  }

  /** 効果を物体の列の末尾に足す。 */
  createEffect(id: number, objectId: number, kind: number, given: readonly number[]): void {
    if (this.objects.has(id) || this.effects.has(id)) {
      console.error(`[biwa] canvas effect ${id} already exists`);
      return;
    }
    if (!isEffectKind(kind)) {
      console.error(`[biwa] unknown canvas effect: ${kind}`);
      return;
    }
    const object = this.objectOrLog(objectId);
    if (object === null) return;
    if (isMaskKind(object.kind)) {
      console.error(`[biwa] canvas object ${objectId} is a mask and cannot have effects`);
      return;
    }
    object.effects.push(id);
    this.effects.set(id, { object: objectId, kind, created: this.now });
    initialParams(kind, given).forEach((v, p) => this.params.define(key(id), p, v));
  }

  /** 式 `expr` を使い切って `kind` の shader にする。誤りならログを出して null。 */
  private takeProgram(expr: number, kind: "pixel" | "mesh" | "shard" | "particle"): PixelProgram | null {
    const instrs = this.expressions.get(expr);
    this.expressions.delete(expr);
    if (instrs === undefined) {
      console.error(`[biwa] no such expression: ${expr}`);
      return null;
    }
    const program = PixelProgram.build(instrs, kind);
    if (typeof program === "string") {
      console.error(`[biwa] ${program}`);
      return null;
    }
    return program;
  }

  /** 式の効果を足す (`createEffect` に式と形を足したもの)。 */
  private createProgramEffect(id: number, objectId: number, kind: number, program: PixelProgram, shape?: EffectShape): void {
    this.createEffect(id, objectId, kind, [0, 0, 0, 0]);
    const effect = this.effects.get(id);
    if (effect === undefined) return;
    effect.program = program;
    effect.shape = shape;
  }

  /** ピクセルの式の効果を足す。`expr` は色の式 (根が色にまとめる命令) で、ここで使い切る。 */
  createShaderEffect(id: number, objectId: number, expr: number): void {
    const program = this.takeProgram(expr, "pixel");
    if (program !== null) this.createProgramEffect(id, objectId, EffectKind.Shader, program);
  }

  /** メッシュの効果を足す。`expr` は頂点の位置 (根が 2 つにまとめる命令)。`cols` / `rows` が 0 なら格子は自動。 */
  createMeshEffect(id: number, objectId: number, expr: number, cols: number, rows: number, margin: [number, number]): void {
    const program = this.takeProgram(expr, "mesh");
    if (program === null) return;
    const cells = (v: number): number => (Number.isFinite(v) && v > 0 ? Math.trunc(v) : 0);
    this.createProgramEffect(id, objectId, EffectKind.Mesh, program, {
      kind: "mesh",
      cols: cells(cols),
      rows: cells(rows),
      margin,
    });
  }

  /** 破片の効果を足す。`expr` は破片のずれ・回転・拡大率・不透明度 (根が 5 つにまとめる命令)。 */
  createShatterEffect(
    id: number,
    objectId: number,
    expr: number,
    kind: number,
    a: number,
    b: number,
    seed: number,
    margin: [number, number],
  ): void {
    const pattern = shardPatternFromRaw(kind, Math.max(a, 0), Math.max(b, 0), seed);
    if (pattern === null) {
      this.expressions.delete(expr);
      console.error(`[biwa] unknown shard pattern: ${kind}`);
      return;
    }
    const program = this.takeProgram(expr, "shard");
    if (program === null) return;
    this.createProgramEffect(id, objectId, EffectKind.Shatter, program, {
      kind: "shatter",
      pattern,
      geometry: shardGeometry(triangulate(pattern)),
      margin,
    });
  }

  /** 決めた多角形の破片 `polygon` に頂点を足す。 */
  addShatterPoint(id: number, polygon: number, x: number, y: number): void {
    const shape = this.effects.get(id)?.shape;
    if (shape?.kind !== "shatter") {
      console.error(`[biwa] canvas effect ${id} is not a shatter effect`);
      return;
    }
    addShardPoint(shape.pattern, polygon, x, y);
    shape.geometry?.destroy(true);
    shape.geometry = shardGeometry(triangulate(shape.pattern));
  }

  /**
   * パーティクルの発生源を置く。粒は物体 `source` の姿 (ABI 18)。`expr` は粒の位置・拡大率・回転・不透明度・色に掛けるもの・
   * ぼかし (根が 10 にまとめる命令) で、ここで使い切る。`timing` は (間隔, 寿命, 生む時間) [ms]。生む時間が負ならずっと生む。
   */
  createParticles(
    id: number,
    canvasId: number,
    parent: number,
    source: number,
    zIndex: number,
    x: number,
    y: number,
    units: number,
    expr: number,
    timing: [number, number, number],
    height: number,
  ): void {
    const program = this.takeProgram(expr, "particle");
    if (program === null) return;
    const src = this.objects.get(source);
    if (src === undefined || src.canvasId !== canvasId || isMaskKind(src.kind)) {
      console.error(`[biwa] canvas object ${source} cannot be the source of particles`);
      return;
    }
    const uniforms = new UniformGroup({
      uM1: { value: new Float32Array(4), type: "vec4<f32>" },
      uE0: { value: new Float32Array(4), type: "vec4<f32>" },
      uE1: { value: new Float32Array(4), type: "vec4<f32>" },
      uE2: { value: new Float32Array(4), type: "vec4<f32>" },
      uE3: { value: new Float32Array(4), type: "vec4<f32>" },
      uSlots: { value: new Float32Array(MAX_SLOTS), type: "vec4<f32>", size: 16 },
    });
    const shader = new Shader({
      glProgram: GlProgram.from({ vertex: program.glsl, fragment: PARTICLE_FRAGMENT, name: "biwa-particles" }),
      resources: { uTexture: Texture.EMPTY.source, particleUniforms: uniforms },
    });
    const mesh = new Mesh({ geometry: particleGeometry(1), shader });
    mesh.visible = false;
    const object = this.insert({
      id,
      kind: "particles",
      canvasId,
      parent,
      zIndex,
      values: [x, y, 0, 0, 255, 0],
      units: units & (UNIT_X | UNIT_Y),
      fit: Fit.Exact,
      sprite: null,
      content: mesh,
      hasImage: false,
    });
    if (object === null) {
      mesh.destroy();
      return;
    }
    const [interval, lifetime, emitFor] = timing;
    object.particles = {
      program,
      interval,
      lifetime,
      emitFor,
      height,
      created: this.now,
      source,
      mesh,
      shader,
      uniforms,
      count: 1,
    };
    for (let i = 0; i < 16; i++) this.params.define(object.key, PARTICLE_PARAMS + i, 0);
  }

  /** 効果を外す。 */
  deleteEffect(id: number): void {
    const effect = this.effects.get(id);
    if (effect === undefined) {
      console.error(`[biwa] no such canvas effect: ${id}`);
      return;
    }
    if (effect.shape?.kind === "shatter") effect.shape.geometry?.destroy(true);
    this.effects.delete(id);
    const object = this.objects.get(effect.object);
    if (object !== undefined) object.effects = object.effects.filter((e) => e !== id);
    this.params.remove(key(id));
  }

  /** `after` ミリ秒後にオブジェクトを消す (グループなら中身ごと。マスクなら親のマスクが外れる)。 */
  remove(id: number, after: number): void {
    const object = this.objectOrLog(id);
    if (object !== null) object.deleteAt = this.now + Math.max(after, 0);
  }

  /**
   * 出力先 `canvasId` のオブジェクトをすべて今すぐ消す。消す予定のものも消す。
   * 転換のために写し取ったものは残る (消した後の canvas が転換の後の画面になる)。
   */
  clear(canvasId: number): void {
    for (const object of [...this.objects.values()]) {
      if (object.canvasId === canvasId && object.parentId === null) this.destroy(object);
    }
  }

  createExpression(expr: number): void {
    this.expressions.set(expr, []);
  }

  pushExpression(expr: number, op: number, value: number): void {
    const instrs = this.expressions.get(expr);
    if (instrs === undefined) {
      console.error(`[biwa] no such expression: ${expr}`);
      return;
    }
    instrs.push({ op, value });
  }

  /**
   * 式をアニメーションにして積む (次の `start` で始まる)。式はここで使い切る。`duration` が負ならずっと続く。
   * `id` は物体か効果。式の単位 (`GROUP_UNITS`) がパラメータの単位と違えば、今の箱で直す。
   */
  attach(
    handle: number,
    id: number,
    param: number,
    composite: number,
    expr: number,
    after: number,
    duration: number,
    flags: number,
  ): void {
    const instrs = this.expressions.get(expr);
    this.expressions.delete(expr);
    if (instrs === undefined) {
      console.error(`[biwa] no such expression: ${expr}`);
      return;
    }
    const error = this.checkParam(id, param);
    if (error !== null) {
      console.error(`[biwa] ${error}`);
      return;
    }
    if (!Number.isInteger(composite) || composite < 0 || composite > 2) {
      console.error(`[biwa] unknown animation composite: ${composite}`);
      return;
    }
    let built = Expr.from(instrs);
    if (typeof built === "string") {
      console.error(`[biwa] ${built}`);
      return;
    }
    const object = this.objects.get(id);
    const bit = [UNIT_X, UNIT_Y, UNIT_W, UNIT_H][param] ?? 0;
    if (object !== undefined && bit !== 0 && composite !== Composite.Multiply) {
      const fromGroup = (flags & GROUP_UNITS) !== 0;
      const toGroup = (object.units & bit) !== 0;
      if (fromGroup !== toGroup) {
        const conversion = this.unitConversion(object, param, fromGroup);
        if (typeof conversion === "string") {
          console.error(`[biwa] ${conversion}`);
          return;
        }
        built = built.affine(conversion[0], conversion[1], composite === Composite.Replace);
      }
    }
    const attached = this.params.attach(
      handle, key(id), param, composite, built, after, duration < 0 ? null : duration, flags,
    );
    if (attached !== null) console.error(`[biwa] ${attached}`);
  }

  /** 単位を直す一次変換 (`v_param = a · v_expr + b`)。誤りなら理由。 */
  private unitConversion(object: CanvasObject, param: number, fromGroup: boolean): [number, number] | string {
    const { width, height } = object.surface;
    if (width === 0 || height === 0) {
      return `canvas object ${object.id}: cannot convert units while the Canvas is not shown`;
    }
    const frame = this.frame(object.surface);
    const root: BoxPx = { cx: 0, cy: 0, w: width, h: height };
    const pb = frame.parentBox(object.canvasId, object.id, root);
    const unit = frame.unit;
    // (px = a · v + b) を canvas の単位とグループの単位で求める。
    let canvasAb: [number, number];
    let groupAb: [number, number];
    if (param === Param.X) {
      canvasAb = [unit[0], 0];
      groupAb = [pb.w / 100, pb.cx];
    } else if (param === Param.Y) {
      canvasAb = [-unit[1], 0];
      groupAb = [-pb.h / 100, pb.cy];
    } else if (param === Param.W) {
      canvasAb = [unit[0], 0];
      groupAb = [pb.w / 100, 0];
    } else {
      canvasAb = [unit[1], 0];
      groupAb = [pb.h / 100, 0];
    }
    const [from, to] = fromGroup ? [groupAb, canvasAb] : [canvasAb, groupAb];
    if (Math.abs(to[0]) < 1e-9) {
      return `canvas object ${object.id}: the box of its group has no size, so units cannot be converted`;
    }
    return [from[0] / to[0], (from[1] - to[1]) / to[0]];
  }

  detach(handle: number): void {
    this.params.detach(handle, this.now);
  }

  /**
   * 今の canvas を写し取る。以後、転換が終わるまで写しを描く (その間に置いたものは転換の後の画面になる)。
   * すでに写し取っていれば何もしない (最初に写したものが転換の前の画面)。
   */
  freeze(canvasId: number): void {
    const surface = this.surfaces.get(canvasId);
    if (surface === null) return;
    const screen = this.screen(canvasId);
    if (screen.running !== null) {
      // 走っている転換は終わらせ、今の canvas を前の画面にする。
      this.endTransition(canvasId, screen);
    }
    if (screen.frozen !== null) return;
    // 写すのは今の値 (このフレームの射影の後に届いた syscall の分も含める)。
    this.layout(surface);
    screen.frozen = surface.capture();
    surface.setFrozen(screen.frozen);
  }

  /** グループの中身を写し取る (グループの転換の前)。規則は `freeze` と同じ。 */
  freezeGroup(id: number): void {
    const group = this.objectOrLog(id);
    if (group === null) return;
    if (group.kind !== "group") {
      console.error(`[biwa] canvas object ${id} is not a group`);
      return;
    }
    const screen = this.groupScreen(id);
    if (screen.running !== null) this.endGroupTransition(screen);
    if (screen.frozen !== null) return;
    screen.frozen = this.captureGroup(group);
  }

  /** 次の `start` で始める転換を決める。`rule` はルール画像のパス (空なら無し)。 */
  addTransition(canvasId: number, kind: number, rule: string, param: number, duration: number): void {
    if (this.surfaces.get(canvasId) === null) return;
    const spec = this.transitionSpec(kind, rule, param, duration);
    if (spec !== null) this.screen(canvasId).pending = spec;
  }

  /** 次の `start` で始めるグループの転換を決める。 */
  addGroupTransition(id: number, kind: number, rule: string, param: number, duration: number): void {
    const group = this.objectOrLog(id);
    if (group === null) return;
    if (group.kind !== "group") {
      console.error(`[biwa] canvas object ${id} is not a group`);
      return;
    }
    const spec = this.transitionSpec(kind, rule, param, duration);
    if (spec !== null) this.groupScreen(id).pending = spec;
  }

  private transitionSpec(kind: number, rule: string, param: number, duration: number): TransitionSpec | null {
    if (!Number.isInteger(kind) || kind < 0 || kind >= TRANSITION_KINDS) {
      console.error(`[biwa] unknown canvas transition: ${kind}`);
      return null;
    }
    const spec: TransitionSpec = { kind, rule: null, param, duration: Math.max(duration, 0) };
    if (rule !== "") {
      try {
        // 読めるまではクロスフェードにする (ネイティブと同じ)。
        void Assets.load(resolveAssetUrl(rule)).then((texture: Texture) => {
          spec.rule = texture;
        });
      } catch (e: unknown) {
        console.error(`[biwa] bad asset path "${rule}":`, e);
      }
    }
    return spec;
  }

  /**
   * 積まれたアニメーションと転換を発火する。オブジェクトを跨いで一斉に始まる。
   *
   * 置き換わるのは**積まれたアニメーションがある `(オブジェクト, パラメータ)` だけ**で
   * (`CLEAR_ON_FIRE` を付けたものはそのパラメータのものを全部止める)、触れていないものは走り続ける。
   */
  start(sync: boolean): void {
    this.params.start(sync, this.now);
    for (const o of this.objects.values()) {
      if (o.video === null) continue;
      o.video.playback.fire(sync, this.now);
      o.video.playback.update(this.now);
    }
    for (const [canvasId, screen] of this.screens) {
      if (screen.pending === null) continue;
      const spec = screen.pending;
      screen.pending = null;
      if (screen.frozen === null) {
        const surface = this.surfaces.get(canvasId);
        screen.frozen = surface?.capture() ?? null;
      }
      screen.running = { spec, startAt: this.now, sync };
    }
    for (const [id, screen] of this.groupScreens) {
      if (screen.pending === null) continue;
      const spec = screen.pending;
      screen.pending = null;
      const group = this.objects.get(id);
      if (screen.frozen === null && group !== undefined) screen.frozen = this.captureGroup(group);
      screen.running = { spec, startAt: this.now, sync };
    }
    this.finishTransitions();
  }

  /** 完了していない sync 印の演出があるか。 */
  hasSync(): boolean {
    if (this.params.hasSync()) return true;
    for (const o of this.objects.values()) if (o.video?.playback.hasSync() === true) return true;
    for (const screen of [...this.screens.values(), ...this.groupScreens.values()]) {
      if (screen.running?.sync === true) return true;
    }
    return false;
  }

  /** エンジン時計 [ms]。音も同じ時計で進む。 */
  get clock(): number {
    return this.now;
  }

  /** sync 印の待ち (`awaitSync`) に加える。音のミキサーが使う。 */
  addSyncPeer(peer: { hasSync(): boolean }): void {
    this.syncPeers.push(peer);
  }

  /** 完了していない sync 印の演出 (音を含む) があるか。 */
  anySync(): boolean {
    return this.hasSync() || this.syncPeers.some((p) => p.hasSync());
  }

  /** 待っているものの条件が揃っていれば起こす。Ticker の最後に呼ぶ (音の更新の後)。 */
  settle(): void {
    if (!this.anySync() && this.waiters.length > 0) {
      const waiters = this.waiters;
      this.waiters = [];
      for (const resolve of waiters) resolve();
    }
  }

  /** sync 印の演出がすべて終わるまで待つ。 */
  awaitSync(): Promise<void> {
    if (!this.anySync()) {
      return Promise.resolve();
    }
    return new Promise<void>((resolve) => {
      this.waiters.push(resolve);
    });
  }

  /** エンジン時計の上で `ms` ミリ秒待つ (ポーズ中は進まない)。 */
  sleep(ms: number): Promise<void> {
    if (ms <= 0) return Promise.resolve();
    return new Promise<void>((resolve) => {
      this.timers.push({ at: this.now + ms, resolve });
    });
  }

  /**
   * 進行中の sync 印の演出を終端まで飛ばす。
   *
   * 時計そのものは動かさない。動かすと独立に走っている演出まで早送りされる。
   * 代わりに対象の束の開始時刻を過去へずらす。
   */
  skipSync(): boolean {
    let skipped = this.params.skipSync(this.now);
    for (const o of this.objects.values()) {
      if (o.video !== null && o.video.playback.skipSync()) skipped = true;
    }
    for (const [canvasId, screen] of this.screens) {
      if (screen.running?.sync === true) {
        this.endTransition(canvasId, screen);
        skipped = true;
      }
    }
    for (const screen of this.groupScreens.values()) {
      if (screen.running?.sync === true) {
        this.endGroupTransition(screen);
        skipped = true;
      }
    }
    return skipped;
  }

  // --- Ticker から毎フレーム呼ばれる -----------------------------------

  update(deltaMs: number): void {
    this.now += deltaMs * this.timeScale;
    const now = this.now;

    for (const object of [...this.objects.values()]) {
      if (!object.alive) continue;
      // 出力先の Canvas Element ごと消えた (描画先が捨てられた) もの。
      if (object.node.destroyed) {
        this.forget(object);
        continue;
      }
      if (object.deleteAt !== null && now >= object.deleteAt) {
        this.destroy(object);
      }
    }
    this.params.update(now);
    this.finishTransitions();
    for (const o of this.objects.values()) {
      if (o.video === null) continue;
      o.video.playback.update(now);
      this.syncVideo(o.video);
    }
    const surfaces = new Set<CanvasSurface>();
    for (const object of this.objects.values()) surfaces.add(object.surface);
    for (const surface of surfaces) this.layout(surface);
    for (const [canvasId, screen] of this.screens) {
      const surface = this.surfaces.get(canvasId);
      if (surface === null) continue;
      const r = screen.running;
      if (r === null || screen.frozen === null) {
        surface.setTransition(null);
        continue;
      }
      const view: TransitionView = {
        old: screen.frozen,
        kind: r.spec.kind === 2 && r.spec.rule === null ? 0 : r.spec.kind,
        param: r.spec.param,
        rule: r.spec.rule,
        progress: progressOf(r, now),
      };
      surface.setTransition(view);
    }

    this.settle();
    if (this.timers.length > 0) {
      const due = this.timers.filter((t) => now >= t.at);
      if (due.length > 0) {
        this.timers = this.timers.filter((t) => now < t.at);
        for (const t of due) t.resolve();
      }
    }
  }

  // --- 内部 -------------------------------------------------------------

  private screen(canvasId: number): Screen {
    let screen = this.screens.get(canvasId);
    if (screen === undefined) {
      screen = { frozen: null, pending: null, running: null };
      this.screens.set(canvasId, screen);
    }
    return screen;
  }

  private groupScreen(id: number): GroupScreen {
    let screen = this.groupScreens.get(id);
    if (screen === undefined) {
      screen = { frozen: null, pending: null, running: null };
      this.groupScreens.set(id, screen);
    }
    return screen;
  }

  private finishTransitions(): void {
    for (const [canvasId, screen] of this.screens) {
      const r = screen.running;
      if (r !== null && this.now >= r.startAt + r.spec.duration) this.endTransition(canvasId, screen);
    }
    for (const [id, screen] of this.groupScreens) {
      const r = screen.running;
      if (r !== null && this.now >= r.startAt + r.spec.duration) this.endGroupTransition(screen);
      if (screen.frozen === null && screen.pending === null && screen.running === null) this.groupScreens.delete(id);
    }
  }

  private endTransition(canvasId: number, screen: Screen): void {
    screen.running = null;
    screen.frozen?.destroy(true);
    screen.frozen = null;
    const surface = this.surfaces.get(canvasId);
    surface?.setFrozen(null);
    surface?.setTransition(null);
  }

  private endGroupTransition(screen: GroupScreen): void {
    screen.running = null;
    screen.frozen?.texture.destroy(true);
    screen.frozen = null;
  }

  private frame(surface: CanvasSurface): Frame {
    return new Frame(this.objects, this.values, [surface.width / 100, surface.height / 100]);
  }

  /**
   * biwa のパラメータを PixiJS に射影し、テクスチャに描く物体を描く (`surface` の分)。
   *
   * x / y / w / h は単位 (canvas かグループの箱) に合わせて px に直す。グループの中では、位置はグループからの相対である
   * (PixiJS の Container の入れ子がそのまま変換を掛ける)。
   */
  private layout(surface: CanvasSurface): void {
    const { width, height } = surface;
    // 描画先が見えていない (大きさが 0) 間は px に直せないので触らない。
    if (width === 0 || height === 0) return;
    const canvasIds = new Set<number>();
    for (const o of this.objects.values()) if (o.surface === surface) canvasIds.add(o.canvasId);
    this.measureTexts(surface);
    for (const canvasId of canvasIds) {
      this.resolveSizes(surface, canvasId);
      const frame = this.frame(surface);
      const root: BoxPx = { cx: 0, cy: 0, w: width, h: height };
      for (const child of frame.children(canvasId, null)) {
        this.project(frame, child.id, root, PROJECTIVE_IDENTITY, surface.renderer);
      }
    }
  }

  /** 負の w / h と Contain を決める (ネイティブの `Canvas::resolve_sizes`)。 */
  private resolveSizes(surface: CanvasSurface, canvasId: number): void {
    const root: BoxPx = { cx: 0, cy: 0, w: surface.width, h: surface.height };
    for (let i = 0; i < 8; i++) {
      const todo: Array<[number, number, number]> = [];
      this.frame(surface).collectResolutions(canvasId, null, root, true, todo);
      if (todo.length === 0) return;
      for (const [id, w, h] of todo) {
        const o = this.objects.get(id);
        if (o !== undefined) o.resolved = true;
        this.params.setBase(key(id), Param.W, w);
        this.params.setBase(key(id), Param.H, h);
      }
    }
  }

  /**
   * 物体 1 つを射影する。`pb` は親の箱、`world` は親の中の座標から canvas の座標への変換 (テクスチャに描く倍率に使う)。
   *
   * PixiJS の Container は射影 (回転の残り 2 軸と perspective) を合成できないので、親の中への変換が射影の物体は
   * テクスチャに描き、射影の四角形 (`ProjectiveQuad`) で親の中に貼る (ネイティブは 3x3 を掛け合わせて描く。見え方は同じ)。
   * パーティクルの発生源は箱を持たないので、発生源の点での線形近似にする (ネイティブと同じ)。
   */
  private project(frame: Frame, id: number, pb: BoxPx, world: Projective, renderer: Renderer | null): void {
    const object = this.objects.get(id);
    if (object === undefined || this.visiting.has(id)) return;
    this.visiting.add(id);
    try {
      this.projectObject(frame, object, pb, world, renderer);
    } finally {
      this.visiting.delete(id);
    }
  }

  private projectObject(frame: Frame, object: CanvasObject, pb: BoxPx, world: Projective, renderer: Renderer | null): void {
    const id = object.id;
    const local = frame.local(id, pb);
    let affine = toAffine(local);
    if (affine === null && object.kind === "particles") affine = linearize(local);
    const placed = affine ?? { a: 1, b: 0, c: 0, d: 1, tx: 0, ty: 0 };
    object.node.setFromMatrix(new Matrix(placed.a, placed.c, placed.b, placed.d, placed.tx, placed.ty));
    const alpha = clamp(frame.v(id, Param.Alpha, false), 0, 255) / 255;
    object.node.visible = alpha > 0;
    const own = frame.ownBox(object.canvasId, id, pb, false);
    if (own === null) {
      object.node.visible = false;
      return;
    }
    const m = projMultiply(world, affine === null ? local : fromAffine(affine));
    if (object.kind === "group") {
      for (const child of frame.children(object.canvasId, id)) this.project(frame, child.id, own, m, renderer);
    } else if (object.kind === "figure") {
      this.placeFigure(frame, object, pb, own, Math.max(magnitudeOver(m, boxBounds(own)), 1e-6));
    } else {
      this.placeSprite(object, own);
    }
    if (object.text !== null) {
      // 拡大されてもにじまないよう、画面の上の拡大率に合わせて描き直す (0.5 刻み。毎フレーム描き直さないように)。
      const r = Math.min(Math.max(Math.ceil(magnitudeOver(m, boxBounds(own)) * 2) / 2, 1), 4);
      if (r !== object.text.resolution) {
        object.text.resolution = r;
        object.text.node.resolution = r;
      }
    }
    const tilted = affine === null;
    if ((this.needsLayer(object, alpha) || tilted) && renderer !== null && alpha > 0) {
      object.node.alpha = 1;
      this.updateParticles(frame, object, m, 1, 0, renderer);
      this.offscreen(frame, object, pb, own, m, alpha, renderer, tilted ? local : null);
    } else if (tilted) {
      // 射影は描く先が無いと貼れない。
      object.node.visible = false;
    } else {
      this.onscreen(object);
      object.node.alpha = alpha;
      const plain = object.sprite ?? object.text?.node ?? null;
      if (plain !== null) plain.blendMode = blendName(object.blend < 4 ? object.blend : 0);
      // Mesh の自前の shader は node の不透明度を読まないので、uniform で渡す。
      this.updateParticles(frame, object, m, alpha, object.blend < 4 ? object.blend : 0, renderer);
    }
  }

  /** 物体 `id` の親の、canvas の中の座標への変換と、親の箱 (ネイティブの `Painter::placement_of`)。 */
  private placementOf(frame: Frame, id: number, surface: CanvasSurface): [Projective, BoxPx] {
    const chain: number[] = [];
    for (let at = this.objects.get(id)?.parentId ?? null; at !== null; at = this.objects.get(at)?.parentId ?? null) chain.push(at);
    let world: Projective = PROJECTIVE_IDENTITY;
    let box: BoxPx = { cx: 0, cy: 0, w: surface.width, h: surface.height };
    const canvasId = this.objects.get(id)?.canvasId ?? 0;
    for (const g of chain.reverse()) {
      world = projMultiply(world, frame.local(g, box));
      box = frame.ownBox(canvasId, g, box, false) ?? box;
    }
    return [world, box];
  }

  /**
   * 図形を倍率 `k` (自分の中の px あたりのテクスチャの px) で Canvas 2D に描き、Sprite をパスの範囲に置く
   * (ネイティブの `Painter::emit_figure`)。中身が変わったときだけ描き直す。
   */
  private placeFigure(frame: Frame, object: CanvasObject, pb: BoxPx, own: BoxPx, scale: number): void {
    const spec = object.figure;
    const sprite = object.sprite;
    if (spec === null || sprite === null) return;
    const pbs: [number, number] = [pb.w, pb.h];
    const segs = pxPath(spec, frame.unit, pbs);
    const b = segBounds(segs);
    if (b === null) {
      sprite.visible = false;
      return;
    }
    const pad = strokePad(spec, frame.unit, pbs) + 1 / scale;
    const [x0, y0, x1, y1] = [b[0] - pad, b[1] - pad, b[2] + pad, b[3] + pad];
    const k = Math.min(scale, MAX_TEXTURE / Math.max(x1 - x0, y1 - y0, 1e-6));
    const color = (base: number): number[] =>
      [0, 1, 2, 3].map((i) => clamp(Math.round(this.params.get(object.key, base + i) ?? 0), 0, 255));
    const raster: FigureRaster = {
      width: Math.max(Math.ceil((x1 - x0) * k), 1),
      height: Math.max(Math.ceil((y1 - y0) * k), 1),
      segs: transformSegs(segs, [-x0, -y0], k),
      fill: spec.style.fill === null ? null : { color: color(FILL_COLOR), rule: spec.style.fill },
      stroke:
        spec.style.stroke === null
          ? null
          : {
              color: color(STROKE_COLOR),
              width: lengthPx(spec.style.stroke, frame.unit, pbs) * k,
              cap: spec.style.cap,
              join: spec.style.join,
              miterLimit: spec.style.miterLimit,
            },
    };
    const key = rasterKey(raster);
    let view = object.figureView;
    if (view === null) {
      view = { canvas: document.createElement("canvas"), texture: null, key: "" };
      object.figureView = view;
    }
    if (view.key !== key) {
      rasterize(raster, view.canvas);
      view.texture?.destroy(true);
      view.texture = Texture.from(view.canvas);
      view.key = key;
      sprite.texture = view.texture;
    }
    // パスは箱の中心が原点なので、自分の中の座標では箱の中心からずらす。
    sprite.position.set(own.cx + (x0 + x1) / 2, own.cy + (y0 + y1) / 2);
    sprite.scale.set((x1 - x0) / raster.width, (y1 - y0) / raster.height);
    sprite.visible = true;
  }

  /**
   * パーティクルの uniform と粒の絵をこのフレームのものにする (ネイティブの `emit_particles`)。粒の位置は発生源の中の px で、
   * 発生源の変換は PixiJS の行列が掛ける。粒の元が楕円の図形なら粒の形を shader で計算し、そうでなければ元の姿を
   * テクスチャに描く。`m` は発生源の canvas の上の変換。
   */
  private updateParticles(
    frame: Frame,
    object: CanvasObject,
    m: Projective,
    alpha: number,
    blend: number,
    renderer: Renderer | null,
  ): void {
    const spec = object.particles;
    if (spec === null) return;
    spec.mesh.visible = false;
    const source = this.objects.get(spec.source);
    if (source === undefined || this.visiting.has(source.id) || !(spec.interval > 0) || !(spec.lifetime > 0)) return;
    const [sworld, spb] = this.placementOf(frame, source.id, object.surface);
    const sbox = frame.ownBox(source.canvasId, source.id, spb, false);
    if (sbox === null || !(sbox.w > 0) || !(sbox.h > 0)) return;
    const unit = frame.unit;
    const hPx = spec.height * unit[1];
    const k = hPx / sbox.h;
    const sourceAlpha = clamp(frame.v(source.id, Param.Alpha, false), 0, 255) / 255;
    const analytic =
      source.figure !== null &&
      source.figure.ellipse &&
      source.figure.style.fill !== null &&
      source.figure.style.stroke === null &&
      source.effects.length === 0 &&
      source.mask === null;
    let quad: [number, number];
    let mode = 0;
    let tint: number[];
    if (analytic) {
      const c = (i: number): number => clamp(this.params.get(source.key, FILL_COLOR + i) ?? 0, 0, 255) / 255;
      quad = [sbox.w * k, sbox.h * k];
      mode = 1;
      tint = [c(0), c(1), c(2), c(3) * sourceAlpha];
    } else {
      if (renderer === null) return;
      // 元をその場で射影し直してから (参照は場面の木に無いので、ここでしか射影されない)、姿をテクスチャに描く。
      this.visiting.add(object.id);
      this.project(frame, source.id, spb, sworld, renderer);
      const scale = Math.max(magnitudeOver(m, { x0: -1, y0: -1, x1: 1, y1: 1 }), 1e-6);
      const attached = source.content.parent === source.node;
      const layer = this.renderLayer(frame, source, spb, sbox, Math.max(k * scale, 1e-3), renderer, source.sourceTargets);
      // 元が場面に描かれている (テクスチャを使わない) なら、中身を戻す。
      if (attached) source.node.addChildAt(source.content, 0);
      this.visiting.delete(object.id);
      if (layer === null) return;
      spec.shader.resources.uTexture = layer.texture.source;
      quad = [((layer.region.x1 - layer.region.x0) * k), ((layer.region.y1 - layer.region.y0) * k)];
      tint = [1, 1, 1, sourceAlpha];
    }
    const count = clamp(Math.ceil(spec.lifetime / spec.interval), 1, MAX_PARTICLES);
    if (count !== spec.count) {
      const old = spec.mesh.geometry;
      spec.mesh.geometry = particleGeometry(count);
      old.destroy(true);
      spec.count = count;
    }
    const cycle = count * spec.interval;
    const t = Math.max(this.now - spec.created, 0);
    const generation = Math.floor(t / cycle);
    const phase = t - generation * cycle;
    const params = Array.from({ length: 16 }, (_, i) => this.params.get(object.key, PARTICLE_PARAMS + i) ?? 0);
    const u = spec.uniforms.uniforms;
    u.uM1 = new Float32Array([0, 0, unit[0], unit[1]]);
    u.uE0 = new Float32Array([spec.interval, spec.lifetime, count, spec.emitFor]);
    u.uE1 = new Float32Array([phase, generation, quad[0], quad[1]]);
    u.uE2 = new Float32Array([alpha, mode, 0, 0]);
    u.uE3 = new Float32Array(tint);
    u.uSlots = slotArray(spec.program.slotValues(t, params));
    spec.mesh.blendMode = blendName(blend);
    spec.mesh.visible = true;
  }

  /** Sprite (文字なら Text) を自分の箱に合わせる。 */
  private placeSprite(object: CanvasObject, own: BoxPx): void {
    if (object.text !== null) {
      object.text.node.position.set(own.cx, own.cy);
      return;
    }
    const sprite = object.sprite;
    if (sprite === null) return;
    const tw = sprite.texture.width;
    const th = sprite.texture.height;
    if (tw <= 0 || th <= 0) return;
    sprite.position.set(own.cx, own.cy);
    sprite.scale.set(own.w / tw, own.h / th);
  }

  /** テクスチャに描いてから合成するか (ネイティブの `Painter::needs_layer`)。 */
  private needsLayer(object: CanvasObject, alpha: number): boolean {
    if (object.effects.length > 0 || object.mask !== null || object.blend >= 4) return true;
    // ふちのぼかしはテクスチャに掛ける。
    if (object.figure !== null) return object.figure.style.softness.value > 0;
    if (object.kind !== "group") return false;
    return object.blend !== 0 || object.clip || alpha < 1 || (this.groupScreens.get(object.id)?.frozen ?? null) !== null;
  }

  /** テクスチャに描くのをやめ、中身を `node` に戻す。 */
  private onscreen(object: CanvasObject): void {
    if (object.display !== null) object.display.visible = false;
    if (object.quad !== null) object.quad.mesh.visible = false;
    if (object.content.parent !== object.node) object.node.addChildAt(object.content, 0);
  }

  /**
   * テクスチャに描いてから合成する (ネイティブの `Painter::draw_offscreen`)。`m` は自分の変換まで含めた、
   * canvas の上の変換。`projective` が null でなければ、親の中への変換 (射影) で貼る (`node` の変換は単位行列にしてある)。
   */
  private offscreen(
    frame: Frame,
    object: CanvasObject,
    pb: BoxPx,
    own: BoxPx,
    m: Projective,
    alpha: number,
    renderer: Renderer,
    projective: Projective | null,
  ): void {
    // 射影なら場所で拡大率が違うので、箱の角で一番大きいものに合わせる (近い側がぼけないように)。
    const s = Math.max(magnitudeOver(m, boxBounds(own)), 1e-6);
    const layer = this.renderLayer(frame, object, pb, own, s, renderer, object.targets, m);
    if (layer === null) {
      object.node.visible = false;
      return;
    }
    const { texture: current, region } = layer;
    if (projective !== null) {
      // 親の中への変換が射影: 四角形で貼る (`node` の変換は単位行列)。
      if (object.display !== null) object.display.visible = false;
      object.quad ??= new ProjectiveQuad();
      const quad = object.quad;
      if (quad.mesh.parent !== object.node) object.node.addChild(quad.mesh);
      quad.set(current, region, projective, alpha);
      quad.mesh.visible = true;
      quad.mesh.blendMode = blendName(object.blend);
      return;
    }
    if (object.quad !== null) object.quad.mesh.visible = false;
    let display = object.display;
    if (display === null) {
      display = new Sprite();
      object.display = display;
    }
    if (display.parent !== object.node) object.node.addChild(display);
    display.texture = current;
    display.visible = true;
    display.position.set(region.x0, region.y0);
    display.scale.set(1 / layer.s);
    display.alpha = alpha;
    display.blendMode = blendName(object.blend);
  }

  /**
   * 物体の姿 (自分の中の座標。自分の位置・回転・不透明度は掛けない。効果・マスクは掛ける) を、倍率 `s` でテクスチャに描く
   * (ネイティブの `Painter::render_layer`)。テクスチャは `pool` から使い回す。`m` は物体の canvas の上の変換
   * (物体を元にしたマスクの元を、描かれた位置へ持ってくるのに使う。省くと物体の今の変換を求める)。
   * `region` はテクスチャの範囲 (物体の中の px)。描くものが無ければ null。中身の Container は `node` から外れたままになる
   * (`node` に置き直すのは呼んだ側。テクスチャを表示に使うなら置き直さない)。
   */
  private renderLayer(
    frame: Frame,
    object: CanvasObject,
    pb: BoxPx,
    own: BoxPx,
    s0: number,
    renderer: Renderer,
    pool: RenderTexture[],
    m?: Projective,
  ): { texture: RenderTexture; region: Bounds; s: number } | null {
    // マスクの画像が読めるまでは描かない (中身が一瞬だけ全部見えないように)。
    const mask = object.mask === null ? undefined : this.objects.get(object.mask);
    if (mask !== undefined && mask.hasImage && mask.natural === null) return null;
    if (object.content.parent === object.node) object.node.removeChild(object.content);
    const screen = object.kind === "group" ? this.groupScreens.get(object.id) : undefined;
    const captured = screen?.frozen ?? null;
    const running = screen?.running ?? null;
    const pad = this.blurPadding(object, frame.unit, pb);
    let s = Math.max(s0, 1e-6);
    let region = this.contentRegion(object, own, captured, running !== null || captured === null);
    region = { x0: region.x0 - pad[0], y0: region.y0 - pad[1], x1: region.x1 + pad[0], y1: region.y1 + pad[1] };
    const longest = Math.max(region.x1 - region.x0, region.y1 - region.y0) * s;
    if (!(longest > 0)) return null;
    if (longest > MAX_TEXTURE) s *= MAX_TEXTURE / longest;
    const w = Math.max(Math.ceil((region.x1 - region.x0) * s), 1);
    const h = Math.max(Math.ceil((region.y1 - region.y0) * s), 1);
    const toTexture = new Matrix(s, 0, 0, s, -region.x0 * s, -region.y0 * s);
    let pass = 0;
    const target = (): RenderTexture => this.target(pool, pass++, w, h);

    let current: RenderTexture;
    if (captured !== null && running === null) {
      // 写し取ってまだ発火していない間は、前の中身だけを見せる。
      current = this.drawCaptured(renderer, captured, toTexture, target());
    } else {
      current = target();
      this.draw(renderer, object.content, current, toTexture);
      if (captured !== null && running !== null) {
        const old = this.drawCaptured(renderer, captured, toTexture, target());
        const mixed = target();
        const sprite = this.passSprite;
        sprite.texture = current;
        this.passes.transition ??= new TransitionFilter();
        this.passes.transition.set(
          {
            old,
            kind: running.spec.kind === 2 && running.spec.rule === null ? 0 : running.spec.kind,
            param: running.spec.param,
            rule: running.spec.rule,
            progress: progressOf(running, this.now),
          },
          sprite,
        );
        this.runFilter(renderer, current, this.passes.transition, mixed);
        current = mixed;
      }
    }
    // 図形のふちのぼかし (効果より先に掛ける)。
    if (object.figure !== null) {
      const sigma = lengthPx(object.figure.style.softness, frame.unit, [pb.w, pb.h]) * s;
      current = this.blur(renderer, current, [sigma, sigma], target);
    }
    const boxed = [own.cx * s - region.x0 * s, own.cy * s - region.y0 * s, own.w * s, own.h * s];
    current = this.applyEffects(renderer, object, current, s, [-region.x0 * s, -region.y0 * s], boxed, target, frame.unit);
    if (mask !== undefined) {
      const maskTexture = target();
      let mode = 0;
      let key: { color: number[]; ranges: number[] } | null = null;
      if (mask.nodeMask !== null) {
        // 元を、描かれた位置のまま、物体の中の座標へ持ってくる (物体の canvas の上の変換の逆を掛ける)。
        const nm = mask.nodeMask;
        const source = this.objects.get(nm.source);
        mode = nm.mode === 2 ? 3 : nm.mode;
        key = nm.key;
        if (source !== undefined && !this.visiting.has(source.id)) {
          this.drawSourceInto(frame, object, source, m, own, toTexture, maskTexture, renderer);
        } else {
          renderer.render({ container: new Container(), target: maskTexture, clear: true });
        }
      } else {
        const mb = frame.ownBox(object.canvasId, mask.id, own, false);
        if (mb !== null) {
          this.placeSprite(mask, mb);
          // マスクの親はグループでないので perspective は無く、変換はいつもアフィン。
          const ml = toAffine(frame.local(mask.id, own)) ?? { a: 1, b: 0, c: 0, d: 1, tx: 0, ty: 0 };
          mask.node.setFromMatrix(new Matrix(ml.a, ml.c, ml.b, ml.d, ml.tx, ml.ty));
          if (mask.content.parent !== mask.node) mask.node.addChild(mask.content);
          this.draw(renderer, mask.node, maskTexture, toTexture);
        }
        mode = mask.maskKind === MaskKind.Alpha ? 0 : mask.maskKind === MaskKind.Luminance ? 1 : 2;
      }
      const dst = target();
      this.passes.mask ??= new MaskPass();
      this.passSprite.texture = current;
      this.passes.mask.set(
        maskTexture,
        mode,
        mask.invert,
        mask.nodeMask === null ? frame.v(mask.id, Param.MaskProgress, false) : 0,
        mask.nodeMask === null ? frame.v(mask.id, Param.MaskVague, false) : 0,
        this.passSprite,
        key,
      );
      this.runFilter(renderer, current, this.passes.mask, dst);
      current = dst;
    }
    return { texture: current, region, s };
  }

  /**
   * 物体を元にしたマスクの元 `source` を、描かれた位置と姿のまま、物体 `object` の中の座標で `target` に描く。
   * `m` は物体の canvas の上の変換 (省くと求める)、`toTexture` は物体の中の座標からテクスチャの px への変換。
   */
  private drawSourceInto(
    frame: Frame,
    object: CanvasObject,
    source: CanvasObject,
    m: Projective | undefined,
    own: BoxPx,
    toTexture: Matrix,
    target: RenderTexture,
    renderer: Renderer,
  ): void {
    const surface = object.surface;
    let world = m;
    if (world === undefined) {
      const [parent, pb] = this.placementOf(frame, object.id, surface);
      world = projMultiply(parent, frame.local(object.id, pb));
    }
    const back = projInverse(world);
    const [sworld, spb] = this.placementOf(frame, source.id, surface);
    if (back === null) {
      renderer.render({ container: new Container(), target, clear: true });
      return;
    }
    // 元をその場で射影し直す (参照は場面の木に無いので、ここでしか射影されない)。
    this.visiting.add(object.id);
    this.project(frame, source.id, spb, sworld, renderer);
    this.visiting.delete(object.id);
    const rel = projMultiply(back, sworld);
    const a = toAffine(rel) ?? linearize(rel);
    const t = toTexture.clone().append(new Matrix(a.a, a.c, a.b, a.d, a.tx, a.ty));
    void own;
    const parent = source.node.parent;
    const index = parent?.getChildIndex(source.node) ?? -1;
    const visible = source.node.visible;
    source.node.visible = clamp(frame.v(source.id, Param.Alpha, false), 0, 255) > 0;
    this.draw(renderer, source.node, target, t);
    source.node.visible = visible;
    if (parent !== null && index >= 0) parent.addChildAt(source.node, Math.min(index, parent.children.length));
  }

  /** テクスチャに横・縦の標準偏差 (テクスチャの px) のガウスぼかしを掛ける。 */
  private blur(renderer: Renderer, input: RenderTexture, sigma: [number, number], target: () => RenderTexture): RenderTexture {
    let current = input;
    for (const [i, dir] of [[1, 0], [0, 1]].entries()) {
      if (sigma[i] < 0.05) continue;
      this.passes.blur ??= new BlurPass();
      this.passes.blur.set(dir[0], dir[1], sigma[i]);
      const dst = target();
      this.runFilter(renderer, current, this.passes.blur, dst);
      current = dst;
    }
    return current;
  }

  /** テクスチャに描く範囲 [物体の中の px] (箱、overflow が visible なら中身の実際の範囲と前の中身も合わせる)。 */
  private contentRegion(object: CanvasObject, own: BoxPx, captured: Captured | null, live: boolean): Bounds {
    let region = boxBounds(own);
    if (object.clip) return region;
    if (live && object.kind === "group") {
      const b = object.content.getLocalBounds();
      if (b.maxX > b.minX && b.maxY > b.minY) region = union(region, { x0: b.minX, y0: b.minY, x1: b.maxX, y1: b.maxY });
    }
    if (captured !== null) region = union(region, captured.region);
    return region;
  }

  /** 写し取った前の中身を、今の範囲のテクスチャに描く。 */
  private drawCaptured(renderer: Renderer, captured: Captured, toTexture: Matrix, target: RenderTexture): RenderTexture {
    const sprite = this.capturedSprite;
    sprite.texture = captured.texture;
    sprite.position.set(captured.region.x0, captured.region.y0);
    sprite.scale.set(1 / captured.scale);
    this.draw(renderer, sprite, target, toTexture);
    return target;
  }

  /**
   * `container` を `transform` を掛けて `target` に描く (先に消す)。
   *
   * PixiJS は `render` に渡した container を render group にし、`transform` をその container 自身の変換の代わりにする
   * (Sprite の位置・拡大率が消え、render group のまま残る)。なので入れ物 `holder` に入れて描き、終わったら外す。
   * `container` は今の親から外れるので、親に戻すのは呼んだ側の仕事。
   */
  private draw(renderer: Renderer, container: Container, target: RenderTexture, transform: Matrix): void {
    this.holder.addChild(container);
    renderer.render({ container: this.holder, target, clear: true, transform });
    this.holder.removeChild(container);
  }

  /** グループの中身を今の解像度でテクスチャに写し取る (グループの転換の前の中身)。 */
  private captureGroup(group: CanvasObject): Captured | null {
    const surface = group.surface;
    const renderer = surface.renderer;
    if (renderer === null) return null;
    this.layout(surface);
    const frame = this.frame(surface);
    const root: BoxPx = { cx: 0, cy: 0, w: surface.width, h: surface.height };
    const pb = frame.parentBox(group.canvasId, group.id, root);
    const own = frame.ownBox(group.canvasId, group.id, pb, false);
    if (own === null) return null;
    // 世界の拡大率 (親までの変換と自分の変換) を求める。
    let world: Projective = PROJECTIVE_IDENTITY;
    const chain: number[] = [];
    for (let at: number | null = group.id; at !== null; at = this.objects.get(at)?.parentId ?? null) chain.push(at);
    let box = root;
    for (const id of chain.reverse()) {
      world = projMultiply(world, frame.local(id, box));
      box = frame.ownBox(group.canvasId, id, box, false) ?? box;
    }
    const s = Math.max(magnitudeOver(world, boxBounds(own)), 1e-6);
    const region = this.contentRegion(group, own, null, true);
    const w = Math.max(Math.ceil((region.x1 - region.x0) * s), 1);
    const h = Math.max(Math.ceil((region.y1 - region.y0) * s), 1);
    const texture = RenderTexture.create({ width: w, height: h });
    const attached = group.content.parent === group.node;
    this.draw(renderer, group.content, texture, new Matrix(s, 0, 0, s, -region.x0 * s, -region.y0 * s));
    if (attached) group.node.addChildAt(group.content, 0);
    return { texture, region, scale: s };
  }

  /** ぼかし・メッシュ・破片が外へ広がる幅 [物体の中の px] (横, 縦)。 */
  private blurPadding(object: CanvasObject, unit: [number, number], pb: BoxPx): [number, number] {
    let x = 0;
    let y = 0;
    if (object.figure !== null) {
      const soft = Math.max(lengthPx(object.figure.style.softness, unit, [pb.w, pb.h]), 0) * BLUR_EXTENT;
      x = soft;
      y = soft;
    }
    for (const e of object.effects) {
      const effect = this.effects.get(e);
      if (effect?.kind === EffectKind.Blur) {
        x += Math.max(this.params.get(key(e), 0) ?? 0, 0) * unit[0] * BLUR_EXTENT;
        y += Math.max(this.params.get(key(e), 1) ?? 0, 0) * unit[1] * BLUR_EXTENT;
      }
      // メッシュ・破片は物体の外へ動かせるので、決めた幅だけ外も描く。
      if (effect?.shape !== undefined) {
        x += Math.max(effect.shape.margin[0], 0) * unit[0];
        y += Math.max(effect.shape.margin[1], 0) * unit[1];
      }
    }
    return [x, y];
  }

  /** 効果を順に掛け、最後のテクスチャを返す。続いた色の効果は 1 つの行列にまとめる。 */
  private applyEffects(
    renderer: Renderer,
    object: CanvasObject,
    input: RenderTexture,
    s: number,
    origin: [number, number],
    boxed: readonly number[],
    target: () => RenderTexture,
    unit: [number, number],
  ): RenderTexture {
    let current = input;
    let pending: number[] | null = null;
    const flush = (): void => {
      if (pending !== null && !isIdentity(pending)) {
        this.passes.matrix ??= new ColorMatrixPass();
        this.passes.matrix.set(pending);
        const dst = target();
        this.runFilter(renderer, current, this.passes.matrix, dst);
        current = dst;
      }
      pending = null;
    };
    for (const e of object.effects) {
      const effect = this.effects.get(e);
      if (effect === undefined) continue;
      const params = Array.from({ length: paramCount(effect.kind) }, (_, p) => this.params.get(key(e), p) ?? 0);
      const m = colorMatrix(effect.kind, params);
      if (m !== null) {
        pending = pending === null ? m : compose(m, pending);
        continue;
      }
      flush();
      if (effect.kind === EffectKind.Blur) {
        for (const [i, dir] of [[1, 0], [0, 1]].entries()) {
          const sigma = Math.max(params[i], 0) * unit[i] * s;
          if (sigma < 0.05) continue;
          this.passes.blur ??= new BlurPass();
          this.passes.blur.set(dir[0], dir[1], sigma);
          const dst = target();
          this.runFilter(renderer, current, this.passes.blur, dst);
          current = dst;
        }
      } else if (effect.kind === EffectKind.Shader && effect.program !== undefined) {
        const program = effect.program;
        let pass = this.programPasses.get(program.glsl);
        if (pass === undefined) {
          pass = new ProgramPass(program.glsl);
          this.programPasses.set(program.glsl, pass);
        }
        pass.set(boxed, program.slotValues(this.now - effect.created, params));
        const dst = target();
        this.runFilter(renderer, current, pass, dst);
        current = dst;
      } else if ((effect.kind === EffectKind.Mesh || effect.kind === EffectKind.Shatter) && effect.program !== undefined) {
        const dst = target();
        if (this.drawGeometry(renderer, effect, current, dst, boxed, params)) current = dst;
      } else if (effect.kind === EffectKind.Mosaic) {
        const bw = Math.max(params[0], 0) * unit[0] * s;
        const bh = Math.max(params[1], 0) * unit[1] * s;
        if (bw >= 1 || bh >= 1) {
          this.passes.mosaic ??= new MosaicPass();
          this.passes.mosaic.set(Math.max(bw, 1), Math.max(bh, 1), origin[0], origin[1]);
          const dst = target();
          this.runFilter(renderer, current, this.passes.mosaic, dst);
          current = dst;
        }
      }
    }
    flush();
    return current;
  }

  /**
   * メッシュ・破片の効果を掛ける (`input` を頂点の式で動かした三角形に貼って `output` に描く)。描かなければ false。
   * `boxed` はテクスチャのピクセルでの物体の箱 (中心と大きさ)。
   */
  private drawGeometry(
    renderer: Renderer,
    effect: Effect,
    input: RenderTexture,
    output: RenderTexture,
    boxed: readonly number[],
    params: readonly number[],
  ): boolean {
    const program = effect.program;
    const shape = effect.shape;
    if (program === undefined || shape === undefined) return false;
    let geometry: Geometry | null;
    let cols = 0;
    let rows = 0;
    if (shape.kind === "mesh") {
      cols = gridCells(shape.cols, boxed[2]);
      rows = gridCells(shape.rows, boxed[3]);
      const k = `${cols}x${rows}`;
      geometry = this.grids.get(k) ?? null;
      if (geometry === null) {
        geometry = gridGeometry(cols, rows);
        this.grids.set(k, geometry);
      }
    } else {
      geometry = shape.geometry;
    }
    let entry = this.geometryShaders.get(program.glsl);
    if (entry === undefined) {
      const uniforms = new UniformGroup({
        uBox: { value: new Float32Array(4), type: "vec4<f32>" },
        uDst: { value: new Float32Array(4), type: "vec4<f32>" },
        uSlots: { value: new Float32Array(MAX_SLOTS), type: "vec4<f32>", size: 16 },
      });
      const shader = new Shader({
        glProgram: GlProgram.from({ vertex: program.glsl, fragment: GEOMETRY_FRAGMENT, name: `biwa-${program.kind}` }),
        resources: { uTexture: Texture.EMPTY.source, geometryUniforms: uniforms },
      });
      entry = { shader, uniforms };
      this.geometryShaders.set(program.glsl, entry);
    }
    const u = entry.uniforms.uniforms;
    u.uBox = new Float32Array(boxed);
    u.uDst = new Float32Array([output.width, output.height, cols, rows]);
    u.uSlots = slotArray(program.slotValues(this.now - effect.created, params));
    entry.shader.resources.uTexture = input.source;
    if (geometry === null) {
      // 三角形が無い (決めた多角形がまだ無い) なら何も見えない。
      renderer.render({ container: new Container(), target: output, clear: true });
      return true;
    }
    let mesh = this.geometryMesh;
    if (mesh === null) {
      mesh = new Mesh({ geometry, shader: entry.shader });
      this.geometryMesh = mesh;
    } else {
      mesh.geometry = geometry;
      mesh.shader = entry.shader;
    }
    renderer.render({ container: mesh, target: output, clear: true });
    // 描いたテクスチャは後で作り直す (捨てる) ことがあるので、shader に結んだままにしない。
    entry.shader.resources.uTexture = Texture.EMPTY.source;
    return true;
  }

  /** テクスチャ `input` にフィルタを掛けて `output` (同じ大きさ) に描く。 */
  private runFilter(
    renderer: Renderer,
    input: Texture,
    filter: ColorMatrixPass | BlurPass | MosaicPass | MaskPass | TransitionFilter | ProgramPass,
    output: RenderTexture,
  ): void {
    const sprite = this.passSprite;
    sprite.texture = input;
    sprite.position.set(0, 0);
    sprite.scale.set(1);
    sprite.filters = [filter];
    renderer.render({ container: sprite, target: output, clear: true });
    sprite.filters = [];
  }

  /** `pool` の `index` 番目の段の RenderTexture (大きさが違えば作り直す)。 */
  private target(pool: RenderTexture[], index: number, w: number, h: number): RenderTexture {
    const found = pool[index];
    if (found !== undefined && found.width === w && found.height === h) return found;
    found?.destroy(true);
    const texture = RenderTexture.create({ width: w, height: h });
    pool[index] = texture;
    return texture;
  }

  /** 中身ごと消す。 */
  private destroy(object: CanvasObject): void {
    for (const child of [...this.objects.values()]) {
      if (child.parentId === object.id) this.destroy(child);
    }
    this.forget(object);
    if (!object.node.destroyed) {
      object.node.removeFromParent();
      const particles = object.particles?.mesh.geometry;
      object.content.destroy();
      particles?.destroy(true);
      object.display?.destroy();
      object.quad?.destroy();
      object.node.destroy();
    }
  }

  private forget(object: CanvasObject): void {
    object.alive = false;
    for (const e of object.effects) {
      const shape = this.effects.get(e)?.shape;
      if (shape?.kind === "shatter") shape.geometry?.destroy(true);
      this.effects.delete(e);
      this.params.remove(key(e));
    }
    if (object.parentId !== null) {
      const parent = this.objects.get(object.parentId);
      if (parent !== undefined && parent.mask === object.id) parent.mask = null;
    }
    object.quad?.release();
    if (object.video !== null) {
      const { element, source } = object.video;
      element.pause();
      element.removeAttribute("src");
      element.load();
      source.destroy();
      object.video = null;
    }
    for (const t of [...object.targets, ...object.sourceTargets]) t.destroy(true);
    object.targets.length = 0;
    object.sourceTargets.length = 0;
    if (object.figureView !== null) {
      object.figureView.texture?.destroy(true);
      object.figureView = null;
    }
    // この物体を元にしたマスクは外れる (物体は全部見えるようになる)。
    for (const other of [...this.objects.values()]) {
      if (other.nodeMask?.source === object.id && other.alive) this.destroy(other);
    }
    const screen = this.groupScreens.get(object.id);
    if (screen !== undefined) {
      this.endGroupTransition(screen);
      this.groupScreens.delete(object.id);
    }
    this.params.remove(object.key);
    this.objects.delete(object.id);
  }
}

function progressOf(r: Running, now: number): number {
  return r.spec.duration > 0 ? clamp((now - r.startAt) / r.spec.duration, 0, 1) : 1;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

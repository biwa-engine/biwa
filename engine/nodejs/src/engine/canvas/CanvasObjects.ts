import { Assets, Container, Matrix, RenderTexture, Sprite, Texture, type BLEND_MODES, type Renderer } from "pixi.js";
import { resolveAssetUrl } from "../api/assets";
import { Animations, Composite } from "./Animations";
import { Expr, type Instr } from "./expr";
import type { CanvasSurface, CanvasSurfaces, TransitionView } from "./CanvasSurfaces";
import { ADVANCED_BLENDS } from "./AdvancedBlends";
import { BlurPass, ColorMatrixPass, MaskPass, MosaicPass } from "./EffectFilters";
import { TransitionFilter } from "./TransitionFilter";
import { PixelProgram, ProgramPass } from "./shadergen";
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
  boxBounds,
  magnitude,
  multiply,
  union,
  type Affine,
  type Bounds,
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
 * canvas に置かれたもの 1 つ (画像・単色の面・グループ・マスク)。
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
  /** テクスチャに描く段ごとの RenderTexture (使い回す)。 */
  readonly targets: RenderTexture[] = [];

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
  /** ピクセルの式 (`EffectKind.Shader` だけ)。 */
  program?: PixelProgram;
  /** 足した時刻 [ms] (ピクセルの式の `time` の起点)。 */
  created: number;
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
 * canvas オブジェクト・効果・マスク・アニメーション・転換の管理 (ABI 13)。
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

  private readonly values: GeoValues = {
    value: (id, p) => this.params.get(key(id), p) ?? 0,
    base: (id, p) => this.params.base(key(id), p) ?? 0,
  };

  constructor(surfaces: CanvasSurfaces) {
    this.surfaces = surfaces;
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
    if (target.kind === "mask") {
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
      if (kind !== "mask" && found.kind !== "group") {
        console.error(`[biwa] canvas object ${parentId} is not a group`);
        return null;
      }
      parent = found;
    }
    let content: Container;
    if (init.sprite !== null) {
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
    this.objects.set(id, object);
    // マスクは描かない (テクスチャに描くときだけ使う)。
    if (kind !== "mask") {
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
    if (!Number.isInteger(param) || param < 0 || param >= PARAM_COUNT) return `unknown canvas param: ${param}`;
    if ((param === Param.MaskProgress || param === Param.MaskVague) && object.kind !== "mask") {
      return `canvas object ${id} is not a mask (param ${param} belongs to masks)`;
    }
    return null;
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
    if (object.kind === "mask") {
      console.error(`[biwa] canvas object ${objectId} is a mask and cannot have effects`);
      return;
    }
    object.effects.push(id);
    this.effects.set(id, { object: objectId, kind, created: this.now });
    initialParams(kind, given).forEach((v, p) => this.params.define(key(id), p, v));
  }

  /** ピクセルの式の効果を足す。`expr` は色の式 (根が色にまとめる命令) で、ここで使い切る。 */
  createShaderEffect(id: number, objectId: number, expr: number): void {
    const instrs = this.expressions.get(expr);
    this.expressions.delete(expr);
    if (instrs === undefined) {
      console.error(`[biwa] no such expression: ${expr}`);
      return;
    }
    const program = PixelProgram.build(instrs);
    if (typeof program === "string") {
      console.error(`[biwa] ${program}`);
      return;
    }
    this.createEffect(id, objectId, EffectKind.Shader, [0, 0, 0, 0]);
    const effect = this.effects.get(id);
    if (effect !== undefined) effect.program = program;
  }

  /** 効果を外す。 */
  deleteEffect(id: number): void {
    const effect = this.effects.get(id);
    if (effect === undefined) {
      console.error(`[biwa] no such canvas effect: ${id}`);
      return;
    }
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
    for (const canvasId of canvasIds) {
      this.resolveSizes(surface, canvasId);
      const frame = this.frame(surface);
      const root: BoxPx = { cx: 0, cy: 0, w: width, h: height };
      const world: Affine = { a: 1, b: 0, c: 0, d: 1, tx: 0, ty: 0 };
      for (const child of frame.children(canvasId, null)) this.project(frame, child.id, root, world, surface.renderer);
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

  /** 物体 1 つを射影する。`pb` は親の箱、`world` は親の中の座標から canvas の座標への変換。 */
  private project(frame: Frame, id: number, pb: BoxPx, world: Affine, renderer: Renderer | null): void {
    const object = this.objects.get(id);
    if (object === undefined) return;
    const local = frame.local(id, pb);
    object.node.setFromMatrix(new Matrix(local.a, local.c, local.b, local.d, local.tx, local.ty));
    const alpha = clamp(frame.v(id, Param.Alpha, false), 0, 255) / 255;
    object.node.visible = alpha > 0;
    const own = frame.ownBox(object.canvasId, id, pb, false);
    if (own === null) {
      object.node.visible = false;
      return;
    }
    const m = multiply(world, local);
    if (object.kind === "group") {
      for (const child of frame.children(object.canvasId, id)) this.project(frame, child.id, own, m, renderer);
    } else {
      this.placeSprite(object, own);
    }
    if (this.needsLayer(object, alpha) && renderer !== null && alpha > 0) {
      object.node.alpha = 1;
      this.offscreen(frame, object, own, m, alpha, renderer);
    } else {
      this.onscreen(object);
      object.node.alpha = alpha;
      if (object.sprite !== null) object.sprite.blendMode = blendName(object.blend < 4 ? object.blend : 0);
    }
  }

  /** Sprite を自分の箱に合わせる。 */
  private placeSprite(object: CanvasObject, own: BoxPx): void {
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
    if (object.kind !== "group") return false;
    return object.blend !== 0 || object.clip || alpha < 1 || (this.groupScreens.get(object.id)?.frozen ?? null) !== null;
  }

  /** テクスチャに描くのをやめ、中身を `node` に戻す。 */
  private onscreen(object: CanvasObject): void {
    if (object.display !== null) object.display.visible = false;
    if (object.content.parent !== object.node) object.node.addChildAt(object.content, 0);
  }

  /**
   * テクスチャに描いてから合成する (ネイティブの `Painter::draw_offscreen`)。`m` は自分の変換まで含めた、
   * canvas の上の変換。テクスチャは自分の中の座標 (軸が原点、自分の回転・拡大の前) で、倍率 `s` で描く。
   */
  private offscreen(frame: Frame, object: CanvasObject, own: BoxPx, m: Affine, alpha: number, renderer: Renderer): void {
    // マスクの画像が読めるまでは描かない (中身が一瞬だけ全部見えないように)。
    const mask = object.mask === null ? undefined : this.objects.get(object.mask);
    if (mask !== undefined && mask.hasImage && mask.natural === null) {
      object.node.visible = false;
      return;
    }
    if (object.content.parent === object.node) object.node.removeChild(object.content);
    const screen = object.kind === "group" ? this.groupScreens.get(object.id) : undefined;
    const captured = screen?.frozen ?? null;
    const running = screen?.running ?? null;
    const pad = this.blurPadding(object, frame.unit);
    let s = Math.max(magnitude(m), 1e-6);
    let region = this.contentRegion(object, own, captured, running !== null || captured === null);
    region = { x0: region.x0 - pad[0], y0: region.y0 - pad[1], x1: region.x1 + pad[0], y1: region.y1 + pad[1] };
    const longest = Math.max(region.x1 - region.x0, region.y1 - region.y0) * s;
    if (!(longest > 0)) {
      object.node.visible = false;
      return;
    }
    if (longest > MAX_TEXTURE) s *= MAX_TEXTURE / longest;
    const w = Math.max(Math.ceil((region.x1 - region.x0) * s), 1);
    const h = Math.max(Math.ceil((region.y1 - region.y0) * s), 1);
    const toTexture = new Matrix(s, 0, 0, s, -region.x0 * s, -region.y0 * s);
    let pass = 0;
    const target = (): RenderTexture => this.target(object, pass++, w, h);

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
    const boxed = [own.cx * s - region.x0 * s, own.cy * s - region.y0 * s, own.w * s, own.h * s];
    current = this.applyEffects(renderer, object, current, s, [-region.x0 * s, -region.y0 * s], boxed, target, frame.unit);
    if (mask !== undefined) {
      const maskTexture = target();
      const mframe = frame;
      const mb = mframe.ownBox(object.canvasId, mask.id, own, false);
      if (mb !== null) {
        this.placeSprite(mask, mb);
        const ml = mframe.local(mask.id, own);
        mask.node.setFromMatrix(new Matrix(ml.a, ml.c, ml.b, ml.d, ml.tx, ml.ty));
        if (mask.content.parent !== mask.node) mask.node.addChild(mask.content);
        this.draw(renderer, mask.node, maskTexture, toTexture);
      }
      const dst = target();
      this.passes.mask ??= new MaskPass();
      const mode = mask.maskKind === MaskKind.Alpha ? 0 : mask.maskKind === MaskKind.Luminance ? 1 : 2;
      this.passSprite.texture = current;
      this.passes.mask.set(
        maskTexture,
        mode,
        mask.invert,
        frame.v(mask.id, Param.MaskProgress, false),
        frame.v(mask.id, Param.MaskVague, false),
        this.passSprite,
      );
      this.runFilter(renderer, current, this.passes.mask, dst);
      current = dst;
    }
    let display = object.display;
    if (display === null) {
      display = new Sprite();
      object.display = display;
    }
    if (display.parent !== object.node) object.node.addChild(display);
    display.texture = current;
    display.visible = true;
    display.position.set(region.x0, region.y0);
    display.scale.set(1 / s);
    display.alpha = alpha;
    display.blendMode = blendName(object.blend);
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
    let world: Affine = { a: 1, b: 0, c: 0, d: 1, tx: 0, ty: 0 };
    const chain: number[] = [];
    for (let at: number | null = group.id; at !== null; at = this.objects.get(at)?.parentId ?? null) chain.push(at);
    let box = root;
    for (const id of chain.reverse()) {
      world = multiply(world, frame.local(id, box));
      box = frame.ownBox(group.canvasId, id, box, false) ?? box;
    }
    const s = Math.max(magnitude(world), 1e-6);
    const region = this.contentRegion(group, own, null, true);
    const w = Math.max(Math.ceil((region.x1 - region.x0) * s), 1);
    const h = Math.max(Math.ceil((region.y1 - region.y0) * s), 1);
    const texture = RenderTexture.create({ width: w, height: h });
    const attached = group.content.parent === group.node;
    this.draw(renderer, group.content, texture, new Matrix(s, 0, 0, s, -region.x0 * s, -region.y0 * s));
    if (attached) group.node.addChildAt(group.content, 0);
    return { texture, region, scale: s };
  }

  /** ぼかしが外へ広がる幅 [物体の中の px] (横, 縦)。 */
  private blurPadding(object: CanvasObject, unit: [number, number]): [number, number] {
    let x = 0;
    let y = 0;
    for (const e of object.effects) {
      if (this.effects.get(e)?.kind !== EffectKind.Blur) continue;
      x += Math.max(this.params.get(key(e), 0) ?? 0, 0) * unit[0] * BLUR_EXTENT;
      y += Math.max(this.params.get(key(e), 1) ?? 0, 0) * unit[1] * BLUR_EXTENT;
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

  /** 物体の `index` 番目の段の RenderTexture (大きさが違えば作り直す)。 */
  private target(object: CanvasObject, index: number, w: number, h: number): RenderTexture {
    const found = object.targets[index];
    if (found !== undefined && found.width === w && found.height === h) return found;
    found?.destroy(true);
    const texture = RenderTexture.create({ width: w, height: h });
    object.targets[index] = texture;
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
      object.content.destroy();
      object.display?.destroy();
      object.node.destroy();
    }
  }

  private forget(object: CanvasObject): void {
    object.alive = false;
    for (const e of object.effects) {
      this.effects.delete(e);
      this.params.remove(key(e));
    }
    if (object.parentId !== null) {
      const parent = this.objects.get(object.parentId);
      if (parent !== undefined && parent.mask === object.id) parent.mask = null;
    }
    for (const t of object.targets) t.destroy(true);
    object.targets.length = 0;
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

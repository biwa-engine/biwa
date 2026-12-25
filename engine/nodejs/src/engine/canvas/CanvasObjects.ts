import { Assets, Container, Sprite, Texture, type BLEND_MODES } from "pixi.js";
import { resolveAssetUrl } from "../api/assets";
import { Animations } from "./Animations";
import { Expr, type Instr } from "./expr";
import type { CanvasSurface, CanvasSurfaces, TransitionView } from "./CanvasSurfaces";

/**
 * アニメーションできるパラメータ。値はオブジェクトの状態の添字でもある
 * (ネイティブの `crates/core/src/canvas.rs` の `Param` と同じ番号)。
 */
export const Param = {
  /** 位置の x。canvas の中央 (グループの中ではグループの位置) が原点で右が正。canvas の範囲が -50..50 の単位。 */
  X: 0,
  /** 位置の y。**上が正**。 */
  Y: 1,
  /** 幅。100 が canvas の幅。負なら「指定しない」(`resolveAutoSize`)。グループでは使わない。 */
  W: 2,
  /** 高さ。100 が canvas の高さ。 */
  H: 3,
  /** 不透明度。0 (透明) 〜 255 (不透明)。 */
  Alpha: 4,
  /** 回転 [度]。正は反時計回り。軸は anchor。 */
  Theta: 5,
  /** 軸 (anchor) の x。オブジェクトの中の位置で、中央が 0・左端が -50・右端が 50。位置 (x, y) はこの点を指す。 */
  AnchorX: 6,
  /** 軸の y。中央が 0・下端が -50・上端が 50。 */
  AnchorY: 7,
  /** 拡大率 (1 が等倍)。軸のまわりに掛ける。 */
  ScaleX: 8,
  ScaleY: 9,
} as const;

const PARAM_COUNT = 10;

/** 合成方法の番号 (`sys_canvas_object_set_blend`)。 */
const BLENDS: readonly BLEND_MODES[] = ["normal", "add", "multiply", "screen"];

/** 転換のかかり方の番号 (`sys_canvas_transition_add`)。 */
const TRANSITION_KINDS = 3;

type Kind = "image" | "color" | "group";

/**
 * canvas に置かれたもの 1 つ (画像・単色の面・グループ)。
 *
 * biwa 側のパラメータを正とし、PixiJS へは毎フレーム射影する。座標系も単位も両者で違うためである。
 * x / y / w / h は canvas の範囲が -50..50 の単位で持ち、射影のときに描画先の今の大きさで px に直す。
 */
class CanvasObject {
  readonly id: number;
  readonly kind: Kind;
  readonly canvasId: number;
  readonly surface: CanvasSurface;
  readonly parent: CanvasObject | null;
  readonly node: Container;
  /** 消えたら false (読み込みの完了が後から来ても触らない)。 */
  alive = true;
  /** テクスチャの元のサイズ [px]。画像は読み込みが終わるまで null。 */
  natural: { w: number; h: number } | null = null;
  /** 負の `w` / `h` (= 指定しない) を決め終えたか (`resolveAutoSize`)。 */
  autoSizeResolved = false;
  /** 削除予定時刻。null なら予定なし。 */
  deleteAt: number | null = null;
  blend = 0;

  constructor(
    id: number,
    kind: Kind,
    canvasId: number,
    surface: CanvasSurface,
    parent: CanvasObject | null,
    node: Container,
  ) {
    this.id = id;
    this.kind = kind;
    this.canvasId = canvasId;
    this.surface = surface;
    this.parent = parent;
    this.node = node;
  }

  /** パラメータの表 (`Animations`) での持ち主の鍵。 */
  get key(): string {
    return `obj:${this.id}`;
  }
}

interface TransitionSpec {
  kind: number;
  rule: Texture | null;
  param: number;
  duration: number;
}

/** 出力先の Canvas ごとの転換の状態。 */
interface Screen {
  /** 写し取った前の画面。 */
  frozen: Texture | null;
  pending: TransitionSpec | null;
  running: { spec: TransitionSpec; startAt: number; sync: boolean } | null;
}

/**
 * canvas オブジェクト・アニメーション・転換の管理 (ABI 12)。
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
  /** 組んでいる途中のアニメーションの式。 */
  private readonly expressions = new Map<number, Instr[]>();
  private readonly screens = new Map<number, Screen>();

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
  ): void {
    const sprite = new Sprite(Texture.EMPTY);
    // 読み込みが終わるまで出さない。Texture.EMPTY はサイズ 0 なので、この間に大きさを書くと scale が壊れる。
    sprite.visible = false;
    const object = this.insert(id, "image", canvasId, parent, sprite, zIndex, values);
    if (object === null) return;

    let url: string;
    try {
      url = resolveAssetUrl(path);
    } catch (e: unknown) {
      console.error(`[biwa] bad asset path "${path}":`, e);
      return;
    }
    void Assets.load(url)
      .then((texture: Texture) => {
        if (!object.alive) return;
        sprite.texture = texture;
        object.natural = { w: texture.width, h: texture.height };
        sprite.visible = true;
        this.project(object);
      })
      .catch((e: unknown) => {
        console.error(
          `[biwa] failed to load "${path}" (looked for ${url}; ` +
            "paths are relative to the package's `assets/`):",
          e,
        );
      });
  }

  /** 単色の面を置く。`rgb` は 0xRRGGBB。 */
  createColor(id: number, canvasId: number, parent: number, zIndex: number, values: readonly number[], rgb: number): void {
    const sprite = new Sprite(Texture.WHITE);
    sprite.tint = rgb & 0xffffff;
    const object = this.insert(id, "color", canvasId, parent, sprite, zIndex, values);
    if (object !== null) object.natural = { w: Texture.WHITE.width, h: Texture.WHITE.height };
  }

  /** グループ (オブジェクトの入れ物) を置く。 */
  createGroup(id: number, canvasId: number, parent: number, zIndex: number, values: readonly number[]): void {
    const container = new Container();
    container.sortableChildren = true;
    this.insert(id, "group", canvasId, parent, container, zIndex, values);
  }

  private insert(
    id: number,
    kind: Kind,
    canvasId: number,
    parentId: number,
    node: Container,
    zIndex: number,
    values: readonly number[],
  ): CanvasObject | null {
    if (this.objects.has(id)) {
      console.error(`[biwa] canvas object ${id} already exists`);
      return null;
    }
    const surface = this.surfaces.get(canvasId);
    if (surface === null) return null;
    let parent: CanvasObject | null = null;
    if (parentId !== 0) {
      const found = this.objects.get(parentId);
      if (found === undefined || found.kind !== "group" || found.canvasId !== canvasId) {
        console.error(`[biwa] canvas object ${parentId} is not a group of the same Canvas`);
        return null;
      }
      parent = found;
    }
    const object = new CanvasObject(id, kind, canvasId, surface, parent, node);
    values.forEach((value, param) => this.params.define(object.key, param, value));
    this.params.define(object.key, Param.AnchorX, 0);
    this.params.define(object.key, Param.AnchorY, 0);
    this.params.define(object.key, Param.ScaleX, 1);
    this.params.define(object.key, Param.ScaleY, 1);
    this.objects.set(id, object);
    if (parent === null) {
      surface.root(zIndex).addChild(node);
    } else {
      node.zIndex = zIndex;
      parent.node.addChild(node);
    }
    return object;
  }

  setBlend(id: number, blend: number): void {
    const object = this.objects.get(id);
    if (object === undefined) {
      console.error(`[biwa] no such canvas object: ${id}`);
      return;
    }
    if (!Number.isInteger(blend) || blend < 0 || blend >= BLENDS.length) {
      console.error(`[biwa] unknown blend mode: ${blend}`);
      return;
    }
    object.blend = blend;
  }

  /** `after` ミリ秒後にオブジェクトを消す (グループなら中身ごと)。 */
  remove(id: number, after: number): void {
    const object = this.objects.get(id);
    if (object === undefined) {
      console.error(`[biwa] no such canvas object: ${id}`);
      return;
    }
    object.deleteAt = this.now + Math.max(after, 0);
  }

  /**
   * 出力先 `canvasId` のオブジェクトをすべて今すぐ消す。消す予定のものも消す。
   * 転換のために写し取ったものは残る (消した後の canvas が転換の後の画面になる)。
   */
  clear(canvasId: number): void {
    for (const object of [...this.objects.values()]) {
      if (object.canvasId === canvasId && object.parent === null) this.destroy(object);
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

  /** 式をアニメーションにして積む (次の `start` で始まる)。式はここで使い切る。`duration` が負ならずっと続く。 */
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
    const object = this.objects.get(id);
    if (object === undefined) {
      console.error(`[biwa] no such canvas object: ${id}`);
      return;
    }
    if (!Number.isInteger(param) || param < 0 || param >= PARAM_COUNT) {
      console.error(`[biwa] unknown canvas param: ${param}`);
      return;
    }
    if (!Number.isInteger(composite) || composite < 0 || composite > 2) {
      console.error(`[biwa] unknown animation composite: ${composite}`);
      return;
    }
    const built = Expr.from(instrs);
    if (typeof built === "string") {
      console.error(`[biwa] ${built}`);
      return;
    }
    const error = this.params.attach(
      handle, object.key, param, composite, built, after, duration < 0 ? null : duration, flags,
    );
    if (error !== null) console.error(`[biwa] ${error}`);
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
    for (const object of this.objects.values()) {
      if (object.surface === surface) this.project(object);
    }
    screen.frozen = surface.capture();
    surface.setFrozen(screen.frozen);
  }

  /** 次の `start` で始める転換を決める。`rule` はルール画像のパス (空なら無し)。 */
  addTransition(canvasId: number, kind: number, rule: string, param: number, duration: number): void {
    if (this.surfaces.get(canvasId) === null) return;
    if (!Number.isInteger(kind) || kind < 0 || kind >= TRANSITION_KINDS) {
      console.error(`[biwa] unknown canvas transition: ${kind}`);
      return;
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
    this.screen(canvasId).pending = spec;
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
    this.finishTransitions();
  }

  /** 完了していない sync 印の演出があるか。 */
  hasSync(): boolean {
    if (this.params.hasSync()) return true;
    for (const screen of this.screens.values()) {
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
    for (const object of this.objects.values()) this.project(object);
    this.finishTransitions();
    for (const [canvasId, screen] of this.screens) {
      const surface = this.surfaces.get(canvasId);
      if (surface === null) continue;
      const r = screen.running;
      if (r === null || screen.frozen === null) {
        surface.setTransition(null);
        continue;
      }
      const progress = r.spec.duration > 0 ? Math.min(Math.max((now - r.startAt) / r.spec.duration, 0), 1) : 1;
      const view: TransitionView = {
        old: screen.frozen,
        kind: r.spec.kind === 2 && r.spec.rule === null ? 0 : r.spec.kind,
        param: r.spec.param,
        rule: r.spec.rule,
        progress,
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

  private finishTransitions(): void {
    for (const [canvasId, screen] of this.screens) {
      const r = screen.running;
      if (r !== null && this.now >= r.startAt + r.spec.duration) this.endTransition(canvasId, screen);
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

  private at(object: CanvasObject, param: number): number {
    return this.params.get(object.key, param) ?? 0;
  }

  /** 合成方法。normal なら親のものを受け継ぐ。 */
  private blendOf(object: CanvasObject): number {
    for (let o: CanvasObject | null = object; o !== null; o = o.parent) {
      if (o.blend !== 0) return o.blend;
    }
    return 0;
  }

  /**
   * biwa のパラメータを PixiJS に射影する。
   *
   * x / y / w / h は canvas の範囲が -50..50 の単位なので、描画先の今の大きさで px に直す
   * (x と w は幅の、y と h は高さの 1/100 が 1)。グループの中では、位置はグループからの相対である
   * (PixiJS の Container の入れ子がそのまま変換と不透明度を掛ける)。
   */
  private project(object: CanvasObject): void {
    const { width, height } = object.surface;
    // 描画先が見えていない (大きさが 0) 間は px に直せないので触らない。
    if (width === 0 || height === 0) return;
    const unitX = width / 100;
    const unitY = height / 100;
    const node = object.node;
    node.position.set(this.at(object, Param.X) * unitX, -this.at(object, Param.Y) * unitY);
    // y を反転した分、回転の向きも反転させる (正 = 反時計回り)。
    node.rotation = (-this.at(object, Param.Theta) * Math.PI) / 180;
    node.alpha = clamp(this.at(object, Param.Alpha), 0, 255) / 255;
    const sx = this.at(object, Param.ScaleX);
    const sy = this.at(object, Param.ScaleY);
    if (object.kind === "group") {
      node.scale.set(sx, sy);
      return;
    }
    // 読み込み前は大きさが分からないので触らない。
    const natural = object.natural;
    if (natural === null || natural.w <= 0 || natural.h <= 0) return;
    if (object.kind === "image" && !object.autoSizeResolved) {
      this.resolveAutoSize(object, natural, width, height);
    }
    const sprite = node as Sprite;
    const w = Math.max(this.at(object, Param.W), 0) * unitX;
    const h = Math.max(this.at(object, Param.H), 0) * unitY;
    // 軸 (anchor) は画像の中の割合。y は上が正なので反転する。
    sprite.anchor.set(0.5 + this.at(object, Param.AnchorX) / 100, 0.5 - this.at(object, Param.AnchorY) / 100);
    sprite.scale.set((w / natural.w) * sx, (h / natural.h) * sy);
    sprite.blendMode = BLENDS[this.blendOf(object)];
  }

  /**
   * 負の `w` / `h` (= 指定しない) を、テクスチャの元のサイズ [px] と描画先の大きさ [px]
   * から canvas の単位で決める。
   *
   * - 両方負: 画像の元の大きさ (px) で出る
   * - 片方だけ負: 画像の縦横比を保つ (canvas の単位は縦横で尺度が違うので、一度 px に直して比を取る)
   *
   * 決めるのは最初に描画先の大きさが分かったときの 1 回だけで、以降は canvas の単位の値として
   * アニメーションの起点にもなる。
   */
  private resolveAutoSize(object: CanvasObject, natural: { w: number; h: number }, width: number, height: number): void {
    object.autoSizeResolved = true;
    const w = this.at(object, Param.W);
    const h = this.at(object, Param.H);
    const toUnitX = (px: number): number => (px / width) * 100;
    const toUnitY = (px: number): number => (px / height) * 100;
    if (w < 0 && h < 0) {
      this.params.setBase(object.key, Param.W, toUnitX(natural.w));
      this.params.setBase(object.key, Param.H, toUnitY(natural.h));
    } else if (w < 0) {
      const hPx = (h / 100) * height;
      this.params.setBase(object.key, Param.W, toUnitX(natural.w * (hPx / natural.h)));
    } else if (h < 0) {
      const wPx = (w / 100) * width;
      this.params.setBase(object.key, Param.H, toUnitY(natural.h * (wPx / natural.w)));
    }
  }

  /** 中身ごと消す。 */
  private destroy(object: CanvasObject): void {
    for (const child of [...this.objects.values()]) {
      if (child.parent === object) this.destroy(child);
    }
    this.forget(object);
    if (!object.node.destroyed) {
      object.node.removeFromParent();
      object.node.destroy();
    }
  }

  private forget(object: CanvasObject): void {
    object.alive = false;
    this.params.remove(object.key);
    this.objects.delete(object.id);
  }
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

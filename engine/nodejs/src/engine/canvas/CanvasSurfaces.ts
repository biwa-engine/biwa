/**
 * UI Element `Canvas` ごとの描画先。
 *
 * Canvas API (`sys_canvas_object_create`) は第一引数の ui_id で出力先の `Canvas` を指定する
 * (`docs/ui-api-impl-status.md` §14 S6)。ここはその ui_id から描画先
 * ({@link CanvasSurface}) を引く。
 *
 * 描画先は Canvas Element ごとに自分の PixiJS の `<canvas>` を持ち、それを
 * Element の DOM の中に置く。そのため
 *
 * - 位置・大きさは Element そのものであり、はみ出しは `<canvas>` の外なので描かれない。
 * - 前後は DOM の重なりに従う (`Layers` の中なら push 順)。
 * - Element が表示されていない (祖先の Page が隠れているなど) ときは描画先も見えない。
 *
 * 描画先の原点は Element の**中央**である (biwa の canvas 座標の規約そのまま)。
 * `<canvas>` は解像度 1 で Element と同じ大きさにする。biwa の座標・大きさ
 * (canvas の範囲が -50..50 の単位) を px に直すのは `CanvasObjects` の射影で、
 * そのために描画先は今の大きさ (`width` / `height` [px]) を持っている。
 */

import { Application, Container, RenderTexture, Sprite, type Renderer, type Texture } from "pixi.js";
import type { UIObjects } from "../ui/UIObjects";
import { TransitionFilter } from "./TransitionFilter";
import { registerAdvancedBlends } from "./AdvancedBlends";

/** 走っている転換の、1 フレームぶんの描き方 (`CanvasObjects` が決める)。 */
export interface TransitionView {
  /** 前の画面 (写し取ったもの)。 */
  old: Texture;
  /** 0: クロスフェード、1: ワイプ、2: ルール画像。 */
  kind: number;
  /** ワイプの向き / ルール画像の境目のぼかし。 */
  param: number;
  rule: Texture | null;
  /** 進み具合 (0〜1)。 */
  progress: number;
}

/** 1 つの `Canvas` Element の描画先。 */
export class CanvasSurface {
  private readonly app = new Application();
  private readonly element: HTMLElement;
  private readonly roots = new Map<number, Container>();
  private readonly observer: ResizeObserver;
  /** `init` が終わって描けるようになったか。 */
  private ready = false;
  private destroyed = false;
  /** Element の今の大きさ [px]。見えていなければ 0。 */
  private widthPx: number;
  private heightPx: number;
  /**
   * 層 (オブジェクト) の代わりに描く 1 枚 (写し取った前の画面、または転換を混ぜたもの)。
   * 層より上に置き、使わない間は隠す。
   */
  private readonly overlay = new Sprite();
  private frozen: Texture | null = null;
  private transition: TransitionView | null = null;
  /** 転換の間、後の画面を毎フレーム描くテクスチャ。 */
  private live: RenderTexture | null = null;
  private filter: TransitionFilter | null = null;

  constructor(element: HTMLElement) {
    this.element = element;
    registerAdvancedBlends();
    // `init` の前から stage はあるので、オブジェクトは同期に積める
    // (`create_object` は積んで返る syscall なので待てない)。
    this.app.stage.sortableChildren = true;
    this.overlay.zIndex = Number.MAX_SAFE_INTEGER;
    this.overlay.visible = false;
    this.app.stage.addChild(this.overlay);
    this.widthPx = element.clientWidth;
    this.heightPx = element.clientHeight;
    // 大きさは PixiJS の初期化を待たずに追う (射影が init の前から使うため)。
    this.observer = new ResizeObserver(() => this.fit());
    this.observer.observe(element);

    void this.app
      .init({
        width: Math.max(element.clientWidth, 1),
        height: Math.max(element.clientHeight, 1),
        // 下のレイヤー (DOM) が透けて見えるようにする。
        backgroundAlpha: 0,
        antialias: true,
        resolution: 1,
        // 転換・効果のシェーダ (`TransitionFilter`・`EffectFilters`) は GLSL だけで書いてある。
        preference: "webgl",
        // 高度な合成 (`AdvancedBlends`) は描く先の今の中身を読む。
        useBackBuffer: true,
        // 描画は main の唯一の Ticker コールバックから `render()` で行う。
        autoStart: false,
      })
      .then(() => {
        if (this.destroyed) {
          this.app.destroy(true, { children: true });
          return;
        }
        this.app.canvas.style.cssText = `
          position: absolute;
          inset: 0;
          width: 100%;
          height: 100%;
          display: block;
          pointer-events: none;
        `;
        this.element.appendChild(this.app.canvas);
        this.ready = true;
        this.fit();
        this.applySize();
      })
      .catch((e: unknown) => {
        console.error("[biwa] failed to initialize a canvas renderer:", e);
      });
  }

  /**
   * canvas の直下のオブジェクトを入れる Container を引く。無ければ作る。
   *
   * `z_index` (同じ親の中での前後) ごとに 1 つあり、z_index の順に重なる。同じ z_index の中は置いた順。
   * グループの中の前後はグループの Container の `zIndex` で決まる (`CanvasObjects.insert`)。
   */
  root(zIndex: number): Container {
    const found = this.roots.get(zIndex);
    if (found !== undefined) return found;

    const container = new Container();
    container.zIndex = zIndex;
    this.app.stage.addChild(container);
    this.roots.set(zIndex, container);
    return container;
  }

  /** 描ける (初期化が終わり、見えている) ときの PixiJS の renderer。描けなければ null。 */
  get renderer(): Renderer | null {
    return this.ready && this.widthPx > 0 && this.heightPx > 0 ? this.app.renderer : null;
  }

  /** Element の今の幅 [px]。見えていなければ 0。 */
  get width(): number {
    return this.widthPx;
  }

  /** Element の今の高さ [px]。見えていなければ 0。 */
  get height(): number {
    return this.heightPx;
  }

  /**
   * 今の層 (オブジェクト) をテクスチャに写し取る (転換の前の画面)。まだ描けない (初期化の前・大きさが 0) なら null。
   */
  capture(): Texture | null {
    if (!this.ready || this.widthPx === 0 || this.heightPx === 0) return null;
    const target = RenderTexture.create({ width: this.widthPx, height: this.heightPx });
    this.renderLayersTo(target);
    return target;
  }

  /** 写し取った前の画面を、層の代わりに描く (`null` で層に戻す)。 */
  setFrozen(texture: Texture | null): void {
    this.frozen = texture;
  }

  /** 走っている転換 (`null` で無し)。 */
  setTransition(view: TransitionView | null): void {
    this.transition = view;
  }

  /** 層だけを `target` に描く。 */
  private renderLayersTo(target: RenderTexture): void {
    const overlayVisible = this.overlay.visible;
    this.overlay.visible = false;
    for (const root of this.roots.values()) root.visible = true;
    this.app.renderer.render({ container: this.app.stage, target, clear: true });
    this.overlay.visible = overlayVisible;
  }

  /** 1 フレーム描く。見えていない (大きさが 0 の) ときは描かない。 */
  render(): void {
    if (!this.ready || this.widthPx === 0 || this.heightPx === 0) return;
    const view = this.transition;
    if (view !== null) {
      // 後の画面 (今の層) をテクスチャに描き、前の画面と混ぜて出す。
      if (this.live === null || this.live.width !== this.widthPx || this.live.height !== this.heightPx) {
        this.live?.destroy(true);
        this.live = RenderTexture.create({ width: this.widthPx, height: this.heightPx });
      }
      this.renderLayersTo(this.live);
      this.filter ??= new TransitionFilter();
      this.filter.set(view, this.overlay);
      this.showOverlay(this.live, [this.filter]);
    } else if (this.frozen !== null) {
      this.showOverlay(this.frozen, []);
    } else {
      this.overlay.visible = false;
      for (const root of this.roots.values()) root.visible = true;
    }
    this.app.render();
  }

  /** 層を隠し、`texture` を canvas いっぱいに出す。 */
  private showOverlay(texture: Texture, filters: TransitionFilter[]): void {
    for (const root of this.roots.values()) root.visible = false;
    this.overlay.texture = texture;
    this.overlay.position.set(-this.widthPx / 2, -this.heightPx / 2);
    this.overlay.width = this.widthPx;
    this.overlay.height = this.heightPx;
    this.overlay.filters = filters;
    this.overlay.visible = true;
  }

  destroy(): void {
    this.destroyed = true;
    this.observer.disconnect();
    if (this.ready) {
      this.app.destroy(true, { children: true });
      this.ready = false;
    }
  }

  /** Element の大きさを読み直す。変わっていれば描画先にも反映する。 */
  private fit(): void {
    const width = this.element.clientWidth;
    const height = this.element.clientHeight;
    if (width === this.widthPx && height === this.heightPx) return;
    this.widthPx = width;
    this.heightPx = height;
    this.applySize();
  }

  /** `<canvas>` を Element の大きさにし、原点を中央に置く。 */
  private applySize(): void {
    if (!this.ready || this.widthPx === 0 || this.heightPx === 0) return;
    this.app.renderer.resize(this.widthPx, this.heightPx);
    this.app.stage.position.set(this.widthPx / 2, this.heightPx / 2);
  }
}

/** ui_id → 描画先。 */
export class CanvasSurfaces {
  private readonly surfaces = new Map<number, CanvasSurface>();
  private readonly ui: UIObjects;

  constructor(ui: UIObjects) {
    this.ui = ui;
  }

  /**
   * ui_id が指す `Canvas` の描画先を引く。初めてなら作る。
   *
   * Canvas でなければ名指しで叱って `null` (中断しない syscall なので投げても届かない)。
   */
  get(uiId: number): CanvasSurface | null {
    const element = this.ui.canvasElement(uiId);
    if (element === null) {
      console.error(`[biwa] ui element ${uiId} is not a Canvas`);
      return null;
    }

    const found = this.surfaces.get(uiId);
    if (found !== undefined) return found;

    const surface = new CanvasSurface(element);
    this.surfaces.set(uiId, surface);
    return surface;
  }

  /**
   * すべての描画先を 1 フレーム描く。
   *
   * Ticker から毎フレーム呼ばれる (`main.ts`)。Canvas Element が消えていたら、
   * その描画先 (WebGL コンテキスト) も捨てる。
   */
  render(): void {
    for (const [uiId, surface] of this.surfaces) {
      if (this.ui.canvasElement(uiId) === null) {
        surface.destroy();
        this.surfaces.delete(uiId);
        continue;
      }
      surface.render();
    }
  }
}

/**
 * UI Element のツリーと、その DOM への反映。
 *
 * `CanvasObjects` (`engine/canvas/CanvasObjects.ts`) の UI 版にあたる。
 * biwa 側のパラメータを正とし、DOM は毎回の property 設定・push_child で
 * その場で更新する (canvas と違い、時間で変化する値を持たないので射影は要らない)。
 *
 * 設計は `docs/ui-api.md`、実装方針は `docs/ui-api-impl-status.md` にある。
 */

import { TextBox } from "../../components/TextBox";
import { resolveAssetUrl } from "../api/assets";
import { DEFAULT_FONT_CSS, fontRegistry, parseFontStack, type FontStack } from "./fonts";
import {
  ElementKind,
  isKnownElementKind,
  isKnownNumericProperty,
  isKnownStringProperty,
  PropertyKind,
  Unit,
} from "../api/ui";

/** UI Element 1 つ。 */
interface UiNode {
  readonly id: number;
  readonly kind: number;
  readonly dom: HTMLElement;
  parent: UiNode | null;
  children: UiNode[];
  /**
   * すべての Element が持てる任意の識別子 (`docs/ui-api.md`)。
   * `UIObjects.idsByName` に登録された自分のキーで、
   * 上書き・削除のときに古いキーを引くのに使う。
   */
  idKey: string | null;
  /** `visibility` が visible でないか。hidden / collapsed の部分木は見えず、当たらない。 */
  hidden: boolean;
  /** 作ったときの `display` (collapsed をやめたときに戻す)。 */
  readonly baseDisplay: string;
  /**
   * `MessageArea` が持つ Message Window の実体。それ以外では `null`。
   * Content API はこれに出力する。
   */
  textBox: TextBox | null;
  /**
   * `text` property を入れる要素。子を持てる Element (Box) では子と分けて持つ
   * (`textContent` を書くと子が消えるため)。まだ設定されていなければ `null`。
   */
  textEl: HTMLElement | null;
  /** `text_font` (フォントの候補の列)。子に受け継ぐ (DOM では CSS の継承)。設定されていなければ `null`。 */
  font: FontStack | null;
  /**
   * 重なりの高さ。親の値を引き継ぎ、`Layers` の子だけは
   * 「Layers の値 + push された順番 (0 始まり)」になる。Layers の子の DOM の `z-index` に使う。
   */
  z: number;
}

/**
 * UI の木の組み立て方がエンジンとの取り決めに反している。
 *
 * 他の誤り (知らない kind など) はログに出して続けるが、これは続けても
 * ゲームとして成り立たない誤りなので、ゲームを止める
 * (`vm/wasm/host.ts` が実行を失敗させる)。
 */
export class UiContractError extends Error {
  constructor(message: string) {
    super(`[biwa] ${message}`);
    this.name = "UiContractError";
  }
}

/** 親が子をいくつ持てるか。`docs/ui-api.md` の push_child の規則そのもの。 */
type ChildCapacity = "many" | "single" | "none";

function childCapacity(kind: number): ChildCapacity {
  switch (kind) {
    case ElementKind.Window:
    case ElementKind.Page:
    case ElementKind.Layers:
    case ElementKind.Box:
    case ElementKind.HorizontalGrid:
      return "many";
    default:
      // Image / Canvas / MessageArea や、まだ知らない kind はここに来る。子は持てない。
      return "none";
  }
}

/**
 * UI Element の管理。
 *
 * `ui_id → UiNode` を持ち、syscall のたびに対応する DOM を書き換える。
 * canvas と違って Ticker には登録しない (時間で動くパラメータが無いため)。
 */
export class UIObjects {
  private readonly root: HTMLElement;
  private readonly nodes = new Map<number, UiNode>();
  /**
   * `id` property (文字列) → ui_id の逆引き。
   *
   * `docs/ui-api.md`: Page の `canvas`/`message_area` property (Step3) や、
   * ホストが scene 開始前に ui_id を引く仕組みの土台になる。
   */
  private readonly idsByName = new Map<string, number>();
  /**
   * 生きている `MessageArea`。
   *
   * 文字送り (`update`) とクリックでの送りの完了 (`skipMessageAreas`) は
   * すべての MessageArea に効かせる。毎回 `nodes` を舐めないよう別に持つ。
   */
  private readonly messageAreas = new Set<UiNode>();
  /** フォントの読み込みを待つために文字を隠している要素。 */
  private readonly fontHidden = new Set<HTMLElement>();
  constructor(root: HTMLElement) {
    this.root = root;
    fontRegistry.onChange(() => this.refreshFontGates());
  }

  /**
   * `id` property (文字列) から ui_id を引く。
   *
   * Step3 (Page の `canvas`/`message_area`) やホスト側から使う想定。
   * 見つからなければ `undefined`。
   */
  resolveId(name: string): number | undefined {
    return this.idsByName.get(name);
  }

  /**
   * ui_id が指す `MessageArea` の Message Window を引く。
   *
   * Content API の出力先の解決に使う。MessageArea でなければ名指しで叱って `null`。
   */
  messageArea(id: number): TextBox | null {
    const node = this.nodes.get(id);
    if (node === undefined) {
      console.error(`[biwa] no such ui element (message area): ${id}`);
      return null;
    }
    if (node.textBox === null) {
      console.error(`[biwa] ui element ${id} is not a MessageArea`);
      return null;
    }
    return node.textBox;
  }

  /** Window を 1 つでも出しているか。イベントは Window を出した後に溜める。 */
  hasWindow(): boolean {
    for (const node of this.nodes.values()) {
      if (node.kind === ElementKind.Window) return true;
    }
    return false;
  }

  /** ui_id の Element の DOM。無ければ `null`。 */
  elementDom(id: number): HTMLElement | null {
    return this.nodes.get(id)?.dom ?? null;
  }

  /**
   * 画面の (`clientX`, `clientY`) にある、一番手前に描かれた見えている Element の ui_id。無ければ `null`。
   *
   * 描く順 (親の後に子、先に積んだ子の後に後から積んだ子) で最後に当たったものを選ぶ。ネイティブの当たり判定と同じ。
   * Element は `pointer-events: none` のものもあるので、`elementFromPoint` ではなく範囲で調べる。
   * `visibility: hidden` の部分木は当たらない。
   */
  hitTest(clientX: number, clientY: number): number | null {
    let best: UiNode | null = null;
    const visit = (node: UiNode): void => {
      if (node.hidden) return;
      const r = node.dom.getBoundingClientRect();
      const inside = clientX >= r.left && clientX < r.right && clientY >= r.top && clientY < r.bottom;
      // 子が親の外にはみ出すこともあるので、外でも子は見る。
      if (inside && node.kind !== ElementKind.Window) best = node;
      for (const child of node.children) visit(child);
    };
    for (const node of this.nodes.values()) {
      if (node.kind === ElementKind.Window) visit(node);
    }
    return best === null ? null : (best as UiNode).id;
  }

  /** ui_id の MessageArea が文字送りの途中か。 */
  isRevealing(id: number): boolean {
    return this.nodes.get(id)?.textBox?.isRevealing() ?? false;
  }

  /** 文字送りの途中の MessageArea の ui_id。 */
  revealingAreas(): number[] {
    const out: number[] = [];
    for (const node of this.messageAreas) {
      if (node.textBox?.isRevealing()) out.push(node.id);
    }
    return out;
  }

  /**
   * ui_id が指す `Canvas` の DOM を引く。Canvas でなければ (消えていても) `null`。
   *
   * Canvas API の描画先 (`CanvasSurface`) はこの中に自分の `<canvas>` を置く。
   */
  canvasElement(id: number): HTMLElement | null {
    const node = this.nodes.get(id);
    if (node === undefined || node.kind !== ElementKind.Canvas) return null;
    return node.dom;
  }

  /**
   * すべての MessageArea の文字送りを進める。
   *
   * Ticker から毎フレーム呼ばれる (`main.ts`)。コールバックを
   * MessageArea ごとに生やさないのは、リークを避けるためと、
   * ポーズ・オート・スキップを 1 箇所の時間操作で効かせるためである。
   */
  update(deltaMs: number): void {
    for (const node of this.messageAreas) {
      node.textBox?.update(deltaMs);
    }
  }

  /**
   * すべての MessageArea の文字送りを完了させる。飛ばすものがあったかを返す。
   *
   * クリック待ち (`waitForClick`) が最初に試す。短絡させず全部に効かせる。
   */
  skipMessageAreas(): boolean {
    let skipped = false;
    for (const node of this.messageAreas) {
      if (node.textBox?.skip()) skipped = true;
    }
    return skipped;
  }

  // --- syscall の実体 -----------------------------------------------------

  /**
   * UI Element を作る。
   *
   * `Window` だけは、それ自身を子として積む先が無いので、作った時点で
   * ルートの DOM 層に直接マウントする。他の kind は `pushChild` されるまで
   * どこにも繋がらない (create と push を分けて、property を設定し終えてから
   * アトミックに出現させるための設計 — `docs/ui-api.md`)。
   */
  create(id: number, kind: number): void {
    if (this.nodes.has(id)) {
      console.error(`[biwa] ui element ${id} already exists`);
      return;
    }
    if (!isKnownElementKind(kind)) {
      console.error(`[biwa] unknown ui element kind: ${kind}`);
      return;
    }

    // Message Window の文字は、断片が指定しなければ MessageArea (とその祖先) のフォントを受け継ぐ。
    const textBox =
      kind === ElementKind.MessageArea ? new TextBox(() => this.effectiveFont(this.nodes.get(id))) : null;
    const dom = createDom(kind);
    if (textBox !== null) {
      dom.appendChild(textBox.element);
    }

    const node: UiNode = {
      id,
      kind,
      dom,
      parent: null,
      children: [],
      idKey: null,
      hidden: false,
      baseDisplay: dom.style.display,
      textBox,
      textEl: null,
      font: null,
      z: 0,
    };
    this.nodes.set(id, node);
    if (textBox !== null) {
      this.messageAreas.add(node);
    }

    if (kind === ElementKind.Window) {
      this.root.appendChild(node.dom);
    }
  }

  /** 数値の property を設定する。 */
  setProperty(
    id: number,
    kind: number,
    valU1: number,
    valU2: number,
    valU3: number,
    valU4: number,
    valI1: number,
    valI2: number,
    valF: number,
  ): void {
    const node = this.nodes.get(id);
    if (node === undefined) {
      console.error(`[biwa] no such ui element: ${id}`);
      return;
    }
    if (!isKnownNumericProperty(kind)) {
      console.error(`[biwa] unknown or non-numeric ui property: ${kind}`);
      return;
    }

    if (kind === PropertyKind.Visibility) {
      // 子は `visibility` を受け継ぐ (子に `visible` を明示しない限り)。collapsed は場所も取らない。
      node.hidden = valU1 !== 0;
      node.dom.style.visibility = valU1 === 1 ? "hidden" : "";
      // collapsed をやめたら、作ったときの `display` (`createDom`) に戻す。
      node.dom.style.display = valU1 === 2 ? "none" : node.baseDisplay;
      return;
    }

    applyNumericProperty(
      node,
      kind,
      valU1,
      valU2,
      valU3,
      valU4,
      valI1,
      valI2,
      valF,
    );
  }

  /** 文字列を伴う property を設定する。 */
  setPropertyString(
    id: number,
    kind: number,
    valU: number,
    valI: number,
    valF: number,
    valS: string,
  ): void {
    const node = this.nodes.get(id);
    if (node === undefined) {
      console.error(`[biwa] no such ui element: ${id}`);
      return;
    }
    if (!isKnownStringProperty(kind)) {
      console.error(`[biwa] unknown or non-string ui property: ${kind}`);
      return;
    }

    this.applyStringProperty(node, kind, valU, valI, valF, valS);
  }

  /**
   * 子 Element を親に積む。
   *
   * 親が子を
   * - 複数持てるなら末尾に追加
   * - 1 つのみ持てるなら、無ければ追加・あれば既存を削除して置き換え
   * - 持てないなら、子はツリーから削除される (見た目上は何も起こらない)
   */
  pushChild(parentId: number, childId: number): void {
    const parent = this.nodes.get(parentId);
    const child = this.nodes.get(childId);
    if (parent === undefined) {
      console.error(`[biwa] no such ui element (parent): ${parentId}`);
      return;
    }
    if (child === undefined) {
      console.error(`[biwa] no such ui element (child): ${childId}`);
      return;
    }

    // Canvas / MessageArea は std が `new()` の時点で作るので、同じ値を 2 か所に置くと
    // 同じ Element が 2 回積まれる。黙って移すと先の配置から消えるので止める。
    if (
      child.parent !== null &&
      (child.kind === ElementKind.Canvas || child.kind === ElementKind.MessageArea)
    ) {
      throw new UiContractError(
        `ui element ${child.id} (${child.kind === ElementKind.Canvas ? "Canvas" : "MessageArea"}) ` +
        `is already placed in ui element ${child.parent.id}; the same element cannot be placed twice`,
      );
    }

    switch (childCapacity(parent.kind)) {
      case "none":
        this.destroy(child);
        return;
      case "single":
        for (const existing of [...parent.children]) {
          this.destroy(existing);
        }
        this.attach(parent, child);
        return;
      case "many":
        this.attach(parent, child);
        return;
    }
  }

  // --- 内部 -----------------------------------------------------------------

  /** 自分か祖先の `text_font`。無ければ `null` (エンジンの既定)。 */
  private effectiveFont(node: UiNode | undefined): FontStack | null {
    for (let n = node ?? null; n !== null; n = n.parent) {
      if (n.font !== null) return n.font;
    }
    return null;
  }

  /**
   * 読み込み中の同梱したフォントで描かれる文字を隠し、読み込みが終わったものを戻す
   * (CSS の `font-display: block` と同じ。`engine/ui/fonts.ts`)。
   * フォント・文字・木の形が変わったときと、読み込みの状態が変わったときに呼ぶ。
   */
  private refreshFontGates(): void {
    if (!fontRegistry.anyPending() && this.fontHidden.size === 0) return;
    for (const node of this.nodes.values()) {
      const el = node.textEl;
      if (el === null) continue;
      const pending = fontRegistry.isPending(this.effectiveFont(node));
      if (pending && !this.fontHidden.has(el)) {
        el.style.visibility = "hidden";
        this.fontHidden.add(el);
      } else if (!pending && this.fontHidden.has(el)) {
        el.style.visibility = "";
        this.fontHidden.delete(el);
      }
    }
  }

  private attach(parent: UiNode, child: UiNode): void {
    if (child.parent !== null) {
      this.detachFromParent(child);
    }
    parent.children.push(child);
    child.parent = parent;
    parent.dom.appendChild(child.dom);
    // 受け継ぐフォントが変わる。
    this.refreshFontGates();
    // 子の部分木はすでに組み上がっている (create → property → push_child の順) ので、
    // 繋がった時点で部分木ごと重なりの高さを決め直す。
    this.assignZ(child, zOfChild(parent, parent.children.length - 1));
  }

  private detachFromParent(node: UiNode): void {
    const parent = node.parent;
    if (parent === null) return;
    parent.children = parent.children.filter((c) => c !== node);
    node.dom.remove();
    node.parent = null;
    if (parent.kind === ElementKind.Layers) {
      node.dom.style.gridArea = "";
      node.dom.style.alignSelf = "";
      node.dom.style.zIndex = "";
    }
  }

  /**
   * `node` を高さ `z` にし、部分木に伝える。
   *
   * Layers の子は、Layers の 1 つのマスに重ねて置き (`grid-area: 1 / 1`)、
   * `z-index` で前後を決める。後から push されたものほど上になる。
   *
   * グリッドの子は既定で縦にも引き伸ばされる (`align-self: stretch`) が、
   * 普通の親の中では高さ指定の無い Element は中身の高さになる。
   * 「Layers の親の中にいるのと同じ配置」にするため、縦は `start` にする
   * (横は普通の親の中と同じく幅いっぱいに伸びる)。
   * ただし Page (親いっぱいに広がる要素) は縦も伸ばす (`start` にすると中身の高さになり、背景が途中で切れる)。
   */
  private assignZ(node: UiNode, z: number): void {
    node.z = z;
    if (node.parent?.kind === ElementKind.Layers) {
      node.dom.style.gridArea = "1 / 1";
      node.dom.style.alignSelf = node.kind === ElementKind.Page ? "" : "start";
      node.dom.style.zIndex = String(z);
    }
    node.children.forEach((child, index) => {
      this.assignZ(child, zOfChild(node, index));
    });
  }

  /** Element を子孫ごとツリーから外して捨てる (`sys_ui_delete`、ABI 9)。 */
  delete(id: number): void {
    const node = this.nodes.get(id);
    if (node === undefined) {
      console.error(`[biwa] no such ui element: ${id}`);
      return;
    }
    this.destroy(node);
  }

  /** ツリーから消す。子も道連れにする。 */
  private destroy(node: UiNode): void {
    this.detachFromParent(node);
    for (const child of [...node.children]) {
      this.destroy(child);
    }
    if (node.idKey !== null && this.idsByName.get(node.idKey) === node.id) {
      this.idsByName.delete(node.idKey);
    }
    this.messageAreas.delete(node);
    if (node.textEl !== null) this.fontHidden.delete(node.textEl);
    this.nodes.delete(node.id);
  }

  private applyStringProperty(
    node: UiNode,
    kind: number,
    _valU: number,
    _valI: number,
    _valF: number,
    valS: string,
  ): void {
    switch (kind) {
      case PropertyKind.Text:
        this.setText(node, valS);
        return;
      case PropertyKind.TextFont:
        node.font = parseFontStack(valS);
        node.dom.style.fontFamily = node.font === null ? "" : fontRegistry.css(node.font);
        this.refreshFontGates();
        return;
      case PropertyKind.BackgroundImage:
        node.dom.style.backgroundColor = "";
        node.dom.style.backgroundImage = `url(${resolveAssetUrl(valS)})`;
        node.dom.style.backgroundSize = "cover";
        node.dom.style.backgroundPosition = "center";
        return;
      case PropertyKind.Image:
        if (node.kind !== ElementKind.Image) {
          console.error(
            `[biwa] "image" property is only meaningful on Image (ui element ${node.id})`,
          );
          return;
        }
        node.dom.style.backgroundImage = `url(${resolveAssetUrl(valS)})`;
        return;
      case PropertyKind.Id:
        this.setId(node, valS);
        return;
      default:
        console.error(`[biwa] unhandled string ui property: ${kind}`);
    }
  }

  /**
   * `text` property を設定する。
   *
   * Box だけが持てる。子より前に置いた専用の要素に入れて子を残す。装飾 (`text_font` / `text_size` /
   * `text_weight` / `text_color`) は Element 自身に設定し、テキストはそれを引き継ぐ。
   */
  private setText(node: UiNode, text: string): void {
    if (node.kind !== ElementKind.Box) {
      console.error(`[biwa] "text" property is not meaningful on ui element ${node.id}`);
      return;
    }
    if (node.textEl === null) {
      node.textEl = document.createElement("span");
      // はみ出した文字は既定で切る (`text_overflow`。切るのは文字だけで、子は切らない)。flex の中で小さくなれる。
      node.textEl.style.overflow = "var(--biwa-text-overflow, hidden)";
      node.textEl.style.minHeight = "0";
      node.textEl.style.minWidth = "0";
      node.dom.prepend(node.textEl);
      this.refreshFontGates();
    }
    node.textEl.textContent = text;
  }

  /**
   * Element の `id` property を設定する。すべての Element が持てる
   * (`docs/ui-api.md`)。同じ名前が既に別の Element に使われていれば、
   * 取り違えに気づけるようログだけ出して上書きする。
   */
  private setId(node: UiNode, name: string): void {
    if (node.idKey !== null && node.idKey !== name) {
      // 付け替え。古いキーが今も自分を指しているときだけ消す。
      if (this.idsByName.get(node.idKey) === node.id) {
        this.idsByName.delete(node.idKey);
      }
    }

    const existing = this.idsByName.get(name);
    if (existing !== undefined && existing !== node.id) {
      console.error(
        `[biwa] ui element id "${name}" is already used by element ${existing}; overwriting with ${node.id}`,
      );
    }

    node.idKey = name;
    this.idsByName.set(name, node.id);
    // DOM 上でも見えるようにしておく (devtools・自動テストからの確認用)。
    node.dom.dataset["biwaId"] = name;
  }

}

/** `kind` に対応する DOM を作る。中身は空で、property・child は後から付く。 */
function createDom(kind: number): HTMLElement {
  switch (kind) {
    case ElementKind.Window:
      return styled(document.createElement("div"), {
        position: "absolute",
        inset: "0",
        // クリックは DOM では受けない。押された位置の要素は `hitTest` が決める (`api/event.ts`)。
        pointerEvents: "none",
        // 行の高さの既定。どのフォントでも同じ高さになるよう固定の倍率にする (ネイティブと同じ。`line_height` で変えられる)。
        lineHeight: "1.2",
        // 書体の既定 (ネイティブと同じ sans-serif の並び。`text_font` で変えられる)。ブラウザの既定は明朝 (serif) のことが多い。
        fontFamily: DEFAULT_FONT_CSS,
      });
    case ElementKind.Page:
      // 親いっぱいに広がる。どの Page を見せるかは std が `visibility` で決める。
      return styled(document.createElement("div"), {
        position: "absolute",
        inset: "0",
      });
    case ElementKind.Box:
      // flex の箱。並べる向きは `Direction` (既定は縦)。
      return styled(document.createElement("div"), {
        position: "relative",
        display: "flex",
        flexDirection: "column",
      });
    case ElementKind.HorizontalGrid:
      return styled(document.createElement("div"), {
        display: "grid",
        gridTemplateColumns: "repeat(1, 1fr)",
      });
    case ElementKind.Image:
      return styled(document.createElement("div"), {
        backgroundSize: "cover",
        backgroundPosition: "center",
        backgroundRepeat: "no-repeat",
      });
    case ElementKind.Layers:
      // 1 マスのグリッドにして、子をすべてそのマスに重ねる (`assignZ`)。
      // 自分は親の内側を埋めるので、子はそれぞれ Layers の親の中にいるのと
      // 同じように配置され、x / y 方向には互いに干渉しない
      // (子の % は親と同じ大きさのマスに対して解決される)。
      // 前後は子の z-index が決める。
      return styled(document.createElement("div"), {
        position: "relative",
        display: "grid",
        gridTemplateColumns: "100%",
        gridTemplateRows: "100%",
        width: "100%",
        height: "100%",
      });
    case ElementKind.Canvas:
      // Canvas API の出力先。描画先 (`CanvasSurface`) が自分の `<canvas>` を
      // この中に置き、この要素の大きさに合わせる。
      return styled(document.createElement("div"), {
        position: "relative",
      });
    case ElementKind.MessageArea:
      // 中に Message Window (`TextBox`) を入れ、TextBox が padding の内側を埋める。
      // 大きさ・背景・余白は property が決める。padding を足しても
      // width / height で決めた枠の大きさが変わらないよう border-box にする。
      return styled(document.createElement("div"), {
        position: "relative",
        boxSizing: "border-box",
      });
    default:
      // `isKnownElementKind` を先に通しているので、ここには来ない想定。
      throw new Error(`[biwa] unknown ui element kind: ${kind}`);
  }
}

function styled(
  el: HTMLElement,
  style: Partial<CSSStyleDeclaration>,
): HTMLElement {
  Object.assign(el.style, style);
  return el;
}

function applyNumericProperty(
  node: UiNode,
  kind: number,
  valU1: number,
  valU2: number,
  valU3: number,
  valU4: number,
  valI1: number,
  valI2: number,
  valF: number,
): void {
  switch (kind) {
    case PropertyKind.Width:
      node.dom.style.width = sizeToCss(valU1, valF);
      return;
    case PropertyKind.Height:
      node.dom.style.height = sizeToCss(valU1, valF);
      return;
    case PropertyKind.MarginLeft:
      node.dom.style.marginLeft = sizeToCss(valU1, valF);
      return;
    case PropertyKind.MarginRight:
      node.dom.style.marginRight = sizeToCss(valU1, valF);
      return;
    case PropertyKind.MarginTop:
      node.dom.style.marginTop = sizeToCss(valU1, valF);
      return;
    case PropertyKind.MarginBottom:
      node.dom.style.marginBottom = sizeToCss(valU1, valF);
      return;
    case PropertyKind.PaddingLeft:
      node.dom.style.paddingLeft = sizeToCss(valU1, valF);
      return;
    case PropertyKind.PaddingRight:
      node.dom.style.paddingRight = sizeToCss(valU1, valF);
      return;
    case PropertyKind.PaddingTop:
      node.dom.style.paddingTop = sizeToCss(valU1, valF);
      return;
    case PropertyKind.PaddingBottom:
      node.dom.style.paddingBottom = sizeToCss(valU1, valF);
      return;
    case PropertyKind.BackgroundColor:
      node.dom.style.backgroundImage = "";
      node.dom.style.backgroundColor = `rgba(${valU1}, ${valU2}, ${valU3}, ${valU4 / 255})`;
      return;
    case PropertyKind.Column:
      if (node.kind !== ElementKind.HorizontalGrid) {
        console.error(
          `[biwa] "column" property is only meaningful on HorizontalGrid (ui element ${node.id})`,
        );
        return;
      }
      node.dom.style.gridTemplateColumns = `repeat(${Math.max(valU1, 1)}, 1fr)`;
      return;
    case PropertyKind.TextSize:
      node.dom.style.fontSize = sizeToCss(valU1, valF);
      return;
    case PropertyKind.TextWeight:
      node.dom.style.fontWeight = String(valU1);
      return;
    case PropertyKind.TextColor:
      node.dom.style.color = `rgba(${valU1}, ${valU2}, ${valU3}, ${valU4 / 255})`;
      return;
    case PropertyKind.TextAlign:
      node.dom.style.textAlign = valU1 === 1 ? "center" : valU1 === 2 ? "right" : "left";
      return;
    case PropertyKind.Align: {
      const value = ALIGN_VALUES[valU1];
      if (!isFlexContainer(node) || value === undefined) {
        console.error(`[biwa] "align" ${valU1} is not meaningful on ui element ${node.id}`);
        return;
      }
      node.dom.style.alignItems = value;
      return;
    }
    case PropertyKind.Justify: {
      const value = JUSTIFY_VALUES[valU1];
      if (!isFlexContainer(node) || value === undefined) {
        console.error(`[biwa] "justify" ${valU1} is not meaningful on ui element ${node.id}`);
        return;
      }
      node.dom.style.justifyContent = value;
      return;
    }
    case PropertyKind.BorderWidth:
      node.dom.style.borderStyle = "solid";
      node.dom.style.borderWidth = nonPercentSizeToCss(valU1, valF);
      return;
    case PropertyKind.BorderColor:
      node.dom.style.borderColor = `rgba(${valU1}, ${valU2}, ${valU3}, ${valU4 / 255})`;
      return;
    case PropertyKind.CornerRadius: {
      const radius = nonPercentSizeToCss(valU1, valF);
      const corners = valU2 === 0 ? 0b1111 : valU2;
      if (corners & 1) node.dom.style.borderTopLeftRadius = radius;
      if (corners & 2) node.dom.style.borderTopRightRadius = radius;
      if (corners & 4) node.dom.style.borderBottomRightRadius = radius;
      if (corners & 8) node.dom.style.borderBottomLeftRadius = radius;
      return;
    }
    case PropertyKind.Direction:
      if (node.kind !== ElementKind.Box) {
        console.error(`[biwa] "direction" property is only meaningful on Box (ui element ${node.id})`);
        return;
      }
      node.dom.style.flexDirection = valU1 === 1 ? "row" : "column";
      return;
    case PropertyKind.TextOverflow:
      // 子に受け継がせるため、CSS のカスタムプロパティに置く (文字の要素がそれを読む。`setText`)。
      node.dom.style.setProperty("--biwa-text-overflow", valU1 === 1 ? "visible" : "hidden");
      return;
    case PropertyKind.LineHeight:
      node.dom.style.lineHeight = valF > 0 ? String(valF) : "normal";
      return;
    default:
      // `isKnownNumericProperty` を先に通しているので、ここには来ない想定。
      console.error(`[biwa] unhandled numeric ui property: ${kind}`);
  }

  // unused: val_i1 / val_i2 は現行の数値 property (すべて非負) では使わないが、
  // 符号付きの位置指定などを足すときのために syscall のシグネチャには残してある。
  void valI1;
  void valI2;
}

/** `align` の値 (`align-items`)。 */
const ALIGN_VALUES = ["flex-start", "center", "flex-end", "stretch"];
/** `justify` の値 (`justify-content`)。 */
const JUSTIFY_VALUES = ["flex-start", "center", "flex-end", "space-between", "space-around", "space-evenly"];

function isFlexContainer(node: UiNode): boolean {
  return node.kind === ElementKind.Box;
}

/** 枠線の太さ・角丸。percent は受け付けない (0 にする。ネイティブと同じ)。 */
function nonPercentSizeToCss(unit: number, value: number): string {
  return unit === Unit.Percent ? "0" : sizeToCss(unit, value);
}

function sizeToCss(unit: number, value: number): string {
  switch (unit) {
    case Unit.Vw:
      return `${value}vw`;
    case Unit.Vh:
      return `${value}vh`;
    case Unit.Percent:
      return `${value}%`;
    default:
      console.error(`[biwa] unknown ui size unit: ${unit}`);
      return "0";
  }
}

/** `parent` の `index` 番目の子の重なりの高さ。Layers の子だけが上に積み上がる。 */
function zOfChild(parent: UiNode, index: number): number {
  return parent.kind === ElementKind.Layers ? parent.z + index : parent.z;
}

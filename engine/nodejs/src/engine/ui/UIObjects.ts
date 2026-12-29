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
import { fontRegistry, parseFontStack, type FontStack } from "./fonts";
import {
  ALL_UI_STATES,
  ElementKind,
  isKnownElementKind,
  isKnownNumericProperty,
  isKnownStringProperty,
  isStatefulProperty,
  INHERITED_PROPERTY_KINDS,
  isKeywordProperty,
  KEYWORD_VALUE,
  propertyName,
  PropertyKind,
  requiredPropertyKinds,
  requiresCorners,
  STD_OWNED_UI_STATES,
  UiState,
  Unit,
  SCROLL_ATTR,
} from "../api/ui";
import { Curve, curveAt } from "../api/transition";

/** syscall で渡された property の値そのもの。 */
interface Raw {
  kind: number;
  u: [number, number, number, number];
  i: [number, number];
  f: number;
  /** 文字列の property の値。 */
  s: string | null;
}

/** 状態ごとの値 1 つ。`slot` は値の置き場所 (同じ置き場所の値は状態ごとに 1 つ)。 */
interface Entry {
  slot: string;
  mask: number;
  raw: Raw;
}

/** 値の置き場所。背景の色と画像は同じ置き場所 (排他)、角丸は角ごと、遷移は対象ごと。 */
function slotOf(kind: number, u: readonly number[]): string {
  switch (kind) {
    case PropertyKind.BackgroundColor:
    case PropertyKind.BackgroundImage:
      return "bg";
    case PropertyKind.CornerRadius:
      return `corner:${u[1] === 0 ? 15 : u[1] & 15}`;
    case PropertyKind.Transition:
      return `tr:${u[0]}`;
    default:
      return `k:${kind}`;
  }
}

/** 状態の優先順位 (重なったときに勝つ順)。disabled > active > focus > hover > checked。 */
const STATE_RANK: Record<number, number> = {
  [UiState.Disabled]: 5,
  [UiState.Active]: 4,
  [UiState.Focus]: 3,
  [UiState.Hover]: 2,
  [UiState.Checked]: 1,
};

/** 指定の強さ。含むビットが多いほど強く、同じ数なら優先順位の高いビットを含むほうが強い。 */
function specificity(mask: number): number {
  let count = 0;
  let ranks = 0;
  for (let bit = 1; bit <= 16; bit <<= 1) {
    if (mask & bit) {
      count += 1;
      ranks += 1 << STATE_RANK[bit];
    }
  }
  return count * 1024 + ranks;
}

/** 遷移の対象の property kind → CSS の property 名 (補間できるものだけ)。 */
const TRANSITION_CSS: Record<number, string> = {
  [PropertyKind.Width]: "width",
  [PropertyKind.Height]: "height",
  [PropertyKind.MarginLeft]: "margin-left",
  [PropertyKind.MarginRight]: "margin-right",
  [PropertyKind.MarginTop]: "margin-top",
  [PropertyKind.MarginBottom]: "margin-bottom",
  [PropertyKind.PaddingLeft]: "padding-left",
  [PropertyKind.PaddingRight]: "padding-right",
  [PropertyKind.PaddingTop]: "padding-top",
  [PropertyKind.PaddingBottom]: "padding-bottom",
  [PropertyKind.BackgroundColor]: "background-color",
  [PropertyKind.TextSize]: "font-size",
  [PropertyKind.TextWeight]: "font-weight",
  [PropertyKind.TextColor]: "color",
  [PropertyKind.BorderWidth]: "border-width",
  [PropertyKind.BorderColor]: "border-color",
  [PropertyKind.CornerRadius]: "border-radius",
  [PropertyKind.LineHeight]: "line-height",
  [PropertyKind.Opacity]: "opacity",
  [PropertyKind.Scale]: "scale",
};

/** 曲線を CSS の `linear()` にする (ネイティブと同じ式を標本にする)。 */
const easingCache = new Map<number, string>();
function cssEasing(curve: number): string {
  if (curve === Curve.Linear) return "linear";
  let css = easingCache.get(curve);
  if (css === undefined) {
    const points: string[] = [];
    const n = 24;
    for (let k = 0; k <= n; k++) points.push(curveAt(curve, k / n).toFixed(4));
    css = `linear(${points.join(", ")})`;
    easingCache.set(curve, css);
  }
  return css;
}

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
  /** 状態ごとの property の値 (設定した順。同じ置き場所・同じ状態の値は置き換えて末尾に回す)。 */
  entries: Entry[];
  /** 付いている状態 (ビットの和)。 */
  states: number;
  /** 置き場所ごとの、今当てている値。 */
  targets: Map<string, Raw>;
  /** 今当てている CSS の `transition`。 */
  transition: string;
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
  /** focus の付いた要素 (ウィンドウ全体で 1 つ)。 */
  private focused: UiNode | null = null;
  /** hover・active の付いた要素 (ポインタの下・つかんだ要素とその祖先)。 */
  private hovered: UiNode[] = [];
  private actived: UiNode[] = [];
  /** 木か property が変わった (ポインタの下の要素を決め直す)。 */
  private dirty = false;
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
   * `visibility: hidden` の部分木は当たらない。`overflow` が visible でない要素の子は、その padding box の外では当たらない。
   */
  hitTest(clientX: number, clientY: number): number | null {
    let best: UiNode | null = null;
    const visit = (node: UiNode, clipped: boolean): void => {
      if (node.hidden) return;
      const r = node.dom.getBoundingClientRect();
      const inside = clientX >= r.left && clientX < r.right && clientY >= r.top && clientY < r.bottom;
      // 子が親の外にはみ出すこともあるので、外でも子は見る。
      if (inside && !clipped && node.kind !== ElementKind.Window) best = node;
      let clipChildren = clipped;
      if (!clipped && clipsChildren(node.dom)) {
        // padding box (枠線の内側) の外は切られている。
        const left = r.left + node.dom.clientLeft;
        const top = r.top + node.dom.clientTop;
        clipChildren =
          clientX < left || clientY < top || clientX >= left + node.dom.clientWidth || clientY >= top + node.dom.clientHeight;
      }
      for (const child of node.children) visit(child, clipChildren);
    };
    for (const node of this.nodes.values()) {
      if (node.kind === ElementKind.Window) visit(node, false);
    }
    return best === null ? null : (best as UiNode).id;
  }

  /**
   * (`clientX`, `clientY`) の下の、スクロールできるいちばん内側の箱 (`overflow: scroll` で中身がはみ出しているもの) を
   * `dy` [px] スクロールする。あれば `true` (ホイールは std に渡さない。ネイティブと同じ規則)。
   */
  scrollAt(clientX: number, clientY: number, dy: number): boolean {
    const id = this.hitTest(clientX, clientY);
    let node = id === null ? undefined : this.nodes.get(id);
    while (node !== undefined) {
      const dom = node.dom;
      if (dom.hasAttribute(SCROLL_ATTR) && dom.scrollHeight > dom.clientHeight) {
        dom.scrollTop += dy;
        // 中身が動いたので、ポインタの下の要素を決め直す。
        this.dirty = true;
        return true;
      }
      node = node.parent ?? undefined;
    }
    return false;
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
      entries: [],
      states: 0,
      targets: new Map(),
      transition: "",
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

  /**
   * property を設定する (`sys_ui_set_property`、ABI 10)。`state` はその値を使う状態 (0 はふつう)。
   * 文字列の property では `valU1` が文字列 (Worker が decode したもの)。
   */
  setProperty(
    id: number,
    state: number,
    kind: number,
    valU1: number | string,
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
    const isString = isKnownStringProperty(kind);
    if (!isString && !isKnownNumericProperty(kind)) {
      console.error(`[biwa] unknown ui property: ${kind}`);
      return;
    }
    if ((state & ~ALL_UI_STATES) !== 0) {
      console.error(`[biwa] unknown ui state ${state} (ui element ${id})`);
      return;
    }
    if (state !== 0 && !isStatefulProperty(kind)) {
      console.error(`[biwa] ui property ${kind} cannot have a value per state (ui element ${id})`);
      return;
    }
    if (valI1 === KEYWORD_VALUE) {
      if (!isKeywordProperty(kind)) {
        console.error(`[biwa] "${propertyName(kind)}" cannot take a keyword value (ui element ${id})`);
        return;
      }
      if (node.kind === ElementKind.Window && INHERITED_PROPERTY_KINDS.has(kind)) {
        throw new UiContractError(`Window has no parent to inherit "${propertyName(kind)}" from (ui element ${id})`);
      }
    } else if (valI1 !== 0) {
      console.error(`[biwa] unknown value form ${valI1} for "${propertyName(kind)}" on ui element ${id}`);
      return;
    }
    const text = isString && valI1 !== KEYWORD_VALUE ? String(valU1) : null;
    if (kind === PropertyKind.Id) {
      this.setId(node, text ?? "");
      return;
    }
    const u: [number, number, number, number] = [isString ? 0 : Number(valU1), valU2, valU3, valU4];
    const raw: Raw = { kind, u, i: [valI1, valI2], f: valF, s: text };
    const slot = slotOf(kind, u);
    node.entries = node.entries.filter((e) => !(e.slot === slot && e.mask === state));
    node.entries.push({ slot, mask: state, raw });
    this.restyle(node);
  }

  /**
   * std が持つ状態 (focus・disabled・checked) を付け外しする (`sys_ui_set_state`、ABI 10)。
   * focus はウィンドウ全体で 1 つで、別の要素に付けると前の要素からは外れる。
   */
  setState(id: number, state: number, on: boolean): void {
    const node = this.nodes.get(id);
    if (node === undefined) {
      console.error(`[biwa] no such ui element: ${id}`);
      return;
    }
    if ((state & ~STD_OWNED_UI_STATES) !== 0) {
      console.error(`[biwa] ui state ${state} cannot be set by the game (ui element ${id})`);
      return;
    }
    if (state & UiState.Focus) {
      if (on) {
        const old = this.focused;
        this.focused = node;
        if (old !== null && old !== node) this.setBits(old, UiState.Focus, false);
      } else if (this.focused === node) {
        this.focused = null;
      }
    }
    this.setBits(node, state, on);
  }

  /** ポインタの下の要素 (`hover`) とつかんだ要素 (`active`) を決める。それぞれ祖先にも付く。 */
  setPointerTargets(hover: number | null, active: number | null): void {
    const chain = (id: number | null): UiNode[] => {
      const out: UiNode[] = [];
      for (let n = id === null ? null : (this.nodes.get(id) ?? null); n !== null; n = n.parent) out.push(n);
      return out;
    };
    const hovered = chain(hover);
    const actived = chain(active);
    const pairs: [UiNode[], UiNode[], number][] = [
      [this.hovered, hovered, UiState.Hover],
      [this.actived, actived, UiState.Active],
    ];
    this.hovered = hovered;
    this.actived = actived;
    for (const [old, now, bit] of pairs) {
      for (const n of old) if (!now.includes(n)) this.setBits(n, bit, false);
      for (const n of now) if (!old.includes(n)) this.setBits(n, bit, true);
    }
  }

  /** 木か property が変わってから、ポインタの下の要素を決め直していないか (呼ぶと戻る)。 */
  takeDirty(): boolean {
    const d = this.dirty;
    this.dirty = false;
    return d;
  }

  private setBits(node: UiNode, bits: number, on: boolean): void {
    const before = node.states;
    node.states = on ? node.states | bits : node.states & ~bits;
    if (node.states !== before) this.restyle(node);
  }

  /** 状態 `states` のときに置き場所 `slot` で使う値。 */
  private resolve(node: UiNode, slot: string, states: number): Raw | null {
    let best: Entry | null = null;
    for (const e of node.entries) {
      if (e.slot !== slot || (e.mask & ~states) !== 0) continue;
      if (best === null || specificity(e.mask) > specificity(best.mask)) best = e;
    }
    return best?.raw ?? null;
  }

  /**
   * 値か状態が変わった。使う値を決め直して当てる。
   *
   * 遷移は CSS の `transition` に任せる。値を変える前に、移った先の状態の遷移を当てておく (同じ処理の中で
   * 書けば、ブラウザは新しい `transition` で補間する)。木に積む前の要素や最初の表示では補間されない (CSS と同じ)。
   */
  private restyle(node: UiNode): void {
    this.dirty = true;
    let states = node.states;
    if (states & UiState.Disabled) states &= ~(UiState.Hover | UiState.Active | UiState.Focus);
    const slots: string[] = [];
    for (const e of node.entries) if (!slots.includes(e.slot)) slots.push(e.slot);

    // 遷移 (移った先の状態のもの)。
    const transitions: string[] = [];
    for (const slot of slots) {
      if (!slot.startsWith("tr:")) continue;
      const t = this.resolve(node, slot, states);
      const css = t === null ? undefined : TRANSITION_CSS[t.u[0]];
      if (t === null || css === undefined || t.u[1] === Curve.None || t.u[2] <= 0) continue;
      transitions.push(`${css} ${t.u[2]}ms ${cssEasing(t.u[1])}`);
    }
    const transition = transitions.join(", ");
    if (transition !== node.transition) {
      node.transition = transition;
      node.dom.style.transition = transition;
    }

    let corners = false;
    for (const slot of slots) {
      if (slot.startsWith("tr:")) continue;
      const next = this.resolve(node, slot, states);
      const prev = node.targets.get(slot) ?? null;
      if (next === prev) continue;
      if (next === null) node.targets.delete(slot);
      else node.targets.set(slot, next);
      if (slot.startsWith("corner:")) {
        corners = true;
      } else if (next === null) {
        this.resetSlot(node, slot);
      } else {
        this.applyRaw(node, next);
      }
    }
    // 角丸は角が重なりうるので、設定した順に当て直す。
    if (corners) {
      const style = node.dom.style;
      style.borderTopLeftRadius = style.borderTopRightRadius = "";
      style.borderBottomRightRadius = style.borderBottomLeftRadius = "";
      for (const slot of slots) {
        const raw = slot.startsWith("corner:") ? node.targets.get(slot) : undefined;
        if (raw !== undefined) this.applyRaw(node, raw);
      }
    }
  }

  /** 値を 1 つ当てる。 */
  private applyRaw(node: UiNode, raw: Raw): void {
    // キーワードの値 (auto・親の値・文字の色) は、CSS の値を外したときと同じ (`resetSlot`)。
    if (raw.i[0] === KEYWORD_VALUE) {
      this.resetSlot(node, slotOf(raw.kind, raw.u));
      return;
    }
    if (raw.s !== null) {
      this.applyStringProperty(node, raw.kind, raw.s);
      return;
    }
    const [u1, u2, u3, u4] = raw.u;
    switch (raw.kind) {
      case PropertyKind.Visibility:
        // 子は `visibility` を受け継ぐ (子に `visible` を明示しない限り)。collapsed は場所も取らない。
        node.hidden = u1 !== 0;
        node.dom.style.visibility = u1 === 1 ? "hidden" : "";
        // collapsed をやめたら、作ったときの `display` (`createDom`) に戻す。
        node.dom.style.display = u1 === 2 ? "none" : node.baseDisplay;
        // 見えるようになった。中の end に寄せるスクロールする箱を、いちばん下にする。
        if (u1 === 0) scrollEndAnchoredWithin(node.dom);
        return;
      case PropertyKind.Transition:
        return;
      case PropertyKind.Opacity:
        node.dom.style.opacity = String(Math.min(Math.max(raw.f, 0), 1));
        return;
      case PropertyKind.Scale:
        node.dom.style.scale = String(Math.max(raw.f, 0));
        return;
      default:
        applyNumericProperty(node, raw.kind, u1, u2, u3, u4, raw.i[0], raw.i[1], raw.f);
    }
  }

  /**
   * 置き場所の CSS の値を外す。キーワードの値 (auto・親の値・文字の色) を当てるとき、と、状態の値だけがあって
   * どの値も当たらなくなったとき (std はふつうの値を必ず送るので、ふつうは起こらない)。
   */
  private resetSlot(node: UiNode, slot: string): void {
    const style = node.dom.style;
    if (slot === "bg") {
      style.backgroundColor = "";
      if (node.kind !== ElementKind.Image) style.backgroundImage = "";
      return;
    }
    const kind = Number(slot.slice(2));
    switch (kind) {
      case PropertyKind.Width: style.width = ""; return;
      case PropertyKind.Height: style.height = ""; return;
      case PropertyKind.MarginLeft: style.marginLeft = ""; return;
      case PropertyKind.MarginRight: style.marginRight = ""; return;
      case PropertyKind.MarginTop: style.marginTop = ""; return;
      case PropertyKind.MarginBottom: style.marginBottom = ""; return;
      case PropertyKind.PaddingLeft: style.paddingLeft = ""; return;
      case PropertyKind.PaddingRight: style.paddingRight = ""; return;
      case PropertyKind.PaddingTop: style.paddingTop = ""; return;
      case PropertyKind.PaddingBottom: style.paddingBottom = ""; return;
      case PropertyKind.TextSize: style.fontSize = ""; return;
      case PropertyKind.TextWeight: style.fontWeight = ""; return;
      case PropertyKind.TextColor: style.color = ""; return;
      case PropertyKind.TextAlign: style.textAlign = ""; return;
      case PropertyKind.BorderWidth: style.borderWidth = ""; style.borderStyle = ""; return;
      case PropertyKind.BorderColor: style.borderColor = ""; return;
      case PropertyKind.LineHeight: style.lineHeight = ""; return;
      case PropertyKind.TextOverflow: style.removeProperty("--biwa-text-overflow"); return;
      case PropertyKind.Opacity: style.opacity = ""; return;
      case PropertyKind.Scale: style.scale = ""; return;
      case PropertyKind.Text:
        if (node.textEl !== null) node.textEl.textContent = "";
        return;
      case PropertyKind.TextFont:
        node.font = null;
        style.fontFamily = "";
        this.refreshFontGates();
        return;
      case PropertyKind.Image:
        style.backgroundImage = "";
        return;
      default:
        // 状態ごとの値を持てない property はここに来ない (ふつうの値は常に当たる)。
        return;
    }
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
    checkComplete(parent);
    checkComplete(child);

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

  /** 自分か祖先の `text_font` (Window が必ず持つ。std が送る)。付いていない要素なら `null`。 */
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
    this.dirty = true;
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
    if (this.focused === node) this.focused = null;
    this.hovered = this.hovered.filter((n) => n !== node);
    this.actived = this.actived.filter((n) => n !== node);
    this.nodes.delete(node.id);
    this.dirty = true;
  }

  private applyStringProperty(node: UiNode, kind: number, valS: string): void {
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
      // はみ出した文字を切るかは `text_overflow` (切るのは文字だけで、子は切らない)。flex の中で小さくなれる。
      node.textEl.style.overflow = "var(--biwa-text-overflow, hidden)";
      node.textEl.style.minHeight = "0";
      node.textEl.style.minWidth = "0";
      // 改行と空白はそのまま出し、幅で折り返す (ネイティブと同じ)。
      node.textEl.style.whiteSpace = "pre-wrap";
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
        // 文字の書式 (大きさ・色・書体・行の高さなど) は std が必ず送る (ランタイムは既定の値を持たない。ABI 18)。
      });
    case ElementKind.Page:
      // 親いっぱいに広がる。どの Page を見せるかは std が `visibility` で決める。
      return styled(document.createElement("div"), {
        position: "absolute",
        inset: "0",
      });
    case ElementKind.Box:
      // flex の箱。並べる向きは `Direction` (std が必ず送る)。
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
      // 中に Message Window (`TextBox`) を 1 つ入れる縦の flex の箱。TextBox (本文の塊) を `align` で横に、
      // `justify` で縦に置く (縦は TextBox の auto margin で置く。はみ出したら上に寄る。ネイティブと同じ)。
      // 大きさ・背景・余白は property が決める。padding を足しても
      // width / height で決めた枠の大きさが変わらないよう border-box にする。
      return styled(document.createElement("div"), {
        position: "relative",
        display: "flex",
        flexDirection: "column",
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
      if (node.kind === ElementKind.MessageArea) {
        // 子が 1 つの justify-content と同じ置き方を、はみ出したときに上に寄る auto margin で行う。
        if (node.textBox !== null) placeMessageBlock(node.textBox.element, valU1);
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
    case PropertyKind.Overflow:
    case PropertyKind.ScrollAnchor: {
      if (
        node.kind !== ElementKind.Box &&
        node.kind !== ElementKind.HorizontalGrid &&
        node.kind !== ElementKind.MessageArea
      ) {
        console.error(
          `[biwa] "overflow" and "scroll_anchor" are only meaningful on Box, HorizontalGrid and MessageArea (ui element ${node.id})`,
        );
        return;
      }
      if (kind === PropertyKind.Overflow) setOverflow(node.dom, valU1);
      else setScrollAnchor(node.dom, valU1 === 1);
      return;
    }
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

/**
 * 置く要素に、種類ごとに要る property (`requiredPropertyKinds`) のふつうの状態の値が揃っているかを確かめる (ABI 18)。
 * ランタイムは property の既定の値を持たないので、足りなければ std の誤り。
 */
function checkComplete(node: UiNode): void {
  const base = new Set(node.entries.filter((e) => e.mask === 0).map((e) => e.slot));
  const missing = requiredPropertyKinds(node.kind)
    .filter((k) => !base.has(slotOf(k, [0, 0, 0, 0])))
    .map(propertyName);
  if (requiresCorners(node.kind)) {
    let corners = 0;
    for (const slot of base) if (slot.startsWith("corner:")) corners |= Number(slot.slice(7));
    if ((corners & 15) !== 15) missing.push("corner_radius");
  }
  if (missing.length > 0) {
    throw new UiContractError(
      `ui element ${node.id} is placed without ${missing.join(", ")}; ` +
      "the runtime has no default values, std must set every property",
    );
  }
}

function isFlexContainer(node: UiNode): boolean {
  return node.kind === ElementKind.Box || node.kind === ElementKind.MessageArea;
}

/**
 * MessageArea の本文の塊 (`TextBox`) を縦に置く (`justify` の値)。子が 1 つなので between は始め、
 * around・evenly は中央と同じ。auto margin は余りが無ければ 0 になるので、はみ出した本文は上から出る。
 */
function placeMessageBlock(el: HTMLElement, justify: number): void {
  const center = justify === 1 || justify === 4 || justify === 5;
  el.style.marginTop = center || justify === 2 ? "auto" : "";
  el.style.marginBottom = center ? "auto" : "";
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

// ---- スクロール (`overflow` / `scroll_anchor`。ABI 11) ----
//
// ネイティブ (`crates/core/src/engine.rs`) と同じ規則にする。
// - scroll は縦にスクロールし、横ははみ出した分を切る。スクロールする箱の子は縮めない (flex-shrink: 0)。
// - ホイールはブラウザがスクロールする。スクロールできる箱の上で回したものは std に渡さない (`api/event.ts`)。
// - end に寄せる箱は、見えるようになったときと、いちばん下にいる間に中身が変わったときに、いちばん下を見せる。

const SCROLL_END_ATTR = "data-biwa-scroll-end";

interface ScrollState {
  anchorEnd: boolean;
  atEnd: boolean;
  observers: { resize: ResizeObserver; mutation: MutationObserver } | null;
}

const scrollStates = new WeakMap<HTMLElement, ScrollState>();

function scrollState(dom: HTMLElement): ScrollState {
  let st = scrollStates.get(dom);
  if (st === undefined) {
    st = { anchorEnd: false, atEnd: true, observers: null };
    scrollStates.set(dom, st);
    dom.addEventListener(
      "scroll",
      () => {
        const s = scrollStates.get(dom);
        if (s !== undefined) s.atEnd = dom.scrollTop + dom.clientHeight >= dom.scrollHeight - 1;
      },
      { passive: true },
    );
  }
  return st;
}

let scrollStyleInstalled = false;

function installScrollStyle(): void {
  if (scrollStyleInstalled) return;
  scrollStyleInstalled = true;
  const style = document.createElement("style");
  style.textContent =
    `[${SCROLL_ATTR}] > * { flex-shrink: 0; }\n` +
    `[${SCROLL_ATTR}] { scrollbar-width: thin; scrollbar-color: rgba(255, 255, 255, 0.55) transparent; }`;
  document.head.appendChild(style);
}

function setOverflow(dom: HTMLElement, value: number): void {
  if (value === 2) {
    installScrollStyle();
    dom.style.overflowX = "hidden";
    dom.style.overflowY = "auto";
    dom.setAttribute(SCROLL_ATTR, "");
    scrollState(dom);
    refreshScrollObservers(dom);
  } else {
    dom.style.overflowX = dom.style.overflowY = value === 1 ? "hidden" : "";
    dom.removeAttribute(SCROLL_ATTR);
    refreshScrollObservers(dom);
  }
}

function setScrollAnchor(dom: HTMLElement, end: boolean): void {
  const st = scrollState(dom);
  st.anchorEnd = end;
  if (end) dom.setAttribute(SCROLL_END_ATTR, "");
  else dom.removeAttribute(SCROLL_END_ATTR);
  refreshScrollObservers(dom);
  if (end) scrollToEnd(dom);
}

/** end に寄せるスクロールする箱だけ、中身と大きさの変化を見る。 */
function refreshScrollObservers(dom: HTMLElement): void {
  const st = scrollState(dom);
  const wanted = st.anchorEnd && dom.hasAttribute(SCROLL_ATTR);
  if (wanted && st.observers === null) {
    const follow = (): void => {
      const s = scrollStates.get(dom);
      if (s !== undefined && s.anchorEnd && s.atEnd) scrollToEnd(dom);
    };
    const resize = new ResizeObserver(follow);
    resize.observe(dom);
    const mutation = new MutationObserver(follow);
    mutation.observe(dom, { childList: true, subtree: true, characterData: true });
    st.observers = { resize, mutation };
  } else if (!wanted && st.observers !== null) {
    st.observers.resize.disconnect();
    st.observers.mutation.disconnect();
    st.observers = null;
  }
}

/** 子を padding box で切る要素か (`overflow` が visible でない)。 */
function clipsChildren(dom: HTMLElement): boolean {
  return dom.style.overflowY !== "" && dom.style.overflowY !== "visible";
}

function scrollToEnd(dom: HTMLElement): void {
  dom.scrollTop = dom.scrollHeight;
  const st = scrollStates.get(dom);
  if (st !== undefined) st.atEnd = true;
}

/** `root` とその中の、end に寄せるスクロールする箱をいちばん下にする (見えるようになったとき)。 */
function scrollEndAnchoredWithin(root: HTMLElement): void {
  if (root.hasAttribute(SCROLL_END_ATTR)) scrollToEnd(root);
  for (const el of root.querySelectorAll<HTMLElement>(`[${SCROLL_END_ATTR}]`)) scrollToEnd(el);
}

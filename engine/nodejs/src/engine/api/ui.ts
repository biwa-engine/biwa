/**
 * UI syscall の kind 番号と、その実装への合流点。
 *
 * Element kind / property kind の番号は std (`library/std/src/game/runtime.biwa` と `runtime/*.biwa`)
 * との唯一の合意点である。wasm 側の std はこれを `.wat` に直書きするので、
 * 写し間違いは `UIObjects` が名指しで叱る (`isKnownElementKind` などを経由する)。
 * この番号表自体は `Param` / `Curve` (`api/transition.ts`) と同じ役割である。
 *
 * 設計は `docs/ui-api.md`、実装方針は `docs/ui-api-impl-status.md` にある。
 */

import { engine } from "./context";

/** UI Element の種類。 */
export const ElementKind = {
  Window: 0,
  Page: 1,
  /**
   * flex の箱 (CSS の `display: flex` の div)。子をいくつでも持ち、`Direction` で横 (row) か縦 (column) に並べる。
   * 文字を持てば子より前に置く。
   */
  Box: 2,
  // 3 (Link)・11 (ScenePage)・12 (SceneStartButton) は ABI 7 で無くなった (std の部品になった)。
  // 4 (Horizontal)・5 (Vertical) は ABI 8 で Box にまとめた (`Direction`)。
  HorizontalGrid: 6,
  /** std 側の型名は `UiImage` (`std::game::image::Image` との衝突を避けるため)。 */
  Image: 7,
  /**
   * Canvas API の出力先。std の `GameCanvas` がこの ui_id を持つ。
   * 子は持てない。
   */
  Canvas: 8,
  /**
   * Content API (ノベル表現) の出力先。Message Window (`TextBox`) を 1 つ持つ。
   * std の `GameMessageArea` がこの ui_id を持つ。子は持てない。
   */
  MessageArea: 9,
  /**
   * 子を重ねる Element。子は Layers の親の中にいるのと同じように配置され
   * (x / y 方向には互いに干渉しない)、push された順に上に積み上がる。
   */
  Layers: 10,
  // Button はまだ実装しない (`docs/ui-api.md`)。
} as const;

const KNOWN_ELEMENT_KINDS = new Set<number>(Object.values(ElementKind));

export function isKnownElementKind(kind: number): boolean {
  return KNOWN_ELEMENT_KINDS.has(kind);
}

/**
 * UI property の種類。
 *
 * どれも `sys_ui_set_property` で運ぶ (ABI 10)。100 番台は値が文字列のもので、
 * 文字列の `(ptr, len)` は `u1` / `u2` で渡され、Worker が kind を見て JS の文字列にする (`contract.ts` の `KINDED_STRING_ARGS`)。
 */
export const PropertyKind = {
  // --- sys_ui_set_property (数値: val_u1..4 / val_i1..2 / val_f) ---
  /** unit: val_u1, value: val_f。 */
  Width: 0,
  /** unit: val_u1, value: val_f。 */
  Height: 1,
  /** unit: val_u1, value: val_f。 */
  MarginLeft: 2,
  MarginRight: 3,
  MarginTop: 4,
  MarginBottom: 5,
  PaddingLeft: 6,
  PaddingRight: 7,
  PaddingTop: 8,
  PaddingBottom: 9,
  /** r, g, b, a (0〜255) を val_u1..val_u4 に積む。1 語にパックしない (`docs/media-syscall-wasm.md` と同じ理由)。 */
  BackgroundColor: 10,
  /** HorizontalGrid の列数。val_u1 だけを使う。 */
  Column: 11,
  /** unit: val_u1, value: val_f。 */
  TextSize: 12,
  /** 100〜900。val_u1 だけを使う (Content API の TextWeight と同じ規約)。 */
  TextWeight: 13,
  /** r, g, b, a (0〜255) を val_u1..val_u4 に積む。BackgroundColor と同じ理由。 */
  TextColor: 14,
  // 15〜17 (Window の ScenePage・ScenePage の出力先) は ABI 7 で無くなった。
  /**
   * 見えるか。val_u1 が 0 なら visible、1 なら hidden (描かず、当たらない。場所は占める)、
   * 2 なら collapsed (場所も取らない。CSS の `display: none`)。子は受け継ぐ。
   */
  Visibility: 18,
  /** 文字の揃え。val_u1 が 0 = left、1 = center、2 = right。子は受け継ぐ。 */
  TextAlign: 19,
  /** 子の交差軸の揃え (`align-items`)。val_u1 が 0 = start、1 = center、2 = end、3 = stretch。Box。 */
  Align: 20,
  /** 子の主軸の並べ方 (`justify-content`)。val_u1 が 0 = start、1 = center、2 = end、3 = space-between、4 = space-around、5 = space-evenly。 */
  Justify: 21,
  /** 枠線の太さ (大きさ。percent は 0)。四辺とも。 */
  BorderWidth: 22,
  /** 枠線の色 (val_u1..4)。キーワードの値 (`KEYWORD_VALUE`) なら文字の色 (currentColor)。 */
  BorderColor: 23,
  /**
   * 角丸の半径 (大きさ。percent は 0)。val_u2 はどの角か (1 = 左上、2 = 右上、4 = 右下、8 = 左下 の和。0 ならすべて)。
   */
  CornerRadius: 24,
  /** 行の高さ。val_f が文字の大きさに対する倍率 (0 以下なら normal)。子は受け継ぐ。 */
  LineHeight: 25,
  /** Box の並べる向き。val_u1 が 0 = column (縦)、1 = row (横)。 */
  Direction: 26,
  /** はみ出した文字をどうするか。val_u1 が 0 = hidden (切る)、1 = visible。子は受け継ぐ。 */
  TextOverflow: 27,
  /**
   * 遷移 (ABI 10)。val_u1 = 対象の property kind、val_u2 = 曲線 (`Curve` の一度限りのもの)、val_u3 = 時間 [ms]。
   * 対象ごとに値を持つ。移った先の状態のものを使う (CSS の `transition` と同じ)。
   */
  Transition: 28,
  /** 不透明度。val_f (0〜1)。子も含めて薄くする。 */
  Opacity: 29,
  /** 拡大。val_f (倍率)。中央を中心に、子も含めて描く大きさを変える (レイアウトは変えない。CSS の `scale`)。 */
  Scale: 30,
  /**
   * 子がはみ出したときの扱い (ABI 11)。val_u1 が 0 = visible、1 = hidden (padding box の外を切る)、
   * 2 = scroll (縦にスクロール。横は切る)。Box・HorizontalGrid。スクロールする箱の子は縮めない。
   */
  Overflow: 31,
  /**
   * スクロールの寄せ方 (ABI 11)。val_u1 が 0 = start、1 = end。end なら、見えるようになったときと、
   * いちばん下にいる間に中身が変わったときに、いちばん下を見せる。
   */
  ScrollAnchor: 32,

  // --- 文字列 (u1 / u2 で渡され、Worker が文字列にする) ---
  // 100 (Page の id)・101 (Link の行き先) は ABI 7 で無くなった。
  /** Box に表示する文字列。 */
  Text: 102,
  /** CSS の font-family としてそのまま使うフォント名。 */
  TextFont: 103,
  /** 背景画像のパス (`assets/` 基準)。BackgroundColor とは排他 (std 側で保証する)。 */
  BackgroundImage: 104,
  /** `Image` Element が表示する画像のパス (`assets/` 基準)。 */
  Image: 105,
  /**
   * すべての Element が持てる任意の識別子。
   *
   * `docs/ui-api.md` の Page の `canvas`/`message_area` property (Step3) や、
   * ホストから ui_id を引く仕組みの土台になる。id からその Element の
   * ui_id を引けるようにするのがエンジン側の `UIObjects` の役目である。
   */
  Id: 106,
  // 107〜109 は欠番 (以前は文字列の id で scene の出力先と scene の Page を指していた。今は ScenePage)。
} as const;

/**
 * `val_i1` がこの値なら、数ではなくキーワードの値 (ABI 18)。Width・Height は auto、受け継ぐ property
 * (`INHERITED_PROPERTY_KINDS`) は親の値、BorderColor は文字の色 (currentColor)。ほかの property では誤り。
 */
export const KEYWORD_VALUE = 1;

/** 子に受け継ぐ property (キーワードの値が「親の値」になる)。Window では受け継げない。 */
export const INHERITED_PROPERTY_KINDS = new Set<number>([
  PropertyKind.TextSize,
  PropertyKind.TextWeight,
  PropertyKind.TextColor,
  PropertyKind.TextFont,
  PropertyKind.TextAlign,
  PropertyKind.LineHeight,
  PropertyKind.TextOverflow,
]);

/** キーワードの値を取れる property。 */
export function isKeywordProperty(kind: number): boolean {
  return INHERITED_PROPERTY_KINDS.has(kind) ||
    kind === PropertyKind.Width || kind === PropertyKind.Height || kind === PropertyKind.BorderColor;
}

const BOX_PROPERTY_KINDS: readonly number[] = [
  PropertyKind.Width,
  PropertyKind.Height,
  PropertyKind.MarginLeft,
  PropertyKind.MarginRight,
  PropertyKind.MarginTop,
  PropertyKind.MarginBottom,
  PropertyKind.PaddingLeft,
  PropertyKind.PaddingRight,
  PropertyKind.PaddingTop,
  PropertyKind.PaddingBottom,
  PropertyKind.BackgroundColor,
  PropertyKind.BorderWidth,
  PropertyKind.BorderColor,
  PropertyKind.Opacity,
  PropertyKind.Scale,
  PropertyKind.Visibility,
];

/**
 * 要素を置く前に (`push_child` で) ふつうの状態の値が揃っていなければならない property (ABI 18)。
 * ランタイムは property の既定の値を持たない。値はすべて std が決めて送る。角丸は角ごとに見る (`requiresCorners`)。
 */
export function requiredPropertyKinds(kind: number): number[] {
  const text = [...INHERITED_PROPERTY_KINDS];
  switch (kind) {
    case ElementKind.Window:
    case ElementKind.Layers:
      return text;
    case ElementKind.Page:
      return [PropertyKind.BackgroundColor, PropertyKind.Visibility, ...text];
    case ElementKind.Box:
      return [...BOX_PROPERTY_KINDS, ...text, PropertyKind.Align, PropertyKind.Justify, PropertyKind.Overflow,
        PropertyKind.ScrollAnchor, PropertyKind.Direction];
    case ElementKind.HorizontalGrid:
      return [...BOX_PROPERTY_KINDS, ...text, PropertyKind.Overflow, PropertyKind.ScrollAnchor, PropertyKind.Column];
    case ElementKind.MessageArea:
      return [...BOX_PROPERTY_KINDS, ...text, PropertyKind.Align, PropertyKind.Justify, PropertyKind.Overflow,
        PropertyKind.ScrollAnchor];
    case ElementKind.Image:
      return BOX_PROPERTY_KINDS.filter((k) => k !== PropertyKind.BackgroundColor);
    case ElementKind.Canvas:
      return [...BOX_PROPERTY_KINDS];
    default:
      return [];
  }
}

/** 角丸を角ごとに持たなければならない種類か。 */
export function requiresCorners(kind: number): boolean {
  return kind !== ElementKind.Window && kind !== ElementKind.Layers && kind !== ElementKind.Page;
}

/** property の名前 (誤りの文に使う)。 */
export function propertyName(kind: number): string {
  if (kind === PropertyKind.BackgroundImage) return "background";
  for (const [name, value] of Object.entries(PropertyKind)) {
    if (value === kind) {
      return name === "BackgroundColor" ? "background" : name.replace(/[A-Z]/g, (c, i) => (i > 0 ? "_" : "") + c.toLowerCase());
    }
  }
  return "unknown";
}

/** スクロールする箱 (`overflow: scroll`) の DOM の印。`api/event.ts` がホイールを std に渡すかを見る。 */
export const SCROLL_ATTR = "data-biwa-scroll";

const NUMERIC_PROPERTY_KINDS = new Set<number>([
  PropertyKind.Width,
  PropertyKind.Height,
  PropertyKind.MarginLeft,
  PropertyKind.MarginRight,
  PropertyKind.MarginTop,
  PropertyKind.MarginBottom,
  PropertyKind.PaddingLeft,
  PropertyKind.PaddingRight,
  PropertyKind.PaddingTop,
  PropertyKind.PaddingBottom,
  PropertyKind.BackgroundColor,
  PropertyKind.Column,
  PropertyKind.TextSize,
  PropertyKind.TextWeight,
  PropertyKind.TextColor,
  PropertyKind.Visibility,
  PropertyKind.TextAlign,
  PropertyKind.Align,
  PropertyKind.Justify,
  PropertyKind.BorderWidth,
  PropertyKind.BorderColor,
  PropertyKind.CornerRadius,
  PropertyKind.LineHeight,
  PropertyKind.Direction,
  PropertyKind.TextOverflow,
  PropertyKind.Transition,
  PropertyKind.Opacity,
  PropertyKind.Scale,
  PropertyKind.Overflow,
  PropertyKind.ScrollAnchor,
]);

const STRING_PROPERTY_KINDS = new Set<number>([
  PropertyKind.Text,
  PropertyKind.TextFont,
  PropertyKind.BackgroundImage,
  PropertyKind.Image,
  PropertyKind.Id,
]);

export function isKnownNumericProperty(kind: number): boolean {
  return NUMERIC_PROPERTY_KINDS.has(kind);
}

export function isKnownStringProperty(kind: number): boolean {
  return STRING_PROPERTY_KINDS.has(kind);
}

/** 要素の状態のビット (ABI 10)。`sys_ui_set_property` の `state` と `sys_ui_set_state` はこの和。 */
export const UiState = {
  Hover: 1,
  Active: 2,
  Focus: 4,
  Disabled: 8,
  Checked: 16,
} as const;

/** すべての状態のビット。 */
export const ALL_UI_STATES = 31;
/** std が `sys_ui_set_state` で付け外しする状態。hover と active はランタイムが付ける。 */
export const STD_OWNED_UI_STATES = UiState.Focus | UiState.Disabled | UiState.Checked;

/** 状態ごとの値を持てる property。それ以外は `state` が 0 でなければ弾く。 */
const STATEFUL_PROPERTY_KINDS = new Set<number>([
  PropertyKind.Width,
  PropertyKind.Height,
  PropertyKind.MarginLeft,
  PropertyKind.MarginRight,
  PropertyKind.MarginTop,
  PropertyKind.MarginBottom,
  PropertyKind.PaddingLeft,
  PropertyKind.PaddingRight,
  PropertyKind.PaddingTop,
  PropertyKind.PaddingBottom,
  PropertyKind.BackgroundColor,
  PropertyKind.TextSize,
  PropertyKind.TextWeight,
  PropertyKind.TextColor,
  PropertyKind.TextAlign,
  PropertyKind.BorderWidth,
  PropertyKind.BorderColor,
  PropertyKind.CornerRadius,
  PropertyKind.LineHeight,
  PropertyKind.Transition,
  PropertyKind.Opacity,
  PropertyKind.Scale,
  PropertyKind.Text,
  PropertyKind.TextFont,
  PropertyKind.BackgroundImage,
  PropertyKind.Image,
]);

export function isStatefulProperty(kind: number): boolean {
  return STATEFUL_PROPERTY_KINDS.has(kind);
}

/**
 * `width` / `margin` などが取れる単位。
 *
 * Message Window の `Size` (`docs/content-api.md`) が vw/vh の 2 つしか
 * 持たないのと違い、UI のレイアウトでは `percent` (親要素に対する割合) も要る。
 */
export const Unit = {
  Vw: 0,
  Vh: 1,
  Percent: 2,
} as const;

// --- syscall の実装 (engine().ui への合流) ----------------------------------
//
// `vm/wasm/host.ts` がこれを呼ぶ (`api/object.ts` と同じ構造)。ui_id は Worker が採番する。
// 中断しない syscall なので、失敗してもログに出すに留める
// (呼び出し元は積んで直ちに返っているため、投げても届かない)。

/** UI Element を作る。 */
export function createUiElement(id: number, kind: number): void {
  engine().ui.create(id, kind);
}

/**
 * property を設定する (ABI 10)。`state` はその値を使う状態 (0 はふつう)。
 * 文字列の property では `valU1` が (Worker が decode した) 文字列になっている。
 */
export function setUiProperty(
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
  engine().ui.setProperty(id, state, kind, valU1, valU2, valU3, valU4, valI1, valI2, valF);
}

/** std が持つ状態 (focus・disabled・checked) を付け外しする (ABI 10)。 */
export function setUiState(id: number, state: number, on: number): void {
  engine().ui.setState(id, state, on !== 0);
}

/**
 * 子 Element を親に積む。
 *
 * 親が子を複数持てる場合は末尾に追加、1つのみ持てる場合は既存を置き換え、
 * 持てない場合は子が Element リストから削除される (`docs/ui-api.md` の Syscall 節)。
 */
export function pushUiChild(parent: number, child: number): void {
  engine().ui.pushChild(parent, child);
}

/** Element を子孫ごとツリーから外して捨てる (ABI 9)。 */
export function deleteUi(id: number): void {
  engine().ui.delete(id);
}

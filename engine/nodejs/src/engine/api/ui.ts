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
   * flex の箱 (CSS の `display: flex` の div)。子をいくつでも持ち、`Direction` で横 (row) か縦 (column。既定) に並べる。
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
 * `sys_ui_set_property` (数値だけ) と `sys_ui_set_property_with_string`
 * (文字列を伴う) のどちらで運ばれるかは kind ごとに決まっている。
 * 番号の帯を分けてあるのは、取り違えを早く見つけるための整理でしかなく、
 * syscall 自体はそれを見て振り分けているわけではない。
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
  /** 枠線の色 (val_u1..4)。無ければ文字の色 (currentColor)。 */
  BorderColor: 23,
  /**
   * 角丸の半径 (大きさ。percent は 0)。val_u2 はどの角か (1 = 左上、2 = 右上、4 = 右下、8 = 左下 の和。0 ならすべて)。
   */
  CornerRadius: 24,
  /** 行の高さ。val_f が文字の大きさに対する倍率 (0 以下なら normal)。子は受け継ぐ。 */
  LineHeight: 25,
  /** Box の並べる向き。val_u1 が 0 = column (縦。既定)、1 = row (横)。 */
  Direction: 26,
  /** はみ出した文字をどうするか。val_u1 が 0 = hidden (切る。既定)、1 = visible。子は受け継ぐ。 */
  TextOverflow: 27,

  // --- sys_ui_set_property_with_string (文字列: val_s) ---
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

/** 数値の property を設定する。 */
export function setUiProperty(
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
  engine().ui.setProperty(
    id,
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
export function setUiPropertyString(
  id: number,
  kind: number,
  valU: number,
  valI: number,
  valF: number,
  valS: string,
): void {
  engine().ui.setPropertyString(id, kind, valU, valI, valF, valS);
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

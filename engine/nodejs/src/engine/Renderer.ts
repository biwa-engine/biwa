import { Ticker } from "pixi.js";
import { LayerManager } from "./LayerManager";

/**
 * 画面 (host) と、エンジンの時計。
 *
 * canvas に描くものは出力先の UI Element `Canvas` ごとの描画先が持つ
 * (`engine/canvas/CanvasSurfaces.ts`)。ここが持つのは host の大きさと、
 * エンジン全体を駆動する唯一の Ticker である。
 */
export class Renderer {
  /** エンジンの時計。コールバックは `main.ts` の 1 つだけを登録する。 */
  readonly ticker = new Ticker();
  readonly layers: LayerManager;
  readonly host: HTMLElement;

  constructor(host: HTMLElement) {
    this.host = host;
    this.layers = new LayerManager(host);
  }

  /**
   * host の大きさを決め、時計を動かす。
   *
   * `width` / `height` は px。省略すると画面全体 (`100vw` / `100vh`) になり、
   * Biwa Language 側 (`fn main()` が `show()` する `Window`) が制御する UI の範囲が画面全体になる。
   */
  init(width?: number, height?: number): void {
    // host は拡大縮小しない。Canvas Element の中の座標は CSS の px と 1:1 で対応する。
    // 何も置かれていない所は黒く見せる (UI が出るまでも含めて)。
    this.host.style.cssText = `
      position: relative;
      width: ${width === undefined ? "100vw" : `${width}px`};
      height: ${height === undefined ? "100vh" : `${height}px`};
      overflow: hidden;
      background: #000;
    `;
    this.ticker.start();
  }

  /**
   * 読み込み中の画面を出す・外す。早送り (ロード) の間、途中の状態を見せないように host 全体を覆う:
   * 黒地の中央に白で `Now Loading...`。覆いは入力も受け止める (下の要素を押させない)。
   *
   * ネイティブ (`crates/core/src/engine.rs` の `loading_frame`) と同じ見た目にする。
   */
  setLoading(on: boolean): void {
    if (!on) {
      this.loading?.remove();
      return;
    }
    if (this.loading === undefined) {
      const el = document.createElement("div");
      el.textContent = LOADING_TEXT;
      el.dataset.biwaLoading = "";
      this.loading = el;
    }
    // 文字の大きさは host の高さに対する割合 (ネイティブと同じ)。
    this.loading.style.cssText = `
      position: absolute;
      inset: 0;
      z-index: 2147483647;
      display: flex;
      align-items: center;
      justify-content: center;
      background: #000;
      color: #fff;
      font-family: sans-serif;
      font-size: ${this.host.clientHeight * LOADING_TEXT_SIZE}px;
      white-space: nowrap;
      user-select: none;
    `;
    if (this.loading.parentElement !== this.host) this.host.appendChild(this.loading);
  }

  private loading: HTMLElement | undefined;
}

/** 読み込み中の画面の文字。 */
const LOADING_TEXT = "Now Loading...";
/** 読み込み中の画面の文字の大きさ (host の高さに対する割合)。 */
const LOADING_TEXT_SIZE = 0.04;

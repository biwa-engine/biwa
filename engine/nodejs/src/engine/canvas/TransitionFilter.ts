/**
 * 転換のシェーダ: 前の画面 (`uOldTexture`) と後の画面 (フィルタの入力) を、マスクで混ぜる。
 *
 * ネイティブの `crates/render/src/transition.wgsl` と同じ式である (片方を変えたらもう片方も)。
 * どちらも乗算済みアルファの色で混ぜる。ルール画像は暗いところから先に切り替わる。
 * フィルタを掛ける Sprite (後の画面) と前の画面・ルール画像は同じ範囲 (canvas いっぱい) なので、
 * 同じ座標 (`vFilterUv`) で読む。
 */

import { Filter, GlProgram, Matrix, Texture, UniformGroup, type FilterSystem, type RenderSurface, type Sprite, type CLEAR_OR_BOOL } from "pixi.js";
import type { TransitionView } from "./CanvasSurfaces";

const vertex = `in vec2 aPosition;
out vec2 vTextureCoord;
out vec2 vFilterUv;

uniform vec4 uInputSize;
uniform vec4 uOutputFrame;
uniform vec4 uOutputTexture;
uniform mat3 uFilterMatrix;

void main(void)
{
    vec2 position = aPosition * uOutputFrame.zw + uOutputFrame.xy;
    position.x = position.x * (2.0 / uOutputTexture.x) - 1.0;
    position.y = position.y * (2.0 * uOutputTexture.z / uOutputTexture.y) - uOutputTexture.z;
    gl_Position = vec4(position, 0.0, 1.0);
    vTextureCoord = aPosition * (uOutputFrame.zw * uInputSize.zw);
    vFilterUv = (uFilterMatrix * vec3(vTextureCoord, 1.0)).xy;
}
`;

const fragment = `in vec2 vTextureCoord;
in vec2 vFilterUv;
out vec4 finalColor;

uniform sampler2D uTexture;
uniform sampler2D uOldTexture;
uniform sampler2D uRuleTexture;
uniform float uProgress;
uniform float uKind;
uniform float uParam;

float sweep(float threshold, float p, float soft)
{
    float s = max(soft, 0.001);
    return clamp((p * (1.0 + s) - threshold) / s, 0.0, 1.0);
}

void main()
{
    vec4 newC = texture(uTexture, vTextureCoord);
    vec4 oldC = texture(uOldTexture, vFilterUv);
    float m = uProgress;
    if (uKind > 0.5 && uKind < 1.5) {
        // 向き: 0 左から右・1 右から左・2 上から下・3 下から上。
        float t = vFilterUv.x;
        if (uParam > 0.5 && uParam < 1.5) t = 1.0 - vFilterUv.x;
        if (uParam > 1.5 && uParam < 2.5) t = vFilterUv.y;
        if (uParam > 2.5) t = 1.0 - vFilterUv.y;
        m = sweep(t, uProgress, 0.05);
    } else if (uKind > 1.5) {
        vec3 rule = texture(uRuleTexture, vFilterUv).rgb;
        m = sweep(dot(rule, vec3(0.2126, 0.7152, 0.0722)), uProgress, uParam);
    }
    finalColor = mix(oldC, newC, m);
}
`;

export class TransitionFilter extends Filter {
  private sprite: Sprite | null = null;

  constructor() {
    const transitionUniforms = new UniformGroup({
      uFilterMatrix: { value: new Matrix(), type: "mat3x3<f32>" },
      uProgress: { value: 0, type: "f32" },
      uKind: { value: 0, type: "f32" },
      uParam: { value: 0, type: "f32" },
    });
    super({
      glProgram: GlProgram.from({ vertex, fragment, name: "biwa-transition" }),
      resources: {
        transitionUniforms,
        uOldTexture: Texture.EMPTY.source,
        uRuleTexture: Texture.WHITE.source,
      },
    });
  }

  /** このフレームの値にする。`sprite` はフィルタを掛ける Sprite (後の画面)。 */
  set(view: TransitionView, sprite: Sprite): void {
    this.sprite = sprite;
    const u = this.resources.transitionUniforms.uniforms;
    u.uProgress = view.progress;
    u.uKind = view.kind;
    u.uParam = view.param;
    this.resources.uOldTexture = view.old.source;
    this.resources.uRuleTexture = (view.rule ?? Texture.WHITE).source;
  }

  override apply(filterManager: FilterSystem, input: Texture, output: RenderSurface, clearMode: CLEAR_OR_BOOL): void {
    if (this.sprite !== null) {
      filterManager.calculateSpriteMatrix(this.resources.transitionUniforms.uniforms.uFilterMatrix, this.sprite);
    }
    filterManager.applyFilter(this, input, output, clearMode !== false && clearMode !== 0);
  }
}

/**
 * 射影 (3x3) で貼る四角形 (ABI 16。canvas の物体の回転の残り 2 軸と perspective)。
 *
 * PixiJS の Container の変換はアフィンだけなので、親の中への変換が射影の物体は、自分の中の座標で描いたテクスチャを
 * この四角形で親の中に貼る (`CanvasObjects.offscreen`)。頂点 shader は同次座標のまま `gl_Position` の w を出すので、
 * テクスチャの座標は透視補正で補間され、見る人の後ろ (w <= 0) は GPU が切る。ネイティブの `shader.wgsl` の `persp` と同じ考え方。
 */

import { Geometry, GlProgram, Mesh, Shader, Texture, UniformGroup } from "pixi.js";
import { projApply, type Bounds, type Projective } from "./geometry";

const vertex = `#version 300 es
precision highp float;
in vec2 aPosition;
in vec2 aLocal;
in vec2 aUV;
out vec2 vUV;

uniform mat3 uProjectionMatrix;
uniform mat3 uWorldTransformMatrix;
uniform mat3 uTransformMatrix;
uniform mat3 uHomography;

void main(void)
{
    vec3 q = uHomography * vec3(aLocal, 1.0);
    // PixiJS の行列はアフィンなので、同次座標 (X, Y, W) に掛けると W はそのまま残る。
    vec3 clip = uProjectionMatrix * uWorldTransformMatrix * uTransformMatrix * q;
    gl_Position = vec4(clip.xy, 0.0, clip.z);
    vUV = aUV;
}
`;

const fragment = `#version 300 es
precision highp float;
in vec2 vUV;
out vec4 finalColor;
uniform sampler2D uTexture;
uniform float uAlpha;

void main()
{
    // テクスチャは乗算済みアルファ。
    finalColor = texture(uTexture, vUV) * uAlpha;
}
`;

export class ProjectiveQuad {
  readonly mesh: Mesh<Geometry, Shader>;
  private readonly uniforms: UniformGroup;
  private readonly positions: Float32Array;
  private readonly locals: Float32Array;
  private readonly geometry: Geometry;

  constructor() {
    this.positions = new Float32Array(8);
    this.locals = new Float32Array(8);
    this.geometry = new Geometry({
      attributes: {
        // 写った角 (PixiJS が外接矩形を求めるのに使う)。描くのは aLocal と uHomography から。
        aPosition: { buffer: this.positions, format: "float32x2" },
        aLocal: { buffer: this.locals, format: "float32x2" },
        aUV: { buffer: new Float32Array([0, 0, 1, 0, 1, 1, 0, 1]), format: "float32x2" },
      },
      indexBuffer: new Uint32Array([0, 1, 2, 0, 2, 3]),
    });
    this.uniforms = new UniformGroup({
      uHomography: { value: new Float32Array([1, 0, 0, 0, 1, 0, 0, 0, 1]), type: "mat3x3<f32>" },
      uAlpha: { value: 1, type: "f32" },
    });
    const shader = new Shader({
      glProgram: GlProgram.from({ vertex, fragment, name: "biwa-projective-quad" }),
      resources: { uTexture: Texture.EMPTY.source, quadUniforms: this.uniforms },
    });
    this.mesh = new Mesh({ geometry: this.geometry, shader });
  }

  /** テクスチャ `texture` (物体の中の範囲 `region` を描いたもの) を、変換 `h` で貼る。 */
  set(texture: Texture, region: Bounds, h: Projective, alpha: number): void {
    const corners: Array<[number, number]> = [
      [region.x0, region.y0], [region.x1, region.y0], [region.x1, region.y1], [region.x0, region.y1],
    ];
    corners.forEach(([x, y], i) => {
      this.locals[i * 2] = x;
      this.locals[i * 2 + 1] = y;
      const [px, py] = projApply(h, x, y);
      this.positions[i * 2] = px;
      this.positions[i * 2 + 1] = py;
    });
    this.geometry.getBuffer("aLocal").update();
    this.geometry.getBuffer("aPosition").update();
    const u = this.uniforms.uniforms;
    // GLSL の mat3 は列の順。
    u.uHomography = new Float32Array([h[0], h[3], h[6], h[1], h[4], h[7], h[2], h[5], h[8]]);
    u.uAlpha = alpha;
    this.mesh.shader!.resources.uTexture = texture.source;
  }

  /** 捨てる前に、テクスチャを shader から外す (後で作り直す RenderTexture を結んだままにしない)。 */
  release(): void {
    this.mesh.shader!.resources.uTexture = Texture.EMPTY.source;
  }

  destroy(): void {
    this.mesh.destroy();
    this.geometry.destroy(true);
  }
}

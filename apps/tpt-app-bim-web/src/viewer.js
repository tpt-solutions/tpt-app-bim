// SPDX-License-Identifier: MIT OR Apache-2.0
// A small WebGL2 renderer for tpt-app-bim models (spec §9): orbit, pan and zoom, element picking,
// and a horizontal section plane. Z is up, as in IFC.
import { cross, lookAt, multiply, normalize, perspective, sub } from "./math.js";

const VERTEX = `#version 300 es
in vec3 aPos;
uniform mat4 uMvp;
out vec3 vWorld;
void main() {
  vWorld = aPos;
  gl_Position = uMvp * vec4(aPos, 1.0);
}`;

const FRAGMENT = `#version 300 es
precision highp float;
in vec3 vWorld;
uniform vec3 uColor;
uniform vec4 uPlane;
uniform float uPlaneOn;
uniform float uHighlight;
out vec4 outColor;
void main() {
  if (uPlaneOn > 0.5 && dot(uPlane.xyz, vWorld) + uPlane.w < 0.0) discard;
  vec3 n = normalize(cross(dFdx(vWorld), dFdy(vWorld)));
  float shade = 0.35 + 0.65 * abs(dot(n, normalize(vec3(0.4, 0.3, 0.9))));
  vec3 base = mix(uColor, vec3(1.0, 0.75, 0.2), uHighlight);
  outColor = vec4(base * shade, 1.0);
}`;

const PICK_FRAGMENT = `#version 300 es
precision highp float;
in vec3 vWorld;
uniform vec3 uId;
uniform vec4 uPlane;
uniform float uPlaneOn;
out vec4 outColor;
void main() {
  if (uPlaneOn > 0.5 && dot(uPlane.xyz, vWorld) + uPlane.w < 0.0) discard;
  outColor = vec4(uId, 1.0);
}`;

/** A stable colour for a category, so elements of one kind look alike. @param {string} text */
function colorFor(text) {
  let h = 0;
  for (let i = 0; i < text.length; i++) h = (h * 31 + text.charCodeAt(i)) >>> 0;
  const hue = (h % 360) / 360;
  // HSL to RGB with fixed saturation and lightness.
  const f = (n) => {
    const k = (n + hue * 12) % 12;
    const a = 0.45 * Math.min(k - 3, 9 - k, 1);
    return Math.max(0, Math.min(1, 0.55 - a));
  };
  return [f(0), f(8), f(4)];
}

function compile(gl, type, source) {
  const shader = gl.createShader(type);
  gl.shaderSource(shader, source);
  gl.compileShader(shader);
  if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
    throw new Error(gl.getShaderInfoLog(shader));
  }
  return shader;
}

function program(gl, fragmentSource) {
  const p = gl.createProgram();
  gl.attachShader(p, compile(gl, gl.VERTEX_SHADER, VERTEX));
  gl.attachShader(p, compile(gl, gl.FRAGMENT_SHADER, fragmentSource));
  gl.bindAttribLocation(p, 0, "aPos");
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  return p;
}

export class Viewer {
  /** @param {HTMLCanvasElement} canvas */
  constructor(canvas) {
    const gl = canvas.getContext("webgl2", { antialias: true });
    if (!gl) throw new Error("WebGL2 is not available in this browser");
    this.canvas = canvas;
    this.gl = gl;
    this.shade = program(gl, FRAGMENT);
    this.picker = program(gl, PICK_FRAGMENT);
    this.parts = [];
    this.bounds = { min: [0, 0, 0], max: [1, 1, 1] };
    this.target = [0.5, 0.5, 0.5];
    this.yaw = 0.8;
    this.pitch = 0.5;
    this.dist = 2;
    this.section = null;
    this.selected = -1;
    /** Part indices highlighted from outside the viewer (for example a clash pair). */
    this.marked = new Set();
    /** @type {((part: any | null) => void) | null} */
    this.onSelect = null;
    this.pickTarget = null;
    this.attachInput();
  }

  /**
   * Upload parts from gltf.readParts and frame the model.
   * @param {{name: string, category: string, positions: Float32Array, indices: Uint32Array, min: number[], max: number[]}[]} parts
   */
  /**
   * Highlight parts by index, for example the two elements of a clash pair. Replaces any earlier
   * marks. Indices outside the loaded parts are ignored.
   * @param {number[]} indices
   */
  mark(indices) {
    this.marked = new Set(indices.filter((i) => i >= 0 && i < this.parts.length));
    this.render();
  }

  clearMarks() {
    this.mark([]);
  }

  load(parts) {
    const gl = this.gl;
    for (const p of this.parts) {
      gl.deleteVertexArray(p.vao);
      gl.deleteBuffer(p.ibo);
      gl.deleteBuffer(p.vbo);
    }
    this.parts = parts.map((part, i) => {
      const vao = gl.createVertexArray();
      gl.bindVertexArray(vao);
      const vbo = gl.createBuffer();
      gl.bindBuffer(gl.ARRAY_BUFFER, vbo);
      gl.bufferData(gl.ARRAY_BUFFER, part.positions, gl.STATIC_DRAW);
      gl.enableVertexAttribArray(0);
      gl.vertexAttribPointer(0, 3, gl.FLOAT, false, 0, 0);
      const ibo = gl.createBuffer();
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ibo);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, part.indices, gl.STATIC_DRAW);
      gl.bindVertexArray(null);
      return {
        part,
        vao,
        vbo,
        ibo,
        count: part.indices.length,
        id: i + 1,
        color: colorFor(part.category),
      };
    });
    this.selected = -1;
    this.marked = new Set();
    this.computeBounds(parts);
    this.frame();
  }

  computeBounds(parts) {
    const min = [Infinity, Infinity, Infinity];
    const max = [-Infinity, -Infinity, -Infinity];
    for (const p of parts) {
      for (let k = 0; k < 3; k++) {
        min[k] = Math.min(min[k], p.min[k]);
        max[k] = Math.max(max[k], p.max[k]);
      }
    }
    this.bounds =
      !parts.length || min.some((v) => !isFinite(v)) ? { min: [0, 0, 0], max: [1, 1, 1] } : { min, max };
  }

  /** Centre the view on the model and step back far enough to see all of it. */
  frame() {
    const { min, max } = this.bounds;
    this.target = [0, 1, 2].map((k) => (min[k] + max[k]) / 2);
    const diag = Math.hypot(max[0] - min[0], max[1] - min[1], max[2] - min[2]) || 1;
    this.dist = diag * 1.4;
    this.render();
  }

  /** @param {number | null} z keep geometry at or below this height, or null to show everything */
  setSection(z) {
    this.section = z === null ? null : { z };
    this.render();
  }

  eye() {
    const cp = Math.cos(this.pitch);
    return [
      this.target[0] + this.dist * cp * Math.cos(this.yaw),
      this.target[1] + this.dist * cp * Math.sin(this.yaw),
      this.target[2] + this.dist * Math.sin(this.pitch),
    ];
  }

  mvp(aspect) {
    const view = lookAt(this.eye(), this.target, [0, 0, 1]);
    const proj = perspective(Math.PI / 4, aspect, this.dist * 0.01, this.dist * 20);
    return multiply(proj, view);
  }

  sectionPlane() {
    // Keep points where dot(n, p) + w >= 0 with n = (0, 0, -1): that is z <= section.z.
    return this.section ? [0, 0, -1, this.section.z] : [0, 0, 0, 0];
  }

  resize() {
    const dpr = window.devicePixelRatio || 1;
    const w = Math.max(1, Math.floor(this.canvas.clientWidth * dpr));
    const h = Math.max(1, Math.floor(this.canvas.clientHeight * dpr));
    if (this.canvas.width !== w || this.canvas.height !== h) {
      this.canvas.width = w;
      this.canvas.height = h;
    }
    return this.canvas.width / this.canvas.height;
  }

  render() {
    const gl = this.gl;
    const aspect = this.resize();
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.enable(gl.DEPTH_TEST);
    gl.clearColor(0.97, 0.97, 0.96, 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.useProgram(this.shade);
    gl.uniformMatrix4fv(gl.getUniformLocation(this.shade, "uMvp"), false, this.mvp(aspect));
    gl.uniform4fv(gl.getUniformLocation(this.shade, "uPlane"), this.sectionPlane());
    gl.uniform1f(gl.getUniformLocation(this.shade, "uPlaneOn"), this.section ? 1 : 0);
    const colorLoc = gl.getUniformLocation(this.shade, "uColor");
    const highlightLoc = gl.getUniformLocation(this.shade, "uHighlight");
    for (const item of this.parts) {
      gl.uniform3fv(colorLoc, item.color);
      const lit = item.id - 1 === this.selected || this.marked.has(item.id - 1);
      gl.uniform1f(highlightLoc, lit ? 1 : 0);
      gl.bindVertexArray(item.vao);
      gl.drawElements(gl.TRIANGLES, item.count, gl.UNSIGNED_INT, 0);
    }
    gl.bindVertexArray(null);
  }

  /**
   * The part under a client-space point, or null. Each part is drawn in its id colour into an
   * offscreen target, so the pixel under the pointer names the part.
   */
  pick(clientX, clientY) {
    const gl = this.gl;
    const aspect = this.resize();
    if (!this.pickTarget) this.pickTarget = this.createPickTarget();
    if (this.pickTarget.width !== this.canvas.width || this.pickTarget.height !== this.canvas.height) {
      this.resizePickTarget();
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.pickTarget.fbo);
    gl.viewport(0, 0, this.canvas.width, this.canvas.height);
    gl.enable(gl.DEPTH_TEST);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.useProgram(this.picker);
    gl.uniformMatrix4fv(gl.getUniformLocation(this.picker, "uMvp"), false, this.mvp(aspect));
    gl.uniform4fv(gl.getUniformLocation(this.picker, "uPlane"), this.sectionPlane());
    gl.uniform1f(gl.getUniformLocation(this.picker, "uPlaneOn"), this.section ? 1 : 0);
    const idLoc = gl.getUniformLocation(this.picker, "uId");
    for (const item of this.parts) {
      const id = item.id;
      gl.uniform3f(idLoc, (id & 255) / 255, ((id >> 8) & 255) / 255, ((id >> 16) & 255) / 255);
      gl.bindVertexArray(item.vao);
      gl.drawElements(gl.TRIANGLES, item.count, gl.UNSIGNED_INT, 0);
    }
    const rect = this.canvas.getBoundingClientRect();
    const x = Math.floor((clientX - rect.left) * (this.canvas.width / rect.width));
    const y = Math.floor(this.canvas.height - (clientY - rect.top) * (this.canvas.height / rect.height));
    const px = new Uint8Array(4);
    gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.bindVertexArray(null);
    const id = px[0] + px[1] * 256 + px[2] * 65536;
    return id > 0 && id <= this.parts.length ? this.parts[id - 1].part : null;
  }

  createPickTarget() {
    const gl = this.gl;
    const fbo = gl.createFramebuffer();
    const color = gl.createRenderbuffer();
    const depth = gl.createRenderbuffer();
    gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
    gl.bindRenderbuffer(gl.RENDERBUFFER, color);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, color);
    gl.bindRenderbuffer(gl.RENDERBUFFER, depth);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, depth);
    const target = { fbo, color, depth, width: 0, height: 0 };
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    this.pickTarget = target;
    this.resizePickTarget();
    return target;
  }

  resizePickTarget() {
    const gl = this.gl;
    const t = this.pickTarget;
    gl.bindRenderbuffer(gl.RENDERBUFFER, t.color);
    gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA8, this.canvas.width, this.canvas.height);
    gl.bindRenderbuffer(gl.RENDERBUFFER, t.depth);
    gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_COMPONENT16, this.canvas.width, this.canvas.height);
    t.width = this.canvas.width;
    t.height = this.canvas.height;
  }

  attachInput() {
    const c = this.canvas;
    /** @type {{x: number, y: number, moved: number, pan: boolean} | null} */
    let drag = null;
    c.addEventListener("pointerdown", (e) => {
      c.setPointerCapture(e.pointerId);
      drag = { x: e.clientX, y: e.clientY, moved: 0, pan: e.button === 2 || e.shiftKey };
    });
    c.addEventListener("pointermove", (e) => {
      if (!drag) return;
      const dx = e.clientX - drag.x;
      const dy = e.clientY - drag.y;
      drag.x = e.clientX;
      drag.y = e.clientY;
      drag.moved += Math.abs(dx) + Math.abs(dy);
      if (drag.pan) {
        const forward = normalize(sub(this.target, this.eye()));
        const right = normalize(cross(forward, [0, 0, 1]));
        const up = cross(right, forward);
        const scale = this.dist * 0.0015;
        this.target = this.target.map((v, k) => v - right[k] * dx * scale + up[k] * dy * scale);
      } else {
        this.yaw -= dx * 0.008;
        this.pitch = Math.max(-1.5, Math.min(1.5, this.pitch + dy * 0.008));
      }
      this.render();
    });
    c.addEventListener("pointerup", (e) => {
      const wasClick = drag !== null && drag.moved < 4;
      drag = null;
      if (wasClick && e.button === 0) {
        const hit = this.pick(e.clientX, e.clientY);
        this.selected = hit ? this.parts.findIndex((p) => p.part === hit) : -1;
        this.render();
        if (this.onSelect) this.onSelect(hit);
      }
    });
    c.addEventListener("contextmenu", (e) => e.preventDefault());
    c.addEventListener(
      "wheel",
      (e) => {
        e.preventDefault();
        this.dist = Math.max(this.dist * 0.001, this.dist * Math.exp(e.deltaY * 0.001));
        this.render();
      },
      { passive: false },
    );
  }
}

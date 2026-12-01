// SPDX-License-Identifier: MIT OR Apache-2.0
// Reads the glTF JSON that tpt-c-gltf writes: one data-URI buffer, float32 VEC3 positions,
// uint32 indices, and one node per element. Only that shape is supported.

const FLOAT = 5126;
const UINT = 5125;

/**
 * @typedef {{ name: string, category: string, positions: Float32Array, indices: Uint32Array,
 *             min: number[], max: number[] }} Part
 */

/** @param {string} uri */
function decodeDataUri(uri) {
  const comma = uri.indexOf(",");
  if (!uri.startsWith("data:") || comma < 0) throw new Error("only data: URI buffers are supported");
  const bin = atob(uri.slice(comma + 1));
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

/**
 * @param {any} doc parsed glTF JSON
 * @returns {Part[]}
 */
export function readParts(doc) {
  const buffers = (doc.buffers ?? []).map((b) => decodeDataUri(b.uri));
  const views = doc.bufferViews ?? [];
  const accessors = doc.accessors ?? [];
  const meshes = doc.meshes ?? [];

  /** @param {number} index */
  const slice = (index) => {
    const acc = accessors[index];
    const view = views[acc.bufferView];
    const bytes = buffers[view.buffer];
    const start = (view.byteOffset ?? 0) + (acc.byteOffset ?? 0);
    return { acc, bytes, start };
  };

  /** @type {Part[]} */
  const parts = [];
  for (const node of doc.nodes ?? []) {
    if (node.mesh === undefined) continue;
    const mesh = meshes[node.mesh];
    const prim = mesh.primitives[0];
    const posIndex = prim.attributes.POSITION;
    const pos = slice(posIndex);
    if (pos.acc.componentType !== FLOAT || pos.acc.type !== "VEC3") {
      throw new Error("unexpected position accessor");
    }
    // Copy into aligned typed arrays. A view into the byte buffer may start at an odd offset.
    const positions = new Float32Array(pos.acc.count * 3);
    new Uint8Array(positions.buffer).set(pos.bytes.subarray(pos.start, pos.start + positions.byteLength));

    const idx = slice(prim.indices);
    if (idx.acc.componentType !== UINT || idx.acc.type !== "SCALAR") {
      throw new Error("unexpected index accessor");
    }
    const indices = new Uint32Array(idx.acc.count);
    new Uint8Array(indices.buffer).set(idx.bytes.subarray(idx.start, idx.start + indices.byteLength));

    const extras = node.extras ?? {};
    parts.push({
      name: String(node.name ?? extras.name ?? "element"),
      category: String(extras.category ?? "unknown"),
      positions,
      indices,
      min: pos.acc.min ?? [0, 0, 0],
      max: pos.acc.max ?? [0, 0, 0],
    });
  }
  return parts;
}

// SPDX-License-Identifier: MIT OR Apache-2.0
// The 3D panel: loads the selected model's glTF, shows the element under the pointer, and
// cuts the model with a horizontal section plane. Props are accessors so the panel reacts to changes.
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import h from "solid-js/h";
import { api, ApiError } from "./api.js";
import { readParts } from "./gltf.js";
import { Viewer } from "./viewer.js";

/** @param {unknown} e */
function describe(e) {
  if (e instanceof ApiError) return `${e.code}${e.detail ? `: ${e.detail}` : ""} (HTTP ${e.status})`;
  return e instanceof Error ? e.message : String(e);
}

/**
 * Solid-js/h turns zero-argument function props into getters, so read them as properties.
 * @param {{ token: string | null, model: any | null }} props
 */
export function ViewPanel(props) {
  const [status, setStatus] = createSignal("");
  const [picked, setPicked] = createSignal(/** @type {{name: string, category: string} | null} */ (null));
  const [zMin, setZMin] = createSignal(0);
  const [zMax, setZMax] = createSignal(1);
  const [z, setZ] = createSignal(/** @type {number | null} */ (null));
  const [shown, setShown] = createSignal(false);

  /** @type {HTMLCanvasElement | undefined} */
  let canvas;
  /** @type {Viewer | null} */
  let viewer = null;
  /** Element id of each glTF node, in node order, for the model on screen. Empty if unknown. */
  let elementIds = /** @type {string[]} */ ([]);

  /** @returns {Viewer | null} */
  function ensureViewer() {
    if (viewer) return viewer;
    if (!canvas) return null;
    try {
      viewer = new Viewer(canvas);
      viewer.onSelect = (part) =>
        setPicked(
          part
            ? { name: part.name, category: part.category, element: elementIds[viewer?.selected ?? -1] ?? null }
            : null,
        );
      return viewer;
    } catch (e) {
      setStatus(describe(e));
      return null;
    }
  }

  // Load whenever a different model is chosen.
  createEffect(() => {
    const model = props.model;
    const token = props.token;
    if (!model || !token) return;
    setShown(true);
    setStatus("Loading model…");
    setPicked(null);
    setZ(null);
    (async () => {
      try {
        const doc = await api.modelGltf(token, model.project_id, model.id);
        const v = ensureViewer();
        if (!v) return;
        const parts = readParts(doc);
        v.load(parts);
        v.setSection(null);
        // The element index maps each node to its element id. Use it only if it lines up with the nodes.
        const index = await api.modelElements(token, model.project_id, model.id).catch(() => null);
        elementIds = index && index.length === parts.length ? index.map((e) => e.element) : [];
        setZMin(v.bounds.min[2]);
        setZMax(v.bounds.max[2]);
        setStatus(
          parts.length === 0
            ? "This model has no geometry to show."
            : `${parts.length} element(s). Drag to orbit, right-drag or shift-drag to pan, scroll to zoom, click to pick.`,
        );
      } catch (e) {
        setStatus(describe(e));
      }
    })();
  });

  // The clash review asks for pairs to be shown. Highlight the ones on the model on screen.
  /** @param {Event} e */
  const onHighlight = (e) => {
    const ids = /** @type {CustomEvent} */ (e).detail?.elementIds ?? [];
    const indices = ids.map((/** @type {string} */ id) => elementIds.indexOf(id)).filter((i) => i >= 0);
    viewer?.mark(indices);
    setStatus(
      indices.length > 0
        ? `Highlighting ${indices.length} element(s) in the 3D view.`
        : "None of those elements is in the model on screen.",
    );
  };
  window.addEventListener("tpt:highlight", onHighlight);
  onCleanup(() => window.removeEventListener("tpt:highlight", onHighlight));

  /** @param {number | null} value */
  const cut = (value) => {
    setZ(value);
    viewer?.setSection(value);
  };

  /** Open an issue that keeps this view: the camera, the section cut and the picked element (ADR-0017). */
  async function raiseIssue() {
    const v = viewer;
    const model = props.model;
    const token = props.token;
    if (!v || !model || !token) return;
    const title = window.prompt("Issue title", "")?.trim();
    if (!title) return;
    const element = picked();
    const viewpoint = {
      camera: { target: [...v.target], yaw: v.yaw, pitch: v.pitch, distance: v.dist },
      section_height: v.section ? v.section.z : null,
      selected: element ? [{ name: element.name, category: element.category, element: element.element }] : [],
    };
    try {
      await api.createIssue(token, model.project_id, title, viewpoint);
      setStatus(`Issue created: ${title}`);
      window.dispatchEvent(new CustomEvent("tpt:issue-created", { detail: { projectId: model.project_id } }));
    } catch (e) {
      setStatus(describe(e));
    }
  }

  return h(
    "section",
    { class: "viewer-panel", hidden: () => !shown() },
    h("h2", null, () => (props.model ? `3D: ${props.model.name}` : "3D")),
    h("canvas", {
      class: "viewer",
      "aria-label": "3D model",
      ref: (el) => {
        canvas = el;
      },
    }),
    h(
      "div",
      { class: "row" },
      h("label", null, "Section height "),
      h("input", {
        type: "range",
        "aria-label": "Section height",
        min: () => zMin(),
        max: () => zMax(),
        step: () => Math.max(0.01, (zMax() - zMin()) / 200),
        value: () => (z() ?? zMax()),
        disabled: () => !shown(),
        onInput: (/** @type {Event} */ e) => cut(Number(/** @type {HTMLInputElement} */ (e.currentTarget).value)),
        style: "flex:1",
      }),
      h(
        "button",
        { class: "plain", disabled: () => z() === null, onClick: () => cut(null) },
        "Show all",
      ),
      h(
        "button",
        { disabled: () => !props.token || !props.model, onClick: raiseIssue },
        "Raise issue from this view",
      ),
      h(
        "button",
        {
          class: "plain",
          onClick: () => {
            viewer?.clearMarks();
            setStatus("");
          },
        },
        "Clear highlight",
      ),
    ),
    h("p", { role: "status", class: "muted" }, () => status()),
    h(Show, { when: () => picked() }, h("p", null, () => `${picked()?.name ?? ""} · ${picked()?.category ?? ""}`)),
  );
}

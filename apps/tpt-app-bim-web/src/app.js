// SPDX-License-Identifier: MIT OR Apache-2.0
// Phase 2.1 shell: connect with a token, list and create projects, list models,
// preview an IFC file in the browser, and upload it.
//
// The token lives only in this component's memory. It is never written to storage.
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import h from "solid-js/h";
import { api, ApiError } from "./api.js";
import { previewIfc } from "./wasm.js";
import { ViewPanel } from "./viewpanel.js";
import { IssuesPanel } from "./issues.js";
import { ReviewPanel } from "./reviewpanel.js";
import { connectSync } from "./sync.js";

/** @param {unknown} e */
function describe(e) {
  if (e instanceof ApiError) {
    return `${e.code}${e.detail ? `: ${e.detail}` : ""} (HTTP ${e.status})`;
  }
  return e instanceof Error ? e.message : String(e);
}

export function App() {
  const [token, setToken] = createSignal("");
  const [projects, setProjects] = createSignal(/** @type {any[]} */ ([]));
  const [selected, setSelected] = createSignal(/** @type {any | null} */ (null));
  const [models, setModels] = createSignal(/** @type {any[]} */ ([]));
  const [newName, setNewName] = createSignal("");
  const [pendingFile, setPendingFile] = createSignal(/** @type {File | null} */ (null));
  const [preview, setPreview] = createSignal(/** @type {{projectName: string, elementCount: number} | null} */ (null));
  const [dragging, setDragging] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal("");
  const [error, setError] = createSignal("");
  /** The model shown in the 3D panel, or null. */
  const [viewing, setViewing] = createSignal(/** @type {any | null} */ (null));

  /** @param {() => Promise<void>} action */
  async function run(action) {
    setBusy(true);
    setError("");
    setMessage("");
    try {
      await action();
    } catch (e) {
      setError(describe(e));
    } finally {
      setBusy(false);
    }
  }

  // Live updates for the open project (ADR-0020). The socket is open while a project is selected
  // and a token is set. A model that became ready, or a fall-behind notice, reloads the model list.
  createEffect(() => {
    const project = selected();
    const t = token();
    if (!project || !t) return;
    const stop = connectSync(t, project.id);
    /** @param {Event} e */
    const onChange = (e) => {
      const m = /** @type {CustomEvent} */ (e).detail;
      if (m.project_id !== project.id && m.type !== "resync") return;
      if (m.type === "model.ready" || m.type === "resync") {
        api.listModels(t, project.id).then(setModels).catch(() => {});
      }
    };
    window.addEventListener("tpt:change", onChange);
    onCleanup(() => {
      stop();
      window.removeEventListener("tpt:change", onChange);
    });
  });

  const loadProjects = () =>
    run(async () => {
      setProjects(await api.listProjects(token()));
      setMessage(`Loaded ${projects().length} project(s).`);
    });

  const createProject = () =>
    run(async () => {
      const name = newName().trim();
      if (!name) throw new Error("Enter a project name first.");
      await api.createProject(token(), name);
      setNewName("");
      setProjects(await api.listProjects(token()));
      setMessage("Project created.");
    });

  /** @param {any} project */
  const openProject = (project) =>
    run(async () => {
      setSelected(project);
      setViewing(null);
      setPendingFile(null);
      setPreview(null);
      setModels(await api.listModels(token(), project.id));
    });

  /** @param {File | undefined} file */
  const chooseFile = (file) => {
    if (!file) return;
    run(async () => {
      setPendingFile(file);
      setPreview(await previewIfc(file));
      setMessage(`Ready to upload ${file.name}.`);
    });
  };

  const upload = () =>
    run(async () => {
      const file = pendingFile();
      const project = selected();
      if (!file || !project) throw new Error("Choose a project and an IFC file first.");
      await api.uploadModel(token(), project.id, file);
      setModels(await api.listModels(token(), project.id));
      setPendingFile(null);
      setPreview(null);
      setMessage("Model uploaded.");
    });

  // Function-call form: h(tag, props, ...children). Tagged templates do not work with
  // solid-js/h, which shifts its argument array and so fails on the frozen strings array.
  // Attributes given as functions stay reactive. Plain values are read once.
  const dragHandlers = {
    /** @param {DragEvent} e */
    onDragOver(e) {
      e.preventDefault();
      setDragging(true);
    },
    onDragLeave() {
      setDragging(false);
    },
    /** @param {DragEvent} e */
    onDrop(e) {
      e.preventDefault();
      setDragging(false);
      chooseFile(e.dataTransfer?.files?.[0]);
    },
  };

  return h(
    "main",
    null,
    h("h1", null, "tpt-app-bim"),

    h(
      "fieldset",
      null,
      h("legend", null, "Session"),
      h(
        "div",
        { class: "row" },
        h("input", {
          type: "password",
          "aria-label": "Access token",
          placeholder: "Bearer token",
          value: () => token(),
          onInput: (/** @type {Event} */ e) => setToken(/** @type {HTMLInputElement} */ (e.currentTarget).value.trim()),
          style: "flex:1",
        }),
        h(
          "button",
          { disabled: () => busy() || !token(), onClick: loadProjects },
          "Load projects",
        ),
      ),
      h(
        "p",
        { class: "muted" },
        "The token stays in this page's memory only. Reloading the page clears it.",
      ),
    ),

    h(
      "fieldset",
      null,
      h("legend", null, "Projects"),
      h(
        "div",
        { class: "row" },
        h("input", {
          type: "text",
          "aria-label": "New project name",
          placeholder: "New project name",
          value: () => newName(),
          onInput: (/** @type {Event} */ e) => setNewName(/** @type {HTMLInputElement} */ (e.currentTarget).value),
          style: "flex:1",
        }),
        h(
          "button",
          { disabled: () => busy() || !token(), onClick: createProject },
          "Create project",
        ),
      ),
      h("ul", null, () =>
        projects().map((p) =>
          h(
            "li",
            null,
            h(
              "button",
              {
                class: "plain",
                onClick: () => openProject(p),
                "aria-current": () => (selected()?.id === p.id ? "true" : "false"),
              },
              p.name,
            ),
            h("span", { class: "muted" }, ` · ${p.created_at}`),
          ),
        ),
      ),
      h(
        Show,
        { when: () => projects().length === 0 && !!token() },
        h("p", { class: "muted" }, "No projects yet."),
      ),
    ),

    h(
      Show,
      { when: () => selected() },
      h(
        "fieldset",
        null,
        h("legend", null, () => `Models in ${selected()?.name ?? ""}`),
        h(
          "div",
          {
            class: () => `drop${dragging() ? " over" : ""}`,
            ...dragHandlers,
          },
          h(
            "p",
            null,
            "Drop an IFC file here, or ",
            h(
              "label",
              null,
              h("input", {
                type: "file",
                accept: ".ifc,application/octet-stream",
                "aria-label": "Choose IFC file",
                onChange: (/** @type {Event} */ e) =>
                  chooseFile(/** @type {HTMLInputElement} */ (e.currentTarget).files?.[0]),
              }),
            ),
          ),
        ),
        h(
          Show,
          { when: () => preview() },
          h(
            "p",
            null,
            h("strong", null, () => preview()?.projectName ?? ""),
            h("span", { class: "muted" }, () => ` · ${preview()?.elementCount ?? 0} elements`),
          ),
          h(
            "button",
            { disabled: () => busy(), onClick: upload },
            "Upload model",
          ),
        ),
        h("h2", null, "Stored models"),
        h("ul", null, () =>
          models().map((m) =>
            h(
              "li",
              null,
              m.name,
              h("span", { class: "muted" }, ` · ${m.created_at} `),
              h("button", { class: "plain", onClick: () => setViewing(m) }, "View 3D"),
            ),
          ),
        ),
        h(
          Show,
          { when: () => models().length === 0 },
          h("p", { class: "muted" }, "No models yet."),
        ),
        h(ViewPanel, { token: () => token(), model: () => viewing() }),
        h(IssuesPanel, { token: () => token(), project: () => selected() }),
        h(ReviewPanel, { token: () => token(), project: () => selected(), models: () => models() }),
      ),
    ),

    h("p", { role: "status" }, () => message()),
    h("p", { role: "alert", class: "error" }, () => error()),
  );
}

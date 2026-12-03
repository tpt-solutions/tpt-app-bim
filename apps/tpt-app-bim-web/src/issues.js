// SPDX-License-Identifier: MIT OR Apache-2.0
// Issue list for the selected project (Phase 3.2): list, create, view, and change status.
// Statuses follow the API: any status may follow any other (docs/api/README.md).
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import h from "solid-js/h";
import { api, ApiError } from "./api.js";

/** The statuses the server accepts, in the order a reviewer usually moves through them. */
export const STATUSES = ["open", "in_progress", "resolved", "closed"];

/**
 * One line describing the view an issue was raised from.
 * @param {{ camera: object | null, section_height: number | null, selected: { name: string }[] } | null | undefined} vp
 */
export function viewpointSummary(vp) {
  if (!vp) return "";
  const parts = [];
  if (vp.camera) parts.push("camera saved");
  if (vp.section_height !== null && vp.section_height !== undefined) {
    parts.push(`section at ${vp.section_height.toFixed(2)} m`);
  }
  if (vp.selected.length) parts.push(`selected: ${vp.selected.map((e) => e.name).join(", ")}`);
  return parts.length ? `Raised from a 3D view · ${parts.join(" · ")}` : "Raised from a 3D view";
}

/** @param {unknown} e */
function describe(e) {
  if (e instanceof ApiError) return `${e.code}${e.detail ? `: ${e.detail}` : ""} (HTTP ${e.status})`;
  return e instanceof Error ? e.message : String(e);
}

/**
 * Props are read as properties, not called: solid-js/h turns zero-argument function props
 * into getters (see viewpanel.js).
 * @param {{ token: string | null, project: { id: string } | null }} props
 */
export function IssuesPanel(props) {
  const [issues, setIssues] = createSignal(/** @type {any[]} */ ([]));
  const [selectedId, setSelectedId] = createSignal(/** @type {string | null} */ (null));
  const [newTitle, setNewTitle] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal("");
  const [error, setError] = createSignal("");

  const selected = () => issues().find((i) => i.id === selectedId()) ?? null;

  // The 3D panel raises issues too. Reload the list when it does for the open project.
  /** @param {Event} e */
  const onRaised = (e) => {
    const project = props.project;
    const detail = /** @type {CustomEvent} */ (e).detail;
    if (project && detail?.projectId === project.id) run(() => reload(project.id));
  };
  window.addEventListener("tpt:issue-created", onRaised);
  onCleanup(() => window.removeEventListener("tpt:issue-created", onRaised));

  // Changes pushed over the project's socket (ADR-0020): another client created or changed an issue.
  /** @param {Event} e */
  const onPushed = (e) => {
    const project = props.project;
    const m = /** @type {CustomEvent} */ (e).detail;
    if (!project) return;
    const ours = m.project_id === project.id && String(m.type).startsWith("issue.");
    if (ours || m.type === "resync") run(() => reload(project.id));
  };
  window.addEventListener("tpt:change", onPushed);
  onCleanup(() => window.removeEventListener("tpt:change", onPushed));

  /** @param {() => Promise<void>} action */
  async function run(action) {
    setBusy(true);
    setError("");
    try {
      await action();
    } catch (e) {
      setError(describe(e));
    } finally {
      setBusy(false);
    }
  }

  /** @param {string} projectId */
  async function reload(projectId) {
    setIssues(await api.listIssues(props.token ?? "", projectId));
  }

  // Load the list whenever a different project is opened.
  createEffect(() => {
    const project = props.project;
    const token = props.token;
    setSelectedId(null);
    setMessage("");
    if (!project || !token) {
      setIssues([]);
      return;
    }
    run(() => reload(project.id));
  });

  const create = () =>
    run(async () => {
      const project = props.project;
      if (!project) return;
      const title = newTitle().trim();
      if (!title) throw new Error("Enter an issue title first.");
      const created = await api.createIssue(props.token ?? "", project.id, title);
      setNewTitle("");
      await reload(project.id);
      setSelectedId(created.id);
      setMessage("Issue created.");
    });

  /** @param {string} status */
  const changeStatus = (status) =>
    run(async () => {
      const project = props.project;
      const issue = selected();
      if (!project || !issue || issue.status === status) return;
      const updated = await api.patchIssue(props.token ?? "", project.id, issue.id, { status });
      setIssues(issues().map((i) => (i.id === updated.id ? updated : i)));
      setMessage(`Status set to ${status}.`);
    });

  return h(
    "section",
    { "aria-label": "Issues" },
    h("h2", null, "Issues"),
    h(
      "div",
      { class: "row" },
      h("input", {
        type: "text",
        "aria-label": "New issue title",
        placeholder: "New issue title",
        value: () => newTitle(),
        onInput: (/** @type {Event} */ e) => setNewTitle(/** @type {HTMLInputElement} */ (e.currentTarget).value),
        style: "flex:1",
      }),
      h("button", { disabled: () => busy() || !props.token, onClick: create }, "Create issue"),
    ),
    h(
      Show,
      { when: () => issues().length > 0 },
      h(
        "ul",
        null,
        h(For, { each: () => issues() }, (/** @type {any} */ issue) =>
          h(
            "li",
            null,
            h(
              "button",
              {
                class: "plain",
                "aria-current": () => (selectedId() === issue.id ? "true" : "false"),
                onClick: () => setSelectedId(issue.id),
              },
              issue.title,
            ),
            h("span", { class: "muted" }, ` · ${issue.status}`),
          ),
        ),
      ),
    ),
    h(
      Show,
      { when: () => issues().length === 0 && !busy() },
      h("p", { class: "muted" }, "No issues yet."),
    ),
    h(
      Show,
      { when: () => selected() },
      h(
        "div",
        { class: "issue-detail" },
        h("h3", null, () => selected()?.title ?? ""),
        h(
          Show,
          { when: () => selected()?.viewpoint },
          h("p", { class: "muted" }, () => viewpointSummary(selected()?.viewpoint)),
        ),
        h(
          "p",
          { class: "muted" },
          () => `Created ${selected()?.created_at ?? ""}`,
        ),
        h(
          "p",
          null,
          h("span", null, "Status: "),
          h(
            "select",
            {
              "aria-label": "Issue status",
              disabled: () => busy(),
              onChange: (/** @type {Event} */ e) => changeStatus(/** @type {HTMLSelectElement} */ (e.currentTarget).value),
            },
            STATUSES.map((s) =>
              h("option", { value: s, selected: () => selected()?.status === s }, s),
            ),
          ),
        ),
        h(
          Show,
          { when: () => selected()?.description },
          h("p", null, () => selected()?.description ?? ""),
        ),
      ),
    ),
    h("p", { role: "status" }, () => message()),
    h("p", { role: "alert", class: "error" }, () => error()),
  );
}

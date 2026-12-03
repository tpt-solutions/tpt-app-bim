// SPDX-License-Identifier: MIT OR Apache-2.0
// Review tools for the selected project (ADR-0014, ADR-0015, ADR-0016). Three independent parts:
// clash checks with approvals, a diff between two models, and a rule-set compliance check.
// Each part keeps its own inputs, result and error, so one failing does not clear the others.
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import h from "solid-js/h";
import { api, ApiError } from "./api.js";

/** @param {unknown} e */
function describe(e) {
  if (e instanceof ApiError) return `${e.code}${e.detail ? `: ${e.detail}` : ""} (HTTP ${e.status})`;
  return e instanceof Error ? e.message : String(e);
}

/** Show at most this many rows of a long list. */
const LIST_LIMIT = 50;

/** @param {number} value */
const metres3 = (value) => `${Number(value).toFixed(3)} m³`;

/**
 * Props are read as properties (see viewpanel.js).
 * @param {{ token: string | null, project: { id: string } | null, models: { id: string, name: string }[] }} props
 */
export function ReviewPanel(props) {
  // --- clash checks -------------------------------------------------------
  const [checks, setChecks] = createSignal(/** @type {any[]} */ ([]));
  const [activeCheck, setActiveCheck] = createSignal(/** @type {string | null} */ (null));
  const [pairs, setPairs] = createSignal(/** @type {any[]} */ ([]));
  const [modelA, setModelA] = createSignal("");
  const [modelB, setModelB] = createSignal("");
  const [tolerance, setTolerance] = createSignal("0");
  const [clashMessage, setClashMessage] = createSignal("");
  const [clashError, setClashError] = createSignal("");
  const [clashBusy, setClashBusy] = createSignal(false);

  // --- diff ---------------------------------------------------------------
  const [diffBase, setDiffBase] = createSignal("");
  const [diffCompare, setDiffCompare] = createSignal("");
  const [diff, setDiff] = createSignal(/** @type {any | null} */ (null));
  const [diffError, setDiffError] = createSignal("");

  // --- compliance ---------------------------------------------------------
  const [ruleModel, setRuleModel] = createSignal("");
  const [ruleText, setRuleText] = createSignal("");
  const [report, setReport] = createSignal(/** @type {any | null} */ (null));
  const [ruleError, setRuleError] = createSignal("");
  const [ruleMessage, setRuleMessage] = createSignal("");
  const [stored, setStored] = createSignal(/** @type {any[]} */ ([]));
  const [storedId, setStoredId] = createSignal("");

  /** @param {() => Promise<void>} action @param {(m: string) => void} onError */
  async function guard(action, onError) {
    try {
      await action();
    } catch (e) {
      onError(describe(e));
    }
  }

  // Clash results pushed over the project's socket (ADR-0020): reload the list of checks.
  /** @param {Event} e */
  const onPushed = (e) => {
    const project = props.project;
    const m = /** @type {CustomEvent} */ (e).detail;
    if (!project) return;
    const ours = m.project_id === project.id && String(m.type).startsWith("clash.");
    if (ours || m.type === "resync") guard(loadChecks, setClashError);
  };
  window.addEventListener("tpt:change", onPushed);
  onCleanup(() => window.removeEventListener("tpt:change", onPushed));

  async function loadChecks() {
    const project = props.project;
    if (!project || !props.token) return;
    setChecks(await api.listClashes(props.token, project.id));
  }

  /** @param {string} checkId */
  async function openCheck(checkId) {
    const project = props.project;
    if (!project || !props.token) return;
    setActiveCheck(checkId);
    setClashError("");
    setPairs(await api.clashResults(props.token, project.id, checkId).then((r) => r.pairs));
  }

  /** Poll a check until it finishes (the server runs checks on a queue). */
  /** @param {string} checkId */
  async function waitForCheck(checkId) {
    const project = props.project;
    for (let i = 0; i < 300; i++) {
      const check = await api.getClash(props.token ?? "", project?.id ?? "", checkId);
      if (check.status === "completed" || check.status === "failed") return check;
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
    throw new Error("The check is still running. Reload the list later.");
  }

  // Load the checks whenever another project is opened.
  createEffect(() => {
    const project = props.project;
    const token = props.token;
    setChecks([]);
    setPairs([]);
    setActiveCheck(null);
    setDiff(null);
    setReport(null);
    setStored([]);
    setStoredId("");
    if (!project || !token) return;
    guard(loadChecks, setClashError);
    guard(loadRules, setRuleError);
  });

  async function loadRules() {
    const project = props.project;
    if (!project || !props.token) return;
    setStored(await api.listRuleSets(props.token, project.id));
  }

  const runCheck = async () => {
    const project = props.project;
    if (!project) return;
    setClashBusy(true);
    setClashError("");
    setClashMessage("Starting the check…");
    await guard(async () => {
      const tol = Number(tolerance());
      if (!modelA() || !modelB()) throw new Error("Choose two models to compare.");
      const started = await api.createClash(props.token ?? "", project.id, modelA(), modelB(), tol);
      const finished = await waitForCheck(started.id);
      await loadChecks();
      if (finished.status === "failed") {
        setClashMessage("");
        throw new Error(`The check failed: ${finished.error ?? "no reason recorded"}`);
      }
      setClashMessage(`Check finished. ${finished.id}`);
      await openCheck(finished.id);
    }, setClashError);
    setClashBusy(false);
  };

  /** @param {any} pair */
  const approve = (pair) =>
    guard(async () => {
      const project = props.project;
      if (!project) return;
      const reason = window.prompt("Why is this clash acceptable? (optional)", "")?.trim() ?? "";
      await api.approve(props.token ?? "", project.id, pair.a_element, pair.b_element, reason || null);
      await openCheck(/** @type {string} */ (activeCheck()));
    }, setClashError);

  /** Highlight a pair's two elements in the 3D view, where they are on screen (ADR-0018). @param {any} pair */
  const showInView = (pair) => {
    window.dispatchEvent(
      new CustomEvent("tpt:highlight", { detail: { elementIds: [pair.a_element, pair.b_element] } }),
    );
  };

  /** @param {any} pair */
  const withdraw = (pair) =>
    guard(async () => {
      const project = props.project;
      if (!project) return;
      await api.withdrawApproval(props.token ?? "", project.id, pair.a_element, pair.b_element);
      await openCheck(/** @type {string} */ (activeCheck()));
    }, setClashError);

  const compare = () =>
    guard(async () => {
      const project = props.project;
      if (!project) return;
      if (!diffBase() || !diffCompare()) throw new Error("Choose two models to compare.");
      setDiffError("");
      setDiff(await api.diffModels(props.token ?? "", project.id, diffBase(), diffCompare()));
    }, setDiffError);

  const loadExample = () =>
    guard(async () => {
      const res = await fetch("/rules/example-volume.json");
      if (!res.ok) throw new Error(`Could not load the example (HTTP ${res.status}).`);
      setRuleText(await res.text());
    }, setRuleError);

  const check = () =>
    guard(async () => {
      const project = props.project;
      if (!project) return;
      if (!ruleModel()) throw new Error("Choose a model to check.");
      setRuleError("");
      if (storedId()) {
        setReport(await api.checkStoredCompliance(props.token ?? "", project.id, ruleModel(), storedId()));
        return;
      }
      if (!ruleText().trim()) throw new Error("Paste a rule set, or load the example.");
      setReport(await api.checkCompliance(props.token ?? "", project.id, ruleModel(), ruleText()));
    }, setRuleError);

  const save = () =>
    guard(async () => {
      const project = props.project;
      if (!project) return;
      if (!ruleText().trim()) throw new Error("Paste a rule set first, or load the example.");
      setRuleError("");
      const record = await api.saveRuleSet(props.token ?? "", project.id, ruleText());
      setRuleMessage(`Stored ${record.rule_set_id} ${record.version}.`);
      await loadRules();
    }, setRuleError);

  const modelOptions = () =>
    h(For, { each: () => props.models ?? [] }, (/** @type {{id: string, name: string}} */ m) =>
      h("option", { value: m.id }, m.name),
    );

  return h(
    "section",
    { "aria-label": "Review" },
    h("h2", null, "Review"),

    // --- clash checks ---
    h("h3", null, "Clash checks"),
    h(
      "div",
      { class: "row" },
      h("select", { "aria-label": "Model A", value: () => modelA(), onChange: (/** @type {Event} */ e) => setModelA(/** @type {HTMLSelectElement} */ (e.currentTarget).value) }, h("option", { value: "" }, "Model A…"), modelOptions()),
      h("select", { "aria-label": "Model B", value: () => modelB(), onChange: (/** @type {Event} */ e) => setModelB(/** @type {HTMLSelectElement} */ (e.currentTarget).value) }, h("option", { value: "" }, "Model B…"), modelOptions()),
      h("input", {
        type: "number",
        "aria-label": "Tolerance in metres",
        min: "0",
        max: "1",
        step: "0.01",
        value: () => tolerance(),
        onInput: (/** @type {Event} */ e) => setTolerance(/** @type {HTMLInputElement} */ (e.currentTarget).value),
        style: "width: 6em",
      }),
      h("button", { disabled: () => clashBusy() || !props.token, onClick: runCheck }, "Run check"),
    ),
    h("p", { role: "status", class: "muted" }, () => clashMessage()),
    h("p", { role: "alert", class: "error" }, () => clashError()),
    h(
      Show,
      { when: () => checks().length > 0 },
      h(
        "ul",
        null,
        h(For, { each: () => checks() }, (/** @type {any} */ c) =>
          h(
            "li",
            null,
            h(
              "button",
              { class: "plain", "aria-current": () => (activeCheck() === c.id ? "true" : "false"), onClick: () => guard(() => openCheck(c.id), setClashError) },
              `Check ${c.id.slice(0, 8)}`,
            ),
            h("span", { class: "muted" }, ` · ${c.status} · ${c.created_at}`),
          ),
        ),
      ),
    ),
    h(
      Show,
      { when: () => activeCheck() && pairs().length === 0 },
      h("p", { class: "muted" }, "No clashes in this check."),
    ),
    h(
      Show,
      { when: () => pairs().length > 0 },
      h(
        "table",
        { "aria-label": "Clash pairs" },
        h(
          "thead",
          null,
          h("tr", null, h("th", null, "Element A"), h("th", null, "Element B"), h("th", null, "Overlap"), h("th", null, "Status"), h("th", null, "Action")),
        ),
        h(
          "tbody",
          null,
          h(For, { each: () => pairs().slice(0, LIST_LIMIT) }, (/** @type {any} */ p) =>
            h(
              "tr",
              null,
              h("td", null, `${p.a_name} (${p.a_category})`),
              h("td", null, `${p.b_name} (${p.b_category})`),
              h("td", null, metres3(p.overlap_volume)),
              h("td", null, p.approved ? `Approved${p.approval_reason ? `: ${p.approval_reason}` : ""}` : "Open"),
              h(
                "td",
                null,
                h("button", { class: "plain", onClick: () => showInView(p) }, "Show in 3D"),
                " ",
                p.approved
                  ? h("button", { class: "plain", onClick: () => withdraw(p) }, "Withdraw")
                  : h("button", { class: "plain", onClick: () => approve(p) }, "Approve"),
              ),
            ),
          ),
        ),
      ),
    ),
    h(
      Show,
      { when: () => pairs().length > LIST_LIMIT },
      h("p", { class: "muted" }, () => `Showing ${LIST_LIMIT} of ${pairs().length} pairs.`),
    ),

    // --- diff ---
    h("h3", null, "Compare two revisions"),
    h(
      "div",
      { class: "row" },
      h("select", { "aria-label": "Base model", value: () => diffBase(), onChange: (/** @type {Event} */ e) => setDiffBase(/** @type {HTMLSelectElement} */ (e.currentTarget).value) }, h("option", { value: "" }, "Base…"), modelOptions()),
      h("select", { "aria-label": "Compared model", value: () => diffCompare(), onChange: (/** @type {Event} */ e) => setDiffCompare(/** @type {HTMLSelectElement} */ (e.currentTarget).value) }, h("option", { value: "" }, "Compared…"), modelOptions()),
      h("button", { disabled: () => !props.token, onClick: compare }, "Compare"),
    ),
    h("p", { role: "alert", class: "error" }, () => diffError()),
    h(
      Show,
      { when: () => diff() },
      h(
        "div",
        null,
        h("p", null, () => {
          const d = diff();
          return d ? `Added ${d.added} · removed ${d.removed} · moved ${d.moved} · renamed ${d.renamed} · unchanged ${d.unchanged}` : "";
        }),
        h(
          "ul",
          null,
          h(For, { each: () => (diff()?.changes ?? []).slice(0, LIST_LIMIT) }, (/** @type {any} */ c) =>
            h("li", null, `${c.kind} · ${c.name} (${c.category})${c.detail ? ` · ${c.detail}` : ""}`),
          ),
        ),
      ),
    ),

    // --- compliance ---
    h("h3", null, "Rule check"),
    h(
      "div",
      { class: "row" },
      h("select", { "aria-label": "Model to check", value: () => ruleModel(), onChange: (/** @type {Event} */ e) => setRuleModel(/** @type {HTMLSelectElement} */ (e.currentTarget).value) }, h("option", { value: "" }, "Model…"), modelOptions()),
      h(
        "select",
        {
          "aria-label": "Stored rule set",
          value: () => storedId(),
          onChange: (/** @type {Event} */ e) => setStoredId(/** @type {HTMLSelectElement} */ (e.currentTarget).value),
        },
        h("option", { value: "" }, "Pasted rule set"),
        h(For, { each: () => stored() }, (/** @type {any} */ r) =>
          h("option", { value: r.id }, `${r.rule_set_id} ${r.version}`),
        ),
      ),
      h("button", { class: "plain", onClick: loadExample }, "Load example rule set"),
      h("button", { disabled: () => !props.token, onClick: save }, "Save rule set"),
      h("button", { disabled: () => !props.token, onClick: check }, "Check"),
    ),
    h("textarea", {
      "aria-label": "Rule set JSON",
      rows: 6,
      style: "width: 100%",
      value: () => ruleText(),
      onInput: (/** @type {Event} */ e) => setRuleText(/** @type {HTMLTextAreaElement} */ (e.currentTarget).value),
    }),
    h("p", { role: "status", class: "muted" }, () => ruleMessage()),
    h("p", { role: "alert", class: "error" }, () => ruleError()),
    h(
      Show,
      { when: () => report() },
      h(
        "div",
        null,
        h("p", null, () => {
          const r = report();
          if (!r) return "";
          const verdict = r.compliant ? "Compliant" : `${r.failed} failing result(s)`;
          return `${verdict} · ${r.passed} passed · rule set ${r.rule_set.id} ${r.rule_set.version}`;
        }),
        h(
          "ul",
          null,
          h(For, { each: () => (report()?.failures ?? []).slice(0, LIST_LIMIT) }, (/** @type {any} */ f) =>
            h("li", null, `${f.name} (${f.category}) · ${f.rule} · ${f.reason}`),
          ),
        ),
      ),
    ),
  );
}

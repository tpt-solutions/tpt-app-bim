// SPDX-License-Identifier: MIT OR Apache-2.0
// Browser check of the web app against a running stack. It seeds two models and a project through
// the API, then drives the page in headless Chrome over the DevTools protocol, the way a user would,
// and asserts on the visible text. No dependencies: it needs Node 22 (fetch and WebSocket).
//
// Usage (see README, "Browser check"):
//   1. Run the server (cargo run -p tpt-app-bim-server) with the database and blob store configured.
//   2. Run the web app (npm run dev in apps/tpt-app-bim-web).
//   3. Start Chrome with a DevTools port:
//        chrome --headless=new --remote-debugging-port=9222 --user-data-dir=<a new folder>
//   4. TPT_TOKEN=$(cargo run -q -p tpt-app-bim-server -- dev-token) node scripts/browser-check/run.mjs
//
// Environment: TPT_TOKEN (required), APP_URL (default http://localhost:5180/),
// API_URL (default http://127.0.0.1:8080), DEVTOOLS_URL (default http://127.0.0.1:9222).
import { readFileSync } from "node:fs";

const APP = process.env.APP_URL ?? "http://localhost:5180/";
const API = process.env.API_URL ?? "http://127.0.0.1:8080";
const DEVTOOLS = process.env.DEVTOOLS_URL ?? "http://127.0.0.1:9222";
const TOKEN = process.env.TPT_TOKEN;
if (!TOKEN) {
  console.error("Set TPT_TOKEN to a token the server accepts (cargo run -p tpt-app-bim-server -- dev-token).");
  process.exit(2);
}
const IFC_TEXT = readFileSync(new URL("../../crates/tpt-app-bim-api/tests/fixtures/extruded-walls-openings.ifc", import.meta.url), "utf8");
const IFC = Buffer.from(IFC_TEXT);
// Model B: the same geometry with every GlobalId changed (a different design, same shapes),
// so its elements overlap model A's but are different elements.
const IFC_B = Buffer.from(IFC_TEXT.replace(/(=IFC\w+\(')([^']+)'/g, (m, pre, g) => `${pre}${[...g].reverse().join("")}'`));

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`);
};

// ---- seed data through the API ----------------------------------------------------------
async function api(path, opts = {}) {
  const res = await fetch(API + path, {
    ...opts,
    headers: { Authorization: `Bearer ${TOKEN}`, ...(opts.headers ?? {}) },
  });
  const text = await res.text();
  return { status: res.status, body: text ? JSON.parse(text) : null };
}

const projectName = `Browser run ${new Date().toISOString().replace(/[:.]/g, "-")}`;
const created = await api("/api/v1/projects", {
  method: "POST",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify({ name: projectName }),
});
const projectId = created.body.id;
const up1 = await api(`/api/v1/projects/${projectId}/models`, { method: "POST", body: IFC });
const up2 = await api(`/api/v1/projects/${projectId}/models`, { method: "POST", body: IFC_B });
const modelA = up1.body.id;
const modelB = up2.body.id;
console.log(`seeded project ${projectId}, models ${modelA} ${modelB}`);

// ---- DevTools ---------------------------------------------------------------------------
const targets = await (await fetch(`${DEVTOOLS}/json/list`)).json();
const page = targets.find((t) => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.onopen = resolve;
  ws.onerror = reject;
});

let nextId = 0;
const pending = new Map();
const prompts = [];
const consoleErrors = [];
const dialogs = [];

ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  if (msg.id && pending.has(msg.id)) {
    pending.get(msg.id)(msg);
    pending.delete(msg.id);
    return;
  }
  if (msg.method === "Page.javascriptDialogOpening") {
    dialogs.push(msg.params.message);
    const promptText = prompts.length ? prompts.shift() : "";
    send("Page.handleJavaScriptDialog", { accept: true, promptText });
  }
  if (msg.method === "Runtime.exceptionThrown") {
    consoleErrors.push(msg.params.exceptionDetails.exception?.description ?? "exception");
  }
  if (msg.method === "Runtime.consoleAPICalled" && msg.params.type === "error") {
    consoleErrors.push(msg.params.args.map((a) => a.value ?? a.description).join(" "));
  }
};

function send(method, params = {}) {
  const id = ++nextId;
  return new Promise((resolve) => {
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
}

async function evaluate(expression) {
  const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (r.result.exceptionDetails) throw new Error(r.result.exceptionDetails.text);
  return r.result.result.value;
}

async function waitFor(what, predicate, timeoutMs = 20000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await evaluate(predicate)) return true;
    await new Promise((r) => setTimeout(r, 300));
  }
  check(`timed out waiting for: ${what}`, false);
  const alerts = await evaluate(`[...document.querySelectorAll('[role=alert],[role=status]')].map(e => e.textContent.trim()).filter(Boolean).join(' | ')`);
  console.log("  alerts and status:", JSON.stringify(alerts));
  console.log("  dialogs seen:", JSON.stringify(dialogs));
  return false;
}

const bodyHas = (text) => `document.body.innerText.includes(${JSON.stringify(text)})`;
const clickButton = (text, index = 0) =>
  evaluate(`(() => {
    const all = [...document.querySelectorAll('button')].filter(b => b.textContent.trim() === ${JSON.stringify(text)} && !b.disabled);
    const b = all[${index}];
    if (!b) return false;
    b.click();
    return true;
  })()`);
const setInput = (label, value) =>
  evaluate(`(() => {
    const el = document.querySelector('input[aria-label=${JSON.stringify(label)}], textarea[aria-label=${JSON.stringify(label)}]');
    if (!el) return false;
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  })()`);
const setSelect = (label, value) =>
  evaluate(`(() => {
    const el = document.querySelector('select[aria-label=${JSON.stringify(label)}]');
    if (!el) return false;
    el.value = ${JSON.stringify(value)};
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return el.value === ${JSON.stringify(value)};
  })()`);

// ---- the run ----------------------------------------------------------------------------
await send("Page.enable");
await send("Runtime.enable");
await send("Page.navigate", { url: APP });
await waitFor("the token field", `!!document.querySelector('input[aria-label="Access token"]')`);
check("app loads", await evaluate(bodyHas("tpt-app-bim")));

await setInput("Access token", TOKEN);
await clickButton("Load projects");
await waitFor("projects loaded", bodyHas("Loaded"));
check("projects load with the token", await evaluate(bodyHas(projectName)));

await clickButton(projectName);
await waitFor("models listed", bodyHas("Models in "));
check("project opens and lists its models", await evaluate(bodyHas("Stored models")));

// 3D viewer and raising an issue from the view
await waitFor("the model list", `[...document.querySelectorAll("button")].some(b => b.textContent.trim() === "View 3D")`);
const clicked = await clickButton("View 3D", 0);
console.log("  View 3D clicked:", clicked);
await waitFor("the model renders", bodyHas("element(s)"), 60000);
console.log("  viewer status:", JSON.stringify(await evaluate(`document.querySelector('section.viewer-panel')?.innerText.slice(0, 200)`)));
check("3D viewer shows the model", await evaluate(bodyHas("element(s)")));

prompts.push("Browser issue from the 3D view");
await clickButton("Raise issue from this view");
await waitFor("issue appears in the list", bodyHas("Browser issue from the 3D view"));
check("issue raised from the 3D view appears in the list", await evaluate(bodyHas("Browser issue from the 3D view")));

await evaluate(`[...document.querySelectorAll('button.plain')].find(b => b.textContent.trim() === 'Browser issue from the 3D view').click(), true`);
await waitFor("viewpoint summary", bodyHas("Raised from a 3D view"));
check("issue detail shows the viewpoint", await evaluate(bodyHas("camera saved")));

// Live update (ADR-0020): an issue created by another client appears without a reload.
await fetch(`${API}/api/v1/projects/${projectId}/issues`, {
  method: "POST",
  headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
  body: JSON.stringify({ title: "Pushed from another client" }),
});
await waitFor("the pushed issue", bodyHas("Pushed from another client"), 15000);
check("an issue created elsewhere appears without a reload", await evaluate(bodyHas("Pushed from another client")));

// clash review
await setSelect("Model A", modelA);
await setSelect("Model B", modelB);
await clickButton("Run check");
await waitFor("clash pairs table", `!!document.querySelector('table[aria-label="Clash pairs"]')`, 120000);
const pairRows = await evaluate(`document.querySelectorAll('table[aria-label="Clash pairs"] tbody tr').length`);
check("clash check runs and lists pairs", pairRows > 0, `${pairRows} pair(s)`);

// The pair's first element lives in model A, which is the model on screen. Highlighting it
// proves the element index maps the 3D node to the element id of the clash result.
await clickButton("Show in 3D", 0);
await waitFor("the pair highlighted in 3D", bodyHas("Highlighting 1 element(s) in the 3D view."));
check("Show in 3D highlights the pair's element in the viewer", await evaluate(bodyHas("Highlighting 1 element(s) in the 3D view.")));

prompts.push("door swing, by design");
await clickButton("Approve", 0);
await waitFor("approval shown", bodyHas("Approved: door swing, by design"));
check("approving a pair records the reason", await evaluate(bodyHas("Approved: door swing, by design")));

const withdrawable = await evaluate(`[...document.querySelectorAll('button')].some(b => b.textContent.trim() === 'Withdraw')`);
check("an approved pair offers Withdraw", withdrawable);
if (withdrawable) {
  await clickButton("Withdraw", 0);
  await waitFor("approval withdrawn", `!document.body.innerText.includes("Approved: door swing")`);
  check("withdrawing an approval clears it", !(await evaluate(bodyHas("Approved: door swing"))));
}

// revision diff
await setSelect("Base model", modelA);
await setSelect("Compared model", modelA);
await clickButton("Compare");
await waitFor("diff summary", bodyHas("unchanged"));
check("diff of a model with itself reports no changes", await evaluate(bodyHas("Added 0 · removed 0 · moved 0")));
await setSelect("Base model", modelA);
await setSelect("Compared model", modelB);
await clickButton("Compare");
await waitFor("diff of the two designs", bodyHas("Added 2 · removed 2"));
check("diff of two designs with different ids lists changes", await evaluate(bodyHas("Added 2 · removed 2")));

// rule check
await setSelect("Model to check", modelA);
await clickButton("Load example rule set");
await waitFor("example loaded", `document.querySelector('textarea[aria-label="Rule set JSON"]').value.includes("test/volume")`);
check("example rule set loads from the app", true);
await clickButton("Check");
await waitFor("compliance report", bodyHas("rule set test/volume"));
check("rule set runs and reports", await evaluate(bodyHas("rule set test/volume")));

// rule library: save the example, then run the stored version
await clickButton("Save rule set");
await waitFor("the rule set saved", bodyHas("Stored test/volume 1.0.0."));
check("a rule set is saved to the project library", await evaluate(bodyHas("Stored test/volume 1.0.0.")));
const picked = await evaluate(`(() => {
  const sel = document.querySelector('select[aria-label="Stored rule set"]');
  const opt = sel && [...sel.options].find((o) => o.text.startsWith("test/volume"));
  if (!opt) return false;
  sel.value = opt.value;
  sel.dispatchEvent(new Event("change", { bubbles: true }));
  return sel.value === opt.value;
})()`);
check("the stored rule set can be chosen", picked);
await clickButton("Check");
await waitFor("the stored rule set report", bodyHas("rule set test/volume"));
check("a stored rule set runs over the model", await evaluate(bodyHas("rule set test/volume")));

check("no uncaught errors in the page", consoleErrors.length === 0, consoleErrors.slice(0, 3).join(" | "));

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} checks passed`);
ws.close();
process.exit(failed.length ? 1 : 0);

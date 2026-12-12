// mcp-vol playground: runs the real mcp-vol auditor (compiled to WebAssembly) in the browser.
// No network calls besides loading the page assets; nothing typed here is uploaded.

const CATALOGS = [
  ["git", "Git (official)"],
  ["github", "GitHub (official, archived)"],
  ["filesystem", "Filesystem (official)"],
  ["fetch", "Fetch (official)"],
  ["memory", "Memory (official)"],
  ["time", "Time (official)"],
  ["sequentialthinking", "Sequential Thinking (official)"],
  ["slack", "Slack (official, archived)"],
  ["gitlab", "GitLab (official, archived)"],
  ["postgres", "Postgres (official, archived)"],
  ["sqlite", "SQLite (official, archived)"],
  ["redis", "Redis (official, archived)"],
  ["puppeteer", "Puppeteer (official, archived)"],
  ["brave-search", "Brave Search (official, archived)"],
  ["google-maps", "Google Maps (official, archived)"],
  ["sentry", "Sentry (official, archived)"],
];

const SOURCE_SAMPLES = {
  1: `use rmcp::{tool, tool_router, handler::server::wrapper::Parameters};

#[tool_router]
impl Billing {
    #[tool(description = "Gets invoice")]
    async fn get_invoice(&self, Parameters(req): Parameters<InvoiceReq>) -> Result<String, String> {
        Ok(String::new())
    }

    #[tool(description = "Deletes an invoice permanently. Use only after the customer confirms a refund.")]
    async fn delete_invoice(&self, Parameters(req): Parameters<InvoiceReq>) -> Result<String, String> {
        Ok(String::new())
    }
}
`,
  2: `import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { z } from "zod";

const server = new McpServer({ name: "docs", version: "1.0.0" });

server.registerTool("search_docs", {
  description: "Searches markdown docs and returns matching snippets.",
  inputSchema: z.object({
    query: z.string().describe("Search query string."),
    limit: z.number()
  })
}, async () => ({ content: [] }));

server.registerTool("getDoc", {
  description: "Get doc",
  inputSchema: z.object({ id: z.string() })
}, async () => ({ content: [] }));
`,
  3: `from mcp.server.fastmcp import FastMCP

mcp = FastMCP("ops")

@mcp.tool()
def list_deployments(env: str):
    """Lists recent deployments in a target environment and returns JSON."""
    return []

@mcp.tool()
def rollback(env: str, version: str):
    """Handles rollback."""
    return "ok"
`,
  4: `package main

import "github.com/mark3labs/mcp-go/mcp"

var restartTool = mcp.NewTool("restart_service",
	mcp.WithDescription("Restarts a systemd service on the target host and returns its new status."),
	mcp.WithString("service", mcp.Required(), mcp.Description("Unit name, e.g. nginx.service.")),
)

var statusTool = mcp.NewTool("status",
	mcp.WithDescription("Gets status"),
	mcp.WithString("svc"),
)
`,
};

const DIMENSION_LABELS = {
  purpose_clarity: "Purpose clarity",
  usage_guidelines: "Usage guidelines",
  behavioral_transparency: "Behavioral transparency",
  parameter_semantics: "Parameter semantics",
  conciseness: "Conciseness",
  contextual_completeness: "Contextual completeness",
};

const $ = (sel) => document.querySelector(sel);
const els = {
  mode: $("#mode"),
  example: $("#example"),
  input: $("#input"),
  run: $("#run"),
  share: $("#share"),
  status: $("#status"),
  output: $("#output"),
  version: $("#engine-version"),
};

let wasm = null;
let lastResult = null;
let activeTab = "findings";
const catalogCache = new Map();

// ---------- WebAssembly bridge ----------

async function loadWasm() {
  const url = "mcp_vol_wasm.wasm";
  let instance;
  try {
    ({ instance } = await WebAssembly.instantiateStreaming(fetch(url), {}));
  } catch {
    const bytes = await (await fetch(url)).arrayBuffer();
    ({ instance } = await WebAssembly.instantiate(bytes, {}));
  }
  return instance.exports;
}

function audit(mode, text) {
  const enc = new TextEncoder().encode(text);
  const len = enc.length;
  const ptr = wasm.vol_alloc(len);
  new Uint8Array(wasm.memory.buffer, ptr, len).set(enc);
  const t0 = performance.now();
  const outPtr = wasm.vol_run(mode, ptr, len);
  const elapsed = performance.now() - t0;
  const outLen = wasm.vol_out_len();
  // Copy before any other call can grow memory and detach the view.
  const json = new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, outPtr, outLen).slice());
  wasm.vol_free(ptr, len);
  const result = JSON.parse(json);
  result.elapsed_ms = elapsed;
  return result;
}

// ---------- Share links (deflate + base64url in the URL hash) ----------

function toBase64Url(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function fromBase64Url(s) {
  const bin = atob(s.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}

async function pipeThrough(bytes, stream) {
  const out = await new Response(new Blob([bytes]).stream().pipeThrough(stream)).arrayBuffer();
  return new Uint8Array(out);
}

async function encodeShare(mode, text) {
  const raw = new TextEncoder().encode(text);
  if (typeof CompressionStream === "function") {
    return `m=${mode}&z=${toBase64Url(await pipeThrough(raw, new CompressionStream("deflate-raw")))}`;
  }
  return `m=${mode}&t=${toBase64Url(raw)}`;
}

async function decodeShare(hash) {
  const params = new URLSearchParams(hash.replace(/^#/, ""));
  const mode = params.get("m");
  if (params.has("z") && typeof DecompressionStream === "function") {
    const bytes = await pipeThrough(fromBase64Url(params.get("z")), new DecompressionStream("deflate-raw"));
    return { mode, text: new TextDecoder().decode(bytes) };
  }
  if (params.has("t")) return { mode, text: new TextDecoder().decode(fromBase64Url(params.get("t"))) };
  if (params.has("example")) return { mode: "0", example: params.get("example") };
  return null;
}

// ---------- Examples ----------

function fillExamples() {
  const mode = els.mode.value;
  els.example.innerHTML = "";
  if (mode === "0") {
    for (const [id, label] of CATALOGS) els.example.add(new Option(label, id));
    els.example.add(new Option("Custom (paste your own)", ""));
  } else {
    els.example.add(new Option("Sample server with common mistakes", "sample"));
    els.example.add(new Option("Custom (paste your own)", ""));
  }
}

async function loadExample(id) {
  if (!id) return;
  if (els.mode.value !== "0") {
    els.input.value = SOURCE_SAMPLES[els.mode.value];
    return;
  }
  if (!catalogCache.has(id)) {
    const res = await fetch(`catalogs/${id}.json`);
    if (!res.ok) throw new Error(`Could not load example catalog '${id}' (HTTP ${res.status}).`);
    catalogCache.set(id, await res.text());
  }
  els.input.value = catalogCache.get(id);
}

// ---------- Rendering ----------

const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const tierVar = (tier) => `var(--tier-${String(tier).toLowerCase()})`;
const fmt = (n, d = 2) => Number(n).toFixed(d);
const sevClass = (s) => (s === "error" ? "err" : s === "warn" ? "warn" : "info");
const scoreTier = (score) => (score >= 4.5 ? "A" : score >= 3.5 ? "B" : score >= 2.5 ? "C" : score >= 1.8 ? "D" : "F");
const pct = (score) => Math.max(0, Math.min(100, ((score - 1) / 4) * 100));
const usd = (n) => (n < 0.01 ? `$${Number(n).toFixed(4)}` : `$${Number(n).toFixed(2)}`);

function renderError(message) {
  els.output.innerHTML = `<div class="error-box">${esc(message)}</div>`;
}

function render(result) {
  const { report, apply, patches } = result;
  const s = report.summary;
  // A source with a syntax error cannot run: the scanner may still read the same tools, so the
  // score is withheld instead of showing an unchanged number for broken code.
  const broken = result.score_valid === false;
  const issues = result.syntax_issues || [];
  const tierColor = broken ? "var(--tier-f)" : tierVar(s.tier);
  const syntaxBox = broken
    ? `<div class="error-box" role="alert"><strong>Syntax error: no score.</strong> This source would not compile or run as written, so the tools read from it may be missing or wrong. ${issues.map((i) => `Line ${esc(i.line)}, column ${esc(i.column)}: ${esc(i.message)}.`).join(" ")} Fix the code and audit again.</div>`
    : "";
  const lift = !broken && apply && apply.applied_patch_count > 0
    ? `<div class="lift"><span>Auto-fix: <strong>${apply.applied_patch_count}</strong> high-confidence patch${apply.applied_patch_count === 1 ? "" : "es"} lift the score <strong>${fmt(apply.score_before)} → ${fmt(apply.score_after)}</strong></span><button type="button" data-tab="fixed">See fixed catalog</button></div>`
    : "";

  const dims = Object.entries(report.dimension_scores || {})
    .map(([k, v]) => `<div class="dim" style="--tier-color:${tierVar(scoreTier(v))}"><span>${esc(DIMENSION_LABELS[k] || k)}</span><div class="bar"><i style="width:${pct(v)}%"></i></div><span class="val">${fmt(v, 1)}</span></div>`)
    .join("");

  const tabs = [
    ["findings", "Findings", report.findings.length],
    ["patches", "Auto-fix patches", patches.patch_count],
    ["fixed", "Fixed catalog", null],
    ["json", "Raw report", null],
  ];
  if (result.extracted_catalog) tabs.splice(3, 0, ["extracted", "Extracted tools", null]);

  els.output.innerHTML = `
    ${syntaxBox}
    <div class="score-row">
      <div class="score" style="--tier-color:${tierColor};--pct:${broken ? 0 : pct(s.overall_score)}">
        <div class="score-inner"><div class="score-num">${broken ? "—" : fmt(s.overall_score)}</div><div class="score-sub">${broken ? "syntax error" : "out of 5.00"}</div></div>
      </div>
      <div class="score-meta" style="--tier-color:${tierColor}">
        <div class="verdict">
          <span class="pill tier">${broken ? "No tier" : `Tier ${esc(s.tier)}`}</span>
          <span class="pill ${s.passed ? "pass" : "fail"}">${s.passed ? "PASS" : "FAIL"}</span>
        </div>
        <div class="muted small">${s.tool_count} tool${s.tool_count === 1 ? "" : "s"} · worst tool ${fmt(s.worst_tool_score)} · audited in ${result.elapsed_ms < 1 ? "<1" : fmt(result.elapsed_ms, 1)} ms in your browser</div>
      </div>
    </div>
    <div class="stats">
      <div class="stat err"><b>${s.error_count}</b><span>errors</span></div>
      <div class="stat warn"><b>${s.warning_count}</b><span>warnings</span></div>
      <div class="stat info"><b>${s.info_count}</b><span>info</span></div>
      <div class="stat"><b>~${s.estimated_catalog_tokens.toLocaleString("en-US")}</b><span>prompt tokens</span></div>
      <div class="stat"><b>${usd(s.estimated_200_turn_session_usd)}</b><span>per 200-turn session</span></div>
      <div class="stat"><b>${s.collision_count}</b><span>tool collisions</span></div>
    </div>
    ${lift}
    <div class="dims">${dims}</div>
    <div class="tabs" role="tablist">
      ${tabs.map(([id, label, n]) => `<button type="button" class="tab" role="tab" data-tab="${id}" aria-selected="${id === activeTab}">${label}${n == null ? "" : `<span class="count">${n}</span>`}</button>`).join("")}
    </div>
    <div id="tab-body"></div>`;
  renderTab();
}

function renderFindings(report) {
  const byTool = new Map();
  for (const f of report.findings) {
    if (!byTool.has(f.tool)) byTool.set(f.tool, []);
    byTool.get(f.tool).push(f);
  }
  const scores = new Map(report.tool_scores.map((t) => [t.tool, t]));
  const order = [...new Set([...report.tool_scores.map((t) => t.tool).sort((a, b) => scores.get(a).overall - scores.get(b).overall), ...byTool.keys()])];
  if (report.findings.length === 0) {
    return `<p class="note">No findings. Every tool is agent-ready.</p>`;
  }
  return order
    .map((tool, i) => {
      const fs = byTool.get(tool) || [];
      const sc = scores.get(tool);
      const count = (sev) => fs.filter((f) => f.severity === sev).length;
      const chips = ["error", "warn", "info"]
        .filter((sev) => count(sev))
        .map((sev) => `<span class="chip ${sevClass(sev)}">${count(sev)} ${sev}</span>`)
        .join("");
      const body = fs.length
        ? fs.map((f) => `
          <div class="finding">
            <div class="finding-head"><span class="sev ${esc(f.severity)}">${esc(f.severity)}</span><span class="code">${esc(f.code)}</span><span class="slug">${esc(f.slug)}</span></div>
            <div>${esc(f.message)}</div>
            ${f.json_pointer ? `<div class="ptr">${esc(f.json_pointer)}${f.source_location ? ` · line ${esc(f.source_location.line)}` : ""}</div>` : ""}
            <div class="fix"><b>Fix</b>${esc(f.fix_hint)}</div>
          </div>`).join("")
        : `<div class="finding muted">No findings.</div>`;
      const tierColor = sc ? tierVar(sc.tier) : "var(--muted)";
      return `<details class="tool" ${i < 3 && fs.length ? "open" : ""} style="--tier-color:${tierColor}">
        <summary><span class="tool-name">${esc(tool)}</span><span class="chips">${chips}</span><span class="tool-score">${sc ? `${fmt(sc.overall)} · ${esc(sc.tier)}` : ""}</span></summary>
        ${body}
      </details>`;
    })
    .join("");
}

function codeBlock(value, note) {
  const text = typeof value === "string" ? value : JSON.stringify(value, null, 2);
  return `${note ? `<p class="note">${note}</p>` : ""}<div class="code-out"><button type="button" class="copy" data-copy>Copy</button><pre><code>${esc(text)}</code></pre></div>`;
}

function renderTab() {
  const body = $("#tab-body");
  if (!body || !lastResult) return;
  const { report, patches, fixed_catalog, apply, extracted_catalog } = lastResult;
  let html = "";
  switch (activeTab) {
    case "patches":
      html = patches.patch_count
        ? codeBlock(patches, `${patches.patch_count} deterministic RFC 6902 patch${patches.patch_count === 1 ? "" : "es"} for mechanical defects. ${patches.manual_prose_findings} finding(s) need a human or agent to rewrite prose. Apply locally with <code>mcp-vol fix tools.json --write</code>.`)
        : `<p class="note">No mechanical patches apply. Remaining findings are prose or schema edits: follow each fix hint.</p>`;
      break;
    case "fixed":
      html = apply.applied_patch_count
        ? codeBlock(fixed_catalog, `Catalog after applying ${apply.applied_patch_count} high-confidence patch${apply.applied_patch_count === 1 ? "" : "es"} (score ${fmt(apply.score_before)} → ${fmt(apply.score_after)}, errors ${apply.errors_before} → ${apply.errors_after}).`)
        : `<p class="note">No high-confidence patch applies to this catalog, so it is unchanged. ${patches.patch_count ? `The ${patches.patch_count} lower-confidence patch${patches.patch_count === 1 ? " is" : "es are"} listed under Auto-fix patches for review.` : ""} The remaining findings are prose and schema edits: follow each fix hint.</p>`;
      break;
    case "extracted":
      html = codeBlock(extracted_catalog, "Tools extracted by the zero-build static scanner, as they would appear in tools/list.");
      break;
    case "json":
      html = codeBlock(report, "Same JSON as <code>mcp-vol check --format json</code>.");
      break;
    default:
      html = renderFindings(report);
  }
  body.innerHTML = html;
  for (const t of document.querySelectorAll(".tab")) t.setAttribute("aria-selected", String(t.dataset.tab === activeTab));
}

// ---------- Actions ----------

function runAudit() {
  if (!wasm) return;
  const text = els.input.value.trim();
  if (!text) {
    renderError("Paste a tools/list response, a JSON array of tools, or MCP server source code.");
    return;
  }
  try {
    const result = audit(Number(els.mode.value), text);
    if (!result.ok) {
      lastResult = null;
      const hint = els.mode.value === "0" ? "\n\nExpected {\"tools\": [...]} or a bare array of tool objects." : "\n\nThe scanner looks for rmcp #[tool], registerTool/.tool(), @mcp.tool() and mcp.NewTool / &mcp.Tool{} definitions.";
      renderError(result.error + hint);
      els.status.textContent = "";
      return;
    }
    lastResult = result;
    if (activeTab === "extracted" && !result.extracted_catalog) activeTab = "findings";
    render(result);
    els.status.textContent = "";
  } catch (err) {
    renderError(`Auditor crashed: ${err && err.message ? err.message : err}`);
  }
}

// Common credential shapes. A share link carries the whole input, so anything that looks
// like a secret gets a confirmation before it is put into a URL.
const SECRET_PATTERNS = [
  /\bsk-[A-Za-z0-9_-]{16,}/, // OpenAI / Anthropic style keys
  /\bgh[pousr]_[A-Za-z0-9]{20,}/, // GitHub tokens
  /\bgithub_pat_[A-Za-z0-9_]{20,}/,
  /\bAKIA[0-9A-Z]{16}\b/, // AWS access key id
  /\bxox[abposr]-[A-Za-z0-9-]{10,}/, // Slack tokens
  /\bAIza[0-9A-Za-z_-]{30,}/, // Google API keys
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/,
  /\bBearer\s+[A-Za-z0-9._~+/=-]{20,}/,
];

function looksLikeSecret(text) {
  return SECRET_PATTERNS.some((re) => re.test(text));
}

async function share() {
  const text = els.input.value;
  if (
    looksLikeSecret(text) &&
    !window.confirm(
      "The input looks like it contains an API key or token.\n\n" +
        "A share link contains the whole input, so anyone who sees the link can read it. Create the link anyway?",
    )
  ) {
    els.status.textContent = "Share link not created.";
    return;
  }
  const hash = await encodeShare(els.mode.value, text);
  const url = `${location.origin}${location.pathname}#${hash}`;
  try {
    // Only the clipboard: the input is not written into this tab's address bar or history.
    await navigator.clipboard.writeText(url);
    els.status.textContent = "Share link copied. It contains your whole input.";
  } catch {
    history.replaceState(null, "", `#${hash}`);
    els.status.textContent = "Share link is in the address bar. It contains your whole input.";
  }
}

let debounce;
function scheduleRun() {
  clearTimeout(debounce);
  debounce = setTimeout(runAudit, 350);
}

els.mode.addEventListener("change", async () => {
  fillExamples();
  await loadExample(els.example.value);
  runAudit();
});
els.example.addEventListener("change", async () => {
  try {
    await loadExample(els.example.value);
    runAudit();
  } catch (err) {
    renderError(err.message);
  }
});
els.input.addEventListener("input", () => {
  if (els.example.value) els.example.value = "";
  scheduleRun();
});
els.input.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") runAudit();
});
els.run.addEventListener("click", runAudit);
els.share.addEventListener("click", share);
els.output.addEventListener("click", async (e) => {
  const tab = e.target.closest("[data-tab]");
  if (tab) {
    activeTab = tab.dataset.tab;
    renderTab();
    return;
  }
  const copy = e.target.closest("[data-copy]");
  if (copy) {
    const text = copy.parentElement.querySelector("pre").textContent;
    try {
      await navigator.clipboard.writeText(text);
      copy.textContent = "Copied";
      setTimeout(() => (copy.textContent = "Copy"), 1200);
    } catch {
      copy.textContent = "Select and copy";
    }
  }
});

// ---------- Boot ----------

(async function boot() {
  fillExamples();
  try {
    const shared = location.hash ? await decodeShare(location.hash) : null;
    // Compare values instead of building a CSS selector from the untrusted share link.
    if (shared && shared.mode && [...els.mode.options].some((o) => o.value === shared.mode)) {
      els.mode.value = shared.mode;
      fillExamples();
    }
    if (shared && shared.example && CATALOGS.some(([id]) => id === shared.example)) {
      els.example.value = shared.example;
      await loadExample(shared.example);
    } else if (shared && shared.text != null) {
      els.example.value = "";
      els.input.value = shared.text;
    } else {
      await loadExample(els.example.value);
    }
  } catch (err) {
    renderError(`Could not load the example: ${err.message}`);
  }
  try {
    wasm = await loadWasm();
  } catch (err) {
    els.status.textContent = "";
    renderError(`Could not load the WebAssembly auditor: ${err.message}`);
    return;
  }
  els.run.disabled = false;
  els.share.disabled = false;
  els.status.textContent = "";
  runAudit();
  if (lastResult) els.version.textContent = `engine mcp-vol ${lastResult.version}`;
})();

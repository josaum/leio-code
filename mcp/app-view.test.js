import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { runInNewContext } from "node:vm";
import { setImmediate as tick } from "node:timers/promises";
import Ajv from "ajv/dist/2020.js";

const schema = JSON.parse(readFileSync(new URL(import.meta.resolve("@modelcontextprotocol/ext-apps/schema.json"))));
const ajv = new Ajv({ strict: false }).addSchema(schema);
const source = readFileSync(new URL("app-view.js", import.meta.url), "utf8");
const origin = "https://host.invalid";

function harness(t, { hosted = false, openai } = {}) {
  const listeners = new Map();
  const messages = [];
  const status = {};
  const parent = { postMessage: (data, target) => messages.push({ ...structuredClone(data), target }) };
  const window = {
    parent, openai,
    addEventListener: (name, handler) => listeners.set(name, handler),
    removeEventListener: name => listeners.delete(name),
  };
  const document = { getElementById: () => status, documentElement: { dataset: {} } };
  const create = runInNewContext(source + "\ncreateLeioView", { window, document, setTimeout, clearTimeout, URL });
  const view = create(() => {}, { name: "leio-code", version: "1.0" }, hosted);
  const send = (data, overrides) => listeners.get("message")?.({
    origin, source: parent, data: { jsonrpc: "2.0", ...data }, ...overrides,
  });
  const check = (i, type) => {
    const { method, params } = messages[i];
    const validate = ajv.getSchema(schema.$id + "#/$defs/" + type);
    assert.ok(validate({ method, params }), ajv.errorsText(validate.errors));
  };
  async function connect(hostCapabilities) {
    check(0, "McpUiInitializeRequest");
    send({ id: messages[0].id, result: {
      protocolVersion: "2026-01-26", hostInfo: { name: "test", version: "1" },
      hostCapabilities, hostContext: { theme: "dark" },
    } });
    await tick();
    check(1, "McpUiInitializedNotification");
    assert.equal(messages[1].target, origin);
    assert.equal(document.documentElement.dataset.theme, "dark");
  }
  t.after(() => listeners.get("pagehide")?.());
  const globals = values => listeners.get("openai:set_globals")?.({ detail: { globals: values } });
  return { view, connect, messages, status, send, globals };
}

test("local App renders only negotiated parent messages and cannot run tools", async t => {
  const { view, connect, messages, status, send } = harness(t);
  const event = { method: "ui/notifications/tool-result", params: { structuredContent: { summary: "Index" } } };
  send(event);
  await connect({ serverTools: {} });
  assert.ok(!view.canCall);
  send(event, { source: {} });
  send(event, { origin: "https://untrusted.invalid" });
  assert.equal(view.toolOutput.summary, undefined);
  send(event);
  assert.equal(view.toolOutput.summary, "Index");
  send({ method: "ui/notifications/tool-cancelled", params: {} });
  assert.equal(status.textContent, "Query cancelled");
  send({ method: "ui/resource-teardown", params: {}, id: 0 });
  assert.equal(messages[2].id, 0);
  send({ ...event, params: {} });
  assert.equal(view.toolOutput.summary, "Index");
});

test("hosted App requests only negotiated actions and accepts a legacy ChatGPT bridge", async t => {
  const { view, connect, messages, send } = harness(t, { hosted: true });
  await connect({ serverTools: {}, openLinks: {} });
  assert.ok(view.canCall);
  send({ method: "ui/notifications/tool-input", params: { arguments: { repo_url: "demo/repo" } } });
  const result = view.callTool("inspect_repository_status", view.toolInput);
  assert.equal(messages[2].method, "tools/call");
  assert.equal(messages[2].params.arguments.repo_url, "demo/repo");
  send({ id: messages[2].id, result: { structuredContent: { ok: true } } });
  await result;
  assert.ok(view.toolOutput.ok);
  await view.openExternal("javascript:void(0)");
  assert.equal(messages.length, 3);
  const link = view.openExternal("https://example.org/");
  assert.equal(messages[3].method, "ui/open-link");
  send({ id: messages[3].id, result: {} });
  await link;
  const fallback = harness(t, { hosted: true, openai: {
    callTool: async name => ({ structuredContent: { name } }),
  } });
  await fallback.view.callTool("inspect_repository_status", {});
  assert.equal(fallback.view.toolOutput.name, "inspect_repository_status");
  const limited = harness(t, { hosted: true });
  await limited.connect({});
  assert.ok(!limited.view.canCall);
});

test("hosted actions ignore duplicate clicks and stale replies after cancellation or replacement", async t => {
  const { view, connect, messages, status, send } = harness(t, { hosted: true });
  await connect({ serverTools: {} });
  const refresh = () => view.callTool("inspect_repository_status", {});
  const cancelled = refresh();
  await refresh();
  assert.equal(messages.length, 3);
  send({ method: "ui/notifications/tool-cancelled", params: {} });
  await cancelled;
  assert.equal(status.textContent, "Query cancelled");
  const replacement = refresh();
  send({ id: messages[2].id, result: { structuredContent: { summary: "late" } } });
  assert.equal(status.textContent, "Running query…");
  send({ method: "ui/notifications/tool-result", params: { structuredContent: { summary: "new" } } });
  await replacement;
  send({ id: messages[3].id, result: { structuredContent: { summary: "older" } } });
  assert.equal(view.toolOutput.summary, "new");
  assert.equal(status.textContent, "");
  assert.equal(view.canOpen, false);
});

test("a failed action releases the button and a text-only result stays readable", async t => {
  const { view, connect, messages, status, send } = harness(t, { hosted: true });
  await connect({ serverTools: {} });
  const failed = view.callTool("inspect_repository_status", {});
  send({ id: messages[2].id, error: { code: -32603, message: "Host unavailable" } });
  await failed;
  assert.equal(status.textContent, "Host unavailable");
  const retry = view.callTool("inspect_repository_status", {});
  send({ id: messages[3].id, result: { content: [{ type: "text", text: "Index ready" }] } });
  await retry;
  assert.equal(status.textContent, "Index ready");
});

test("a failed refresh preserves the current view while a new host result replaces it", async t => {
  const { view, connect, messages, status, send } = harness(t, { hosted: true });
  await connect({ serverTools: {} });
  const report = { summary: "Current selection", repo_url: "demo/first" };
  send({ method: "ui/notifications/tool-result", params: { structuredContent: report } });
  const failure = { isError: true, content: [{ type: "text", text: "Repository offline" }] };
  const action = view.callTool("inspect_repository_status", {});
  send({ id: messages.at(-1).id, result: failure });
  assert.equal(await action, undefined);
  assert.equal(view.toolOutput, report);
  assert.match(status.textContent, /Repository offline\nShowing the previous result/);
  send({ method: "ui/notifications/tool-result", params: failure });
  assert.equal(view.toolOutput.repo_url, undefined);
  assert.equal(status.textContent, "Repository offline");
});

test("a doctor warning is still a result and supersedes the old status", async t => {
  const { view, connect, messages, status, send } = harness(t, { hosted: true });
  await connect({ serverTools: {} });
  send({ method: "ui/notifications/tool-result", params: { structuredContent: { summary: "Old" } } });
  const action = view.callTool("audit_repository_contracts", { kind: "all" });
  const report = { envelope: { summary: "One warning", entities: [{ doctor: "hygiene", warning_count: 1 }] } };
  send({ id: messages.at(-1).id, result: {
    isError: true, content: [{ type: "text", text: "One warning" }], structuredContent: report,
  } });
  assert.equal((await action).structuredContent, report);
  assert.equal(view.toolOutput, report);
  assert.equal(status.textContent, "");
});

test("legacy globals supersede an outstanding action without blocking a new refresh", async t => {
  const pending = [];
  const { view, globals } = harness(t, { hosted: true, openai: {
    callTool: () => new Promise(resolve => pending.push(resolve)),
  } });
  const old = view.callTool("inspect_repository_status", {});
  globals({ toolOutput: { summary: "New host selection" } });
  const retry = view.callTool("inspect_repository_status", {});
  pending[1]({ structuredContent: { summary: "Updated" } });
  await retry;
  pending[0]({ isError: true });
  await old;
  assert.equal(view.toolOutput.summary, "Updated");
});

const { evidence, resultIndex, pageRange, resultPager } = runInNewContext(readFileSync(new URL("app-results.js", import.meta.url), "utf8") + "\nLeioResults");

test("context preserves rank and accounts for omitted files without duplicate anchors", () => {
  const files = [{ path: "mcp/index.js" }, { path: "src/main.rs" }];
  const result = evidence({
    entities: [{ files_to_read: files, omitted_files: 3 }],
    evidence: files.map(file => ({ ...file, kind: "context_file" })),
  });
  assert.deepEqual(Array.from(result.rows, row => row.path), files.map(file => file.path));
  assert.equal(result.omitted, 3);
  assert.equal(result.sharedPath, "");
});

test("symbol lists keep distinct definitions on a line and count the compact page accurately", () => {
  const path = "src/main.rs";
  const result = evidence({
    entities: [
      { kind: "symbols-in", resolved_file: { path } },
      { name: "one", path, line: 5 }, { name: "two", path, line: 5 },
    ],
    evidence: [{ kind: "artifact", path: "graph.nq" }, { kind: "graph_symbol", path, line: 5 }],
    meta: { truncated: true, total: 10, returned: 3 },
  });
  assert.equal(result.sharedPath, path);
  assert.equal(result.omitted, 7);
  assert.deepEqual(Array.from(result.rows, row => row.name), ["one", "two"]);
  assert.equal(evidence({ evidence: [{ path: "only.rs" }] }).rows.length, 1);
});

test("doctor warnings take priority while preserving the original response", () => {
  const entities = [{ doctor: "first", warning_count: 0 }, { doctor: "last", warning_count: 1 }];
  assert.equal(evidence({ entities }).rows[0].name, "last");
  assert.equal(entities[0].doctor, "first");
});

test("result search finds the last graph symbol and distinguishes repeated definitions by line", () => {
  const path = "src/index.js";
  const entries = Array.from({ length: 356 }, (_, i) => ({ path, line: i + 1, name: "item" + i }));
  entries[0].name = "prefix::finish";
  entries[100].name = entries[355].name = "finish";
  const graph = evidence({
    entities: [{ kind: "symbols-in", resolved_file: { path } }, ...entries],
    evidence: entries.map(({ path, line }) => ({ path, line, kind: "graph_symbol" })),
  });
  const search = resultIndex(graph.rows, graph.sharedPath);
  assert.deepEqual(Array.from(search(" FINISH ").hits, row => row.line), [101, 356, 1]);
  assert.deepEqual(Array.from(search("finish:356").hits, row => row.line), [356]);
  assert.equal(search("L356").hits[0].name, "finish");
  assert.equal(search("index.js").hits.length, 0);
  assert.equal(search("").hits.length, entries.length);
  assert.equal(search("").hits[0].line, 1);
});

test("file filters are literal, include nested symbols and preserve the original ranking", () => {
  const files = [
    { path: "src/alpha.rs", symbols: [{ name: "parse[a].*", line: 19 }] },
    { path: "src/beta.rs", symbols: [{ name: "parse[a]", line: 11 }] },
    { path: "src/other.rs", symbols: [{ name: "parseXYZ", line: 3 }] },
  ];
  const search = resultIndex(evidence({ entities: [{ files_to_read: files }] }).rows);
  assert.deepEqual(Array.from(search("parse[a]").hits, row => row.path), ["src/alpha.rs", "src/beta.rs"]);
  assert.equal(search("parse[a].*").hits.length, 1);
  assert.equal(search("parse[a]L11").hits.length, 0);
  assert.equal(search("[").hits.length, 2);
  assert.equal(search("  ").hits.length, 3);
});

test("result pages cover every rank exactly once, including partial final pages", () => {
  for (const total of [0, 1, 8, 10, 11, 19, 20, 21, 24, 100, 101, 356]) {
    const first = pageRange(total, 0, false);
    assert.equal(first.collapsible, total > 10 && total <= 20);
    assert.equal(first.end, total <= 10 ? total : 8);
    let cursor = 0;
    for (let i = 0; i < first.pages; i++) {
      const { start, end } = pageRange(total, i, true);
      assert.equal(start, cursor);
      assert.ok(end - start <= (first.pages === 1 ? 20 : 8));
      cursor = end;
    }
    assert.equal(cursor, total);
    assert.equal(pageRange(total, -1, true).start, 0);
    assert.equal(pageRange(total, 1000, true).end, total);
  }
});

test("clearing a filter restores the original page even after paging through matches or finding none", () => {
  const page = resultPager();
  const last = page(356, false, 44);
  assert.equal(last.start, 352);
  assert.equal(page(230, true).current, 0);
  assert.equal(page(230, true, 12).current, 12);
  assert.equal(page(25, true).current, 0);
  assert.equal(page(0, true).back, "Back to 353–356");
  assert.deepEqual(page(356, false), last);
  assert.equal(page(356, false, 0).current, 0);
  assert.equal(page(1, true).back, "");
});

test("filtering preserves Show more and keeps each response's position independent", () => {
  const page = resultPager();
  assert.equal(page(19, false).end, 8);
  assert.equal(page(12, true).end, 12);
  assert.equal(page(19, false).end, 8);
  const full = page(19, false, 0, true);
  assert.equal(full.end, 19);
  assert.equal(page(12, true, 0, false).back, "Back to all 19");
  assert.deepEqual(page(19, false), full);
  assert.equal(resultPager()(19, false).end, 8);
});

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { copyFileSync, existsSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { meta, rpc } from "./protocol-checks.mjs";

const subId = "io.modelcontextprotocol/subscriptionId";
const caps = "io.modelcontextprotocol/clientCapabilities";
const form = { ...meta, [caps]: { elicitation: { form: {} } } };
const context = "leio_code_context";
const timeout = 20000;
const note = (method, params) => ({ jsonrpc: "2.0", method, params });
const cancel = requestId => note("notifications/cancelled", { requestId });

function stdio(t, slow = false) {
  const root = mkdtempSync(join(tmpdir(), "leio-patterns-"));
  writeFileSync(join(root, "lib.rs"), "pub fn tally(x: u32) -> u32 { x + 1 }\n");
  const env = {
    ...process.env, LEIO_DISABLE_EVENTS: "1", LEIO_CONTEXT_CODEC: "off", LEIO_CODE_REPO_ROOT: root,
  };
  delete env.LEIO_INDEX_PATH;
  if (slow) {
    env.LEIO_CODE_BIN = join(root, "leio-code");
    writeFileSync(env.LEIO_CODE_BIN, `#!/usr/bin/env node
if (!process.argv.includes("index")) process.exit(1);
process.on("SIGTERM", () => {});
require("node:fs").writeFileSync(process.env.LEIO_CODE_REPO_ROOT + "/pid", String(process.pid));
setTimeout(() => {}, 12000);
`, { mode: 0o700 });
  }
  const [command, ...args] = process.env.LEIO_TEST_LAUNCHER === "desktop"
    ? ["bash", fileURLToPath(new URL("../scripts/launch-stdio-mcp.sh", import.meta.url))]
    : process.env.LEIO_TEST_LAUNCHER === "global" ? ["leio-mcp"]
      : [process.execPath, fileURLToPath(new URL("index.js", import.meta.url))];
  const child = spawn(command, args, { env });
  let stderr = "";
  child.stderr.on("data", data => { stderr += data; });
  t.after(() => {
    child.kill();
    rmSync(root, { recursive: true, force: true });
  });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const send = msg => child.stdin.write(JSON.stringify(msg) + "\n");
  async function next() {
    const line = await lines.next();
    assert.ok(!line.done, stderr);
    return JSON.parse(line.value);
  }
  async function call(msg) {
    send(msg);
    const reply = await next();
    assert.equal(reply.id, msg.id, reply.method);
    return reply;
  }
  return { root, child, call, send, next };
}

test("tool input can repair only the original query, and progress is opt-in", { timeout }, async t => {
  const { root, call, send, next } = stdio(t);
  const request = { name: context, arguments: { repo_root: root }, _meta: form };
  for (const client of [{}, { elicitation: { url: {} } }]) {
    const plain = await call(rpc("tools/call", { ...request, _meta: { ...meta, [caps]: client } }, 1));
    assert.ok(plain.result.isError);
  }
  const { result } = await call(rpc("tools/call", request, 2));
  assert.equal(result.resultType, "input_required");
  assert.deepEqual(Object.keys(result.inputRequests), ["task"]);
  assert.ok(result.requestState && !result.requestState.includes(root));
  assert.ok(!("ttlMs" in result) && !("cacheScope" in result));
  const retry = {
    ...request, requestState: result.requestState,
    inputResponses: { task: { action: "accept", content: { task: "tally" } } },
  };
  for (const changed of [
    { arguments: { repo_root: root + "-other" } }, { name: "leio_code_index" },
    { inputResponses: { task: { action: "accept", content: { task: "  " } } } },
    { requestState: result.requestState + "x" }, { _meta: meta },
  ]) {
    assert.equal((await call(rpc("tools/call", { ...retry, ...changed }, 3))).error?.code, -32602);
  }
  for (const action of ["cancel", "decline"]) {
    const declined = await call(rpc("tools/call", { ...retry, inputResponses: { task: { action } } }, 4));
    assert.ok(declined.result?.isError, JSON.stringify(declined));
  }
  assert.ok(!existsSync(join(root, ".leio-code/index.json")));
  send(rpc("tools/call", { ...retry, _meta: { ...form, progressToken: 0 } }, "resume"));
  for (const stage of [1, 2, 3]) {
    const event = await next();
    assert.equal(event.method, "notifications/progress");
    assert.equal(event.params.progressToken, 0);
    assert.equal(event.params.progress, stage);
    assert.equal(event.params.total, 3);
    assert.ok(!event.params.message.includes(root));
  }
  const complete = await next();
  assert.equal(complete.id, "resume");
  assert.ok(complete.result.structuredContent.ok, complete.result.content[0].text.slice(0, 280));
  assert.equal(complete.result.resultType, "complete");
  const lookup = { name: "leio_code_find", arguments: { repo_root: root, kind: "symbol" }, _meta: form };
  const pending = await call(rpc("tools/call", lookup, 5));
  assert.ok(pending.result.inputRequests.needle);
  const hit = await call(rpc("tools/call", {
    ...lookup, requestState: pending.result.requestState,
    inputResponses: { needle: { action: "accept", content: { needle: "tally" } } },
  }, 6));
  assert.ok(hit.result.structuredContent.ok);
  assert.match(JSON.stringify(hit.result), /tally/);
});

test("index updates are scoped, cancellable, and gracefully terminated", { timeout }, async t => {
  const { root, call, send, next, child } = stdio(t);
  const discover = await call(rpc("server/discover", {}, "d"));
  assert.equal(discover.result.capabilities.resources.subscribe, true);
  const ctx = await call(rpc("tools/call", { name: context, arguments: { task: "tally", repo_root: root } }, 2));
  const uri = ctx.result.content.find(part => part.type === "resource_link")?.uri;
  assert.match(uri ?? "", /^leio:\/\/index\/[a-f0-9-]+$/);
  const file = ctx.result.structuredContent.orientation.index.path;
  const read = await call(rpc("resources/read", { uri }, 3));
  assert.equal(read.result.cacheScope, "private");
  assert.equal(read.result.ttlMs, 0);
  assert.equal(JSON.parse(read.result.contents[0].text).state, "available");
  assert.ok(!JSON.stringify(read.result).includes(root));
  assert.equal((await call(rpc("resources/read", { uri: uri + "b" }, 4))).error?.code, -32602);
  const listen = async id => {
    send(rpc("subscriptions/listen", { notifications: { resourceSubscriptions: [uri, uri, "leio://index/unknown"], toolsListChanged: true } }, id));
    const ack = await next();
    assert.equal(ack.method, "notifications/subscriptions/acknowledged", JSON.stringify(ack.error));
    assert.equal(ack.params._meta[subId], id);
    assert.deepEqual(ack.params.notifications, { resourceSubscriptions: [uri] });
  };
  const replace = () => {
    copyFileSync(file, file + ".new");
    renameSync(file + ".new", file);
  };
  const updated = async () => {
    const event = await next();
    assert.equal(event.method, "notifications/resources/updated");
    assert.equal(event.params.uri, uri);
    return event.params._meta[subId];
  };
  await listen(0);
  await listen("other");
  replace();
  assert.deepEqual(new Set([await updated(), await updated()]), new Set([0, "other"]));
  send(cancel(0));
  await call(rpc("server/discover", {}, 5));
  replace();
  assert.equal(await updated(), "other");
  send(cancel("other"));
  replace();
  await delay(350);
  await call(rpc("server/discover", {}, 6));
  await listen("shutdown");
  child.kill("SIGTERM");
  const end = await next();
  assert.equal(end.method, "notifications/cancelled");
  assert.equal(end.params.requestId, "shutdown");
  assert.equal(end.params._meta[subId], "shutdown");
  const last = await next();
  assert.equal(last.id, "shutdown");
  assert.equal(last.result.resultType, "complete");
  assert.equal(last.result._meta[subId], "shutdown");
});

for (const protocolVersion of ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]) {
  test("Desktop-style initialize ID zero, single round queries on " + protocolVersion, { timeout }, async t => {
    const { root, send, call } = stdio(t);
    const init = await call({ jsonrpc: "2.0", id: 0, method: "initialize", params: {
      protocolVersion, capabilities: {}, clientInfo: { name: "claude-ai", version: "19.56994.1" },
    } });
    assert.equal(init.result.protocolVersion, protocolVersion);
    assert.ok(!init.result.capabilities.resources.subscribe);
    send(note("notifications/initialized", {}));
    const list = await call({ jsonrpc: "2.0", id: 1, method: "tools/list" });
    assert.equal(list.result.tools.length, 19);
    assert.ok(list.result.tools.every(t => !t._meta?.ui));
    const query = (id, args) => call({
      jsonrpc: "2.0", id, method: "tools/call", params: { name: context, arguments: { repo_root: root, ...args } },
    });
    assert.ok((await query(2, {})).result.isError);
    const { result } = await query(3, { task: "tally" });
    assert.ok(result.structuredContent.ok);
    assert.ok(result.content.every(part => part.type === "text"));
    assert.equal(result._meta["io.leio/mcpProtocolVersion"], protocolVersion);
    assert.ok(!result.inputRequests && !result.requestState);
  });
}

test("cancelling a real stdio request kills a stubborn CLI and suppresses late output", { timeout }, async t => {
  const { root, call, send, next } = stdio(t, true);
  send(rpc("tools/call", {
    name: "leio_code_index", arguments: { repo_root: root }, _meta: { ...meta, progressToken: "work" },
  }, 0));
  for (const progress of [1, 2]) {
    const event = await next();
    assert.equal(event.params?.progressToken, "work", JSON.stringify(event.error));
    assert.equal(event.params.progress, progress);
  }
  const file = join(root, "pid");
  for (let i = 0; i < 100 && !existsSync(file); i++) await delay(25);
  const pid = Number(readFileSync(file, "utf8"));
  assert.ok(pid > 1);
  send(cancel("unknown"));
  send(note("notifications/cancelled", { requestId: 0, reason: 42 }));
  await call(rpc("server/discover", {}, "sibling"));
  process.kill(pid, 0);
  send(cancel(0));
  let stopped = false;
  for (let i = 0; i < 100 && !stopped; i++) {
    await delay(25);
    try { process.kill(pid, 0); } catch (err) {
      assert.equal(err.code, "ESRCH");
      stopped = true;
    }
  }
  assert.ok(stopped, "CLI still running");
  send(cancel(0));
  await call(rpc("server/discover", {}, "after"));
});

test("a discovery probe can fall back to initialize with the Apps extension", { timeout }, async t => {
  const { call, send } = stdio(t);
  await call(rpc("server/discover", {}, "probe"));
  const init = await call({ jsonrpc: "2.0", id: 0, method: "initialize", params: {
    protocolVersion: "2025-11-25",
    capabilities: { extensions: { "io.modelcontextprotocol/ui": { mimeTypes: ["text/html;profile=mcp-app"] } } },
    clientInfo: { name: "claude-desktop", version: "1.0" },
  } });
  assert.equal(init.result?.protocolVersion, "2025-11-25", JSON.stringify(init.error));
  send(note("notifications/initialized", {}));
  const { result } = await call({ jsonrpc: "2.0", method: "tools/list", id: 1 });
  assert.equal(result.tools.find(tool => tool.name === context)._meta.ui?.resourceUri, "ui://leio-code/evidence.html");
});

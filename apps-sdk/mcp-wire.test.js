import { randomBytes } from "node:crypto";
import { test } from "node:test";
import { once } from "node:events";
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import assert from "node:assert/strict";
import { Client, StreamableHTTPClientTransport } from "@modelcontextprotocol/client";
import { checkProtocol, meta, rpc, version } from "../mcp/protocol-checks.mjs";

async function start(t, settings = {}, entry = fileURLToPath(new URL("server.js", import.meta.url)), onStart) {
  const probe = createServer().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const { port } = probe.address();
  const url = new URL("http://127.0.0.1:" + port + "/mcp");
  await new Promise(resolve => probe.close(resolve));
  const child = spawn(process.execPath, [entry], {
    stdio: ["ignore", "ignore", "pipe"],
    env: {
      PATH: process.env.PATH, HOME: process.env.HOME, LEIO_CODE_BIN: process.env.LEIO_CODE_BIN,
      LEIO_APPS_SDK_PUBLIC_URL: url.origin, LEIO_APPS_SDK_HOST: "127.0.0.1",
      LEIO_APPS_SDK_PORT: String(port), LEIO_APPS_SDK_AUTH_MODE: "none", ...settings,
    },
  });
  t.after(() => child.kill());
  onStart?.(child);
  for (let i = 0; i < 200; i++) {
    if (child.exitCode !== null) break;
    if ((await fetch(new URL("/health", url)).catch(() => null))?.ok) return url;
    await delay(50);
  }
  assert.fail("Hosted MCP failed to start");
}

function post(url, message, patch = {}, signal) {
  const { method, params } = message;
  const headers = {
    accept: "application/json, text/event-stream",
    "content-type": "application/json",
    "mcp-method": method,
    "mcp-protocol-version": params?._meta?.["io.modelcontextprotocol/protocolVersion"] ?? version,
    ...(["tools/call", "prompts/get"].includes(method) && { "mcp-name": params.name }),
    ...(method === "resources/read" && { "mcp-name": params.uri }),
    ...patch,
  };
  for (const [k, v] of Object.entries(headers)) if (v === undefined) delete headers[k];
  return fetch(url, { headers, signal, method: "POST", body: JSON.stringify(message) });
}

test("2026 HTTP implements all declared operations without session state", { timeout: 30000 }, async t => {
  const url = await start(t);
  await checkProtocol(async message => {
    const response = await post(url, message, { "mcp-session-id": "ignored", "last-event-id": "stale" });
    assert.ok(!response.headers.has("mcp-session-id"));
    assert.match(response.headers.get("content-type") ?? "", /application\/json/, message.method);
    const data = await response.json();
    if (data.error?.code === -32601) assert.equal(response.status, 404);
    if (data.error?.code === -32022 || data.error?.code === -32020 ||
        !message.params?._meta?.["io.modelcontextprotocol/clientCapabilities"]) assert.equal(response.status, 400);
    if (!data.error) assert.equal(response.status, 200);
    return data;
  }, true);
  const request = rpc("resources/read", { uri: "leio://review/rust" });
  for (const invalid of [
    { "mcp-name": "leio://review/python" }, { "mcp-name": "=?base64?%?=" },
    { "mcp-method": undefined }, { "mcp-name": undefined }, { "mcp-protocol-version": undefined },
    { "mcp-method": "Resources/read" }, { "mcp-protocol-version": "2025-11-25" },
  ]) {
    const reply = await post(url, request, invalid);
    assert.equal(reply.status, 400);
    assert.equal((await reply.json()).error.code, -32020);
  }
  const encoded = "=?base64?" + Buffer.from(request.params.uri).toString("base64") + "?=";
  assert.equal((await post(url, request, { "mcp-name": encoded })).status, 200);
  assert.equal((await post(url, [request])).status, 400);
  assert.equal((await post(url, { ...request, id: null })).status, 400);
  const note = await post(url, { jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: "gone" } });
  assert.equal(note.status, 202);
  assert.equal(await note.text(), "");
  const rejectedNote = await post(url, {
    jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: 9 },
  }, { accept: "application/json" });
  assert.equal(rejectedNote.status, 406);
  assert.equal(await rejectedNote.text(), "");
  const wrongPort = Number(url.port) === 3333 ? 4444 : 3333;
  assert.equal((await post(url, request, { origin: "http://127.0.0.1:" + wrongPort })).status, 403);
  for (const method of ["tasks/get", "tasks/cancel", "tasks/update"]) {
    const task = rpc(method, { taskId: "abc" });
    const mismatch = await post(url, task, { "mcp-name": "def" });
    assert.equal((await mismatch.json()).error.code, -32020);
    const unsupported = await post(url, task, { "mcp-name": "abc" });
    assert.equal((await unsupported.json()).error.code, -32601);
  }
  for (const method of ["GET", "DELETE", "OPTIONS", "POST"]) {
    const denied = await fetch(url, { method, headers: { origin: "https://invalid.example" } });
    assert.equal(denied.status, 403);
    if (["GET", "DELETE"].includes(method)) assert.equal((await fetch(url, { method })).status, 405);
  }
  const mixed = await Promise.all(["python", "rust"].map(async lang => {
    const r = await post(url, rpc("resources/read", { uri: "leio://review/" + lang }, 7));
    return (await r.json()).result.contents[0].uri;
  }));
  assert.deepEqual(mixed, ["leio://review/python", "leio://review/rust"]);
});

test("SDK v2 reuses a fresh list and refetches immediately stale private reads", { timeout: 30000 }, async t => {
  const url = await start(t, {
    LEIO_APPS_SDK_AUTH_MODE: "static-bearer", LEIO_APPS_SDK_REQUIRE_AUTH_ON_CONNECT: "true",
    LEIO_APPS_SDK_STATIC_BEARER_TOKENS: "first-token,second-token",
  });
  const missing = await post(url, rpc("tools/list"));
  assert.equal(missing.status, 401);
  assert.match(missing.headers.get("www-authenticate"), /^Bearer /);
  const review = {
    name: "code_review", arguments: {},
    _meta: { ...meta, "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {} } } },
  };
  const first = await post(url, rpc("prompts/get", review, "ask"), { authorization: "Bearer first-token" });
  const { requestState } = (await first.json()).result;
  assert.ok(requestState && !requestState.includes("first-token"));
  const retry = {
    ...review, requestState, inputResponses: { language: { action: "accept", content: { language: "rust" } } },
  };
  const denied = await post(url, rpc("prompts/get", retry, 61), { authorization: "Bearer second-token" });
  assert.equal((await denied.json()).error.code, -32602);
  const approved = await post(url, rpc("prompts/get", retry, 62), { authorization: "Bearer first-token" });
  assert.match((await approved.json()).result.messages[0].content.text, /ownership/);
  const seen = [];
  for (const token of ["first-token", "second-token"]) {
    const transport = new StreamableHTTPClientTransport(url, {
      requestInit: { headers: { authorization: "Bearer " + token } },
    });
    const send = transport.send.bind(transport);
    const calls = [];
    transport.send = (message, options) => {
      calls.push(message.method);
      return send(message, options);
    };
    const client = new Client({ name: "leio-test", version: "1" }, {
      versionNegotiation: { mode: { pin: version } },
    });
    try {
      await client.connect(transport);
      const read = () => client.readResource({ uri: "leio://review/python" });
      const list = await client.listTools();
      assert.deepEqual(await client.listTools(), list);
      assert.equal(calls.filter(x => x === "tools/list").length, 1);
      await client.listTools({}, { cacheMode: "refresh" });
      assert.equal(calls.filter(x => x === "tools/list").length, 2);
      await read();
      await read();
      assert.equal(calls.filter(x => x === "resources/read").length, 2);
      assert.ok(!JSON.stringify(list).includes(token));
      seen.push(list);
    } finally {
      await client.close();
    }
  }
  assert.deepEqual(seen[0], seen[1]);
});

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), "leio-sse-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(join(root, "lib.rs"), "pub fn tally(x: u32) -> u32 { x + 1 }\n");
  return root;
}

async function* events(response) {
  assert.match(response.headers.get("content-type"), /text\/event-stream/);
  let buffer = "";
  for await (const chunk of response.body.pipeThrough(new TextDecoderStream())) {
    buffer += chunk;
    const lines = buffer.split(/\r?\n/);
    buffer = lines.pop();
    for (const line of lines) if (line.startsWith("data:")) yield JSON.parse(line.slice(5));
  }
}

test("HTTP tool continuation preserves credentials and streams only requested progress", { timeout: 15000 }, async t => {
  const root = fixture(t);
  const url = await start(t, {
    LEIO_APPS_SDK_AUTH_MODE: "static-bearer", LEIO_APPS_SDK_REQUIRE_AUTH_ON_CONNECT: "true",
    LEIO_APPS_SDK_STATIC_BEARER_TOKENS: "first-token,second-token",
    LEIO_APPS_SDK_TENANT_HMAC_SECRET: randomBytes(32).toString("hex"),
  });
  const auth = { authorization: "Bearer first-token" };
  const request = {
    name: "prepare_repository_context", arguments: { repo_root: root },
    _meta: { ...meta, "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {} } } },
  };
  const first = await post(url, rpc("tools/call", request, 1), auth);
  const { result } = await first.json();
  assert.equal(result?.resultType, "input_required");
  const retry = { ...request, requestState: result.requestState,
    inputResponses: { task: { action: "accept", content: { task: "tally" } } } };
  const denied = await post(url, rpc("tools/call", retry, 2), { authorization: "Bearer second-token" });
  assert.equal((await denied.json()).error.code, -32602);
  assert.ok(!existsSync(join(root, ".leio-code/index.json")));
  const stream = await post(url, rpc("tools/call", {
    ...retry, _meta: { ...request._meta, progressToken: "query" },
  }, 3), auth);
  const messages = [];
  for await (const event of events(stream)) messages.push(event);
  const last = messages.pop();
  assert.equal(last.id, 3);
  assert.ok(last.result.structuredContent.ok, last.result.content[0].text.slice(0, 250));
  assert.deepEqual(messages.map(m => [m.method, m.params.progressToken, m.params.progress]),
    [1, 2, 3].map(step => ["notifications/progress", "query", step]));
});

test("HTTP resource subscription only broadcasts changes to the public widget", { timeout: 15000 }, async t => {
  // Start a copy so exercising the watcher cannot touch a developer's files.
  const root = fixture(t);
  const dir = join(root, "apps-sdk");
  const source = fileURLToPath(new URL(".", import.meta.url));
  mkdirSync(join(dir, "public"), { recursive: true });
  for (const name of readdirSync(source).filter(n => /\.(m?js|json)$/.test(n))) {
    copyFileSync(join(source, name), join(dir, name));
  }
  symlinkSync(join(source, "node_modules"), join(dir, "node_modules"), "dir");
  symlinkSync(join(source, "../mcp"), join(root, "mcp"), "dir");
  const widget = join(dir, "public/leio-code.html");
  copyFileSync(join(source, "public/leio-code.html"), widget);
  let child;
  const url = await start(t, {}, join(dir, "server.js"), process => { child = process; });
  const aborter = new AbortController();
  t.after(() => aborter.abort());
  const uri = "ui://widget/leio-code.html";
  const stream = events(await post(url, rpc("subscriptions/listen", {
    notifications: { toolsListChanged: true, resourceSubscriptions: ["leio://index/private", uri] },
  }, 0), {}, aborter.signal));
  const ack = (await stream.next()).value;
  const subId = "io.modelcontextprotocol/subscriptionId";
  assert.equal(ack.method, "notifications/subscriptions/acknowledged");
  assert.equal(ack.params._meta[subId], 0);
  assert.deepEqual(ack.params.notifications, { resourceSubscriptions: [uri] });
  writeFileSync(widget, "<!doctype html><title>updated</title>");
  const change = (await stream.next()).value;
  assert.equal(change.method, "notifications/resources/updated");
  assert.equal(change.params.uri, uri);
  assert.equal(change.params._meta[subId], 0);
  aborter.abort();
  await stream.return().catch(err => assert.equal(err.name, "AbortError"));
  const check = await post(url, rpc("resources/read", { uri }, 1));
  assert.match((await check.json()).result.contents[0].text, /updated/);
  const open = events(await post(url, rpc("subscriptions/listen", {
    notifications: { resourceSubscriptions: [uri] },
  }, "stop")));
  assert.equal((await open.next()).value.method, "notifications/subscriptions/acknowledged");
  child.kill("SIGTERM");
  const end = (await open.next()).value;
  assert.equal(end.method, "notifications/cancelled");
  assert.equal(end.params.requestId, "stop");
  assert.equal(end.params._meta[subId], "stop");
  const last = (await open.next()).value;
  assert.equal(last.id, "stop");
  assert.equal(last.result.resultType, "complete");
  assert.ok((await open.next()).done);
});

test("closing the HTTP stream stops the underlying index process", { timeout: 15000 }, async t => {
  const root = fixture(t);
  const stub = join(root, "leio-code");
  const pidFile = join(root, "pid");
  writeFileSync(stub, `#!/usr/bin/env node
if (process.argv.includes("capabilities")) {
  console.log(JSON.stringify({ entities: [{ find_kinds: ["symbol"], graph_kinds: ["definition"],
    explain_kinds: ["symbol"], doctor_kinds: ["all"] }] }));
} else if (process.argv.includes("index")) {
  require("node:fs").writeFileSync(__dirname + "/pid", String(process.pid));
  setTimeout(() => {}, 10000);
} else process.exit(1);
`, { mode: 0o700 });
  const url = await start(t, { LEIO_CODE_BIN: stub });
  const controller = new AbortController();
  t.after(() => controller.abort());
  const stream = events(await post(url, rpc("tools/call", {
    name: "prepare_repository_context", arguments: { repo_root: root, task: "tally" },
    _meta: { ...meta, progressToken: 0 },
  }, 0), {}, controller.signal));
  const step = (await stream.next()).value;
  assert.equal(step.params?.progressToken, 0);
  for (let i = 0; i < 120 && !existsSync(pidFile); i++) await delay(25);
  const pid = Number(readFileSync(pidFile, "utf8"));
  assert.ok(pid > 1);
  process.kill(pid, 0);
  controller.abort();
  await stream.return().catch(err => assert.equal(err.name, "AbortError"));
  for (let i = 0; i < 120; i++) {
    try { process.kill(pid, 0); } catch (err) {
      assert.equal(err.code, "ESRCH");
      assert.equal((await post(url, rpc("server/discover", {}, 2))).status, 200);
      return;
    }
    await delay(25);
  }
  assert.fail("index process remained after disconnect");
});

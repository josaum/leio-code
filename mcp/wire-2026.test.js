import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { checkProtocol, rpc } from "./protocol-checks.mjs";
import { invocationLimit } from "./mcp-spec-2025-11-25.js";
import { activeSignal, runProcess, shareWork, withRequestSignal } from "./cli-process.js";

test("2026 stdio implements every advertised operation and preserves framing", { timeout: 30000 }, async t => {
  const child = spawn(process.execPath, [fileURLToPath(new URL("index.js", import.meta.url))], {
    stdio: ["pipe", "pipe", "pipe"],
    env: { ...process.env, LEIO_DISABLE_EVENTS: "1" },
  });
  t.after(() => child.kill());
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  const send = async message => {
    child.stdin.write((typeof message === "string" ? message : JSON.stringify(message)) + "\n");
    const line = await lines.next();
    assert.ok(!line.done);
    return JSON.parse(line.value);
  };
  assert.equal((await send("{")).error.code, -32700);
  assert.equal((await send({ jsonrpc: "2.0", method: "tools/list", id: 0 })).error.code, -32602);
  await checkProtocol(send, false);
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/cancelled", params: [] }) + "\n");
  child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: 0 } }) + "\n");
  const reply = await send(rpc("server/discover", {}, "after-invalid-cancel"));
  assert.equal(reply.id, "after-invalid-cancel");
  child.stdin.end();
});

test("rate limit replenishes on demand and isolates completion from tools", () => {
  let now = 0;
  const limit = invocationLimit(2, 10, () => now);
  assert.ok(limit() && limit() && !limit());
  now = 99;
  assert.ok(!limit());
  now = 100;
  assert.ok(limit() && !limit());
});

test("tool cancellation reaches nested CLI processes", async () => {
  const controller = new AbortController();
  const result = withRequestSignal(controller.signal, () =>
    runProcess(process.execPath, ["-e", "setTimeout(() => {}, 5000)"], process.cwd(), 6000));
  controller.abort();
  await assert.rejects(result, { name: "AbortError" });
});

test("the last waiter owns cancellation of a shared checkout or index", async () => {
  for (const cancelBoth of [false, true]) {
    const jobs = new Map();
    const work = Promise.withResolvers();
    const started = Promise.withResolvers();
    let runs = 0;
    const run = () => {
      runs++;
      const signal = activeSignal();
      signal.addEventListener("abort", () => work.reject(signal.reason), { once: true });
      started.resolve(signal);
      return work.promise;
    };
    const first = new AbortController();
    const second = new AbortController();
    const attach = controller => withRequestSignal(controller.signal, () => shareWork(jobs, "repo", run));
    const a = attach(first);
    const b = attach(second);
    const signal = await started.promise;
    first.abort();
    await assert.rejects(a, { name: "AbortError" });
    assert.ok(!signal.aborted);
    if (cancelBoth) {
      second.abort();
      await assert.rejects(b, { name: "AbortError" });
      assert.ok(signal.aborted);
    } else {
      work.resolve("indexed");
      assert.equal(await b, "indexed");
    }
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(runs, 1);
    assert.equal(jobs.size, 0);
  }
});

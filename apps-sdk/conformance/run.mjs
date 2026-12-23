// Start a disposable copy of the Apps SDK. Never accept a remote URL, reuse a
// pre-existing listener, forward host credentials or apply an expected-failure list.
import { fork, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { strict as assert } from "node:assert";

const revision = "2026-07-28";
const cli = fileURLToPath(new URL("../node_modules/@modelcontextprotocol/conformance/dist/index.js", import.meta.url));
const home = await mkdtemp(join(tmpdir(), "leio-mcp-"));
const output = join(home, "results");
const env = { HOME: home, PATH: process.env.PATH, LEIO_DISABLE_EVENTS: "1" };
const app = fork(new URL("./server.mjs", import.meta.url), [], {
  env: {
    ...env, LEIO_APPS_SDK_HOST: "127.0.0.1", LEIO_APPS_SDK_PORT: "0",
    LEIO_APPS_SDK_AUTH_MODE: "none", LEIO_CODE_CHECKOUTS_ROOT: home, LEIO_CODE_REPO_ROOT: home,
    LEIO_CODE_BIN: process.env.LEIO_CODE_BIN,
  },
});
try {
  const ready = Promise.race([
    once(app, "message", { signal: AbortSignal.timeout(15000) }),
    once(app, "exit").then(([code]) => { throw new Error("Server exited during startup with " + code); }),
  ]);
  const [{ port }] = await ready;
  assert.ok(Number.isInteger(port) && port > 0);
  const url = "http://127.0.0.1:" + port + "/mcp";
  const suite = spawn(process.execPath, [
    cli, "server", "--url", url, "--requirements", revision, "--output-dir", output,
  ], { env, cwd: home, stdio: "inherit", timeout: 180000 });
  const [exitCode] = await once(suite, "exit");
  const scenarios = [];
  for (const dir of (await readdir(output)).sort()) {
    const rows = JSON.parse(await readFile(join(output, dir, "checks.json"), "utf8"));
    const name = dir.replace(/^server-/, "").replace(/-\d{4}-\d\d-\d\dT.*$/, "");
    const checks = rows.map(({ id, status, errorMessage }) => ({ id, status, errorMessage }));
    scenarios.push({ name, checks });
  }
  const checks = scenarios.flatMap(item => item.checks);
  const counts = {};
  for (const { status } of checks) counts[status] = (counts[status] ?? 0) + 1;
  console.log("Loopback Apps SDK with reference fixtures", scenarios.length, "scenarios", counts);
  for (const row of checks.filter(row => ["FAILURE", "SKIPPED", "WARNING"].includes(row.status))) {
    console.log(row.status, row.id, row.errorMessage ?? "");
  }
  if (process.env.LEIO_CONFORMANCE_REPORT) {
    await writeFile(process.env.LEIO_CONFORMANCE_REPORT, JSON.stringify({
      revision, catalog: "LEIO with conformance fixtures", exitCode, counts, scenarios,
    }, null, 2) + "\n", { flag: "wx" });
  }
  // The locked referee runs optional checks too, and may exit zero if one
  // fails. Require the full inventory and fail on any individual failure.
  assert.equal(exitCode, 0);
  assert.equal(new Set(scenarios.map(item => item.name)).size, 50);
  assert.ok(scenarios.every(item => item.checks.length > 0));
  assert.equal(counts.FAILURE ?? 0, 0);
  assert.equal(counts.WARNING ?? 0, 0);
} finally {
  if (app.exitCode === null && app.signalCode === null) {
    const stopped = once(app, "exit");
    app.kill();
    await stopped;
  }
  await rm(home, { recursive: true, force: true });
}

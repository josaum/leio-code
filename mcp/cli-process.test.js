import test from "node:test";
import assert from "node:assert/strict";
import { extractTrailingJson, runProcess } from "./cli-process.js";

test("CLI output preserves UTF-8 across pipe chunks on both streams", async () => {
  const script = `
    process.stdout.write('indexing…\\n{"path":"caf');
    for (const stream of [process.stdout, process.stderr]) stream.write(Buffer.from([0xc3]));
    setTimeout(() => {
      process.stderr.write(Buffer.from([0xa9]));
      process.stdout.write(Buffer.from([0xa9]));
      process.stdout.end('.py"}');
    }, 30);
  `;
  const result = await runProcess(process.execPath, ["-e", script], process.cwd(), 10000);
  assert.equal(result.code, 0);
  assert.equal(result.stderr, "é");
  assert.deepEqual(extractTrailingJson(result.stdout), {path: "café.py"});
});

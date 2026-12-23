#!/usr/bin/env node
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "..");

function firstExisting(candidates) {
  return candidates.find((candidate) => existsSync(candidate));
}

const server = firstExisting([
  path.join(root, "server", "index.js"),
  path.join(root, "mcp", "index.js"),
  path.join(here, "index.js"),
]);
const ext = process.platform === "win32" ? ".exe" : "";
const codeBin = firstExisting([
  process.env.LEIO_CODE_BIN,
  path.join(root, "vendor", `leio-code${ext}`),
  path.join(root, "vendor", "leio-code"),
  path.join(root, "bin", `leio-code${ext}`),
  path.join(root, "bin", "leio-code"),
].filter(Boolean));
const harnessBin = firstExisting([
  process.env.LEIO_HARNESS_BIN,
  path.join(root, "vendor", `leio-harness${ext}`),
  path.join(root, "vendor", "leio-harness"),
  path.join(root, "bin", `leio-harness${ext}`),
  path.join(root, "bin", "leio-harness"),
].filter(Boolean));

if (!server || !codeBin) {
  console.error("leio-mcp is missing the server or the leio-code binary");
  process.exit(1);
}

// The MCP host signals its direct child. Own stdio in that same process
// so graceful subscription shutdown also works through npm and the wheel.
process.env.LEIO_CODE_BIN = codeBin;
process.env.LEIO_HARNESS_BIN = harnessBin || "";
await import(pathToFileURL(server).href);

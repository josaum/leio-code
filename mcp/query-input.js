import { z } from "zod";

const outputFormat = z.enum(["json", "jsonld"])
  .describe("Output format: json (default envelope) or jsonld (@context/@id/@type for filtering and SPARQL ingest).")
  .optional();
const where = z.string().min(1)
  .describe("Optional jq-subset filter applied to JSON-LD output (implies format=jsonld unless format is set explicitly).")
  .optional();
export const fullDiagnostics = z.boolean().optional()
  .describe("Return complete diagnostics; default is a compact editing packet.");

// The transports supply their own repository scope and live kind schemas.
export const queryFields = {
  context: {
    task: z.string().min(1)
      .describe("Natural-language task, symbol, path, env var, Redis key, or feature area to prepare an agent-ready context bundle with zones, instructions, anchors, tests, and doctors. Optional when diff=true.")
      .optional(),
    diff: z.boolean()
      .describe("Seed context from uncommitted/staged git changes (--diff), boosting modified files, 1-hop importers, and missing co-edit partners.")
      .optional(),
    full: fullDiagnostics,
    limit: z.number().int().min(1).max(40)
      .describe("Maximum number of ranked files/entities to include.").optional(),
    read_budget: z.number().int().min(1).max(131072).optional()
      .describe("Return a read_plan of whole-line ranges fitting this many source bytes. No source text is included."),
    test_slots: z.number().int().min(0).max(4).optional()
      .describe("Test file target within read_budget. Use 0 to keep the ranked list. Requires read_budget."),
  },
  find: {
    needle: z.string().min(1)
      .describe("Search needle. Required for all find kinds except binary and route (where omitting needle returns the full registry).")
      .optional(),
    method: z.string().min(1).describe("Optional HTTP method filter (e.g. POST) when kind=route.").optional(),
    format: outputFormat,
    where,
  },
  explain: {
    needle: z.string().describe("Target to explain.").optional(),
    format: outputFormat,
    where,
  },
  graph: {
    needle: z.string().min(1)
      .describe("Search needle. Required for every graph kind except `dead-code`, which scans the whole index.")
      .optional(),
  },
  doctor: {
    format: z.enum(["json", "sarif"])
      .describe("Diagnostic output format: json (default QueryEnvelope) or sarif (SARIF 2.1.0 machine report).")
      .optional(),
  },
  audit: {
    strict: z.boolean().default(false)
      .describe("When true, fail if any doctor reports a warning (CLI --strict)."),
    format: z.enum(["markdown", "json"]).default("markdown").describe("Report format."),
  },
};

// Preserve ordinary CLI invocations and protect an option-shaped positional
// after every real option has been emitted.
function positional(command, value, options = []) {
  if (!value) return [...command, ...options];
  return value.startsWith("-")
    ? [...command, ...options, "--", value]
    : [...command, value, ...options];
}

export function contextArguments({ task, diff, limit, full, read_budget, test_slots }) {
  if (!task && !diff) throw new Error("context requires a task or diff=true");
  if (test_slots !== undefined && read_budget === undefined) throw new Error("test_slots requires read_budget");
  const options = [];
  if (diff) options.push("--diff");
  if (full) options.push("--full");
  if (limit !== undefined) options.push("--limit", String(limit));
  if (read_budget !== undefined) options.push("--read-budget", String(read_budget));
  if (test_slots !== undefined) options.push("--test-slots", String(test_slots));
  return positional(["context"], task, options);
}

export function lookupArguments(command, { kind, needle, method, format, where }) {
  const needleOptional = command === "find" && (kind === "binary" || kind === "route");
  if (!needle && !needleOptional) throw new Error(`needle is required for ${command} kind "${kind}"`);
  const options = [];
  if (method) options.push("--method", method);
  if (format) options.push("--format", format);
  if (where) options.push("--where", where);
  return positional([command, kind], needle, options);
}

export function graphArguments({ kind, needle }) {
  if (kind !== "dead-code" && !needle) throw new Error(`graph kind ${kind} requires needle`);
  return positional(["graph", kind], needle);
}

export function doctorArguments({ kind, format }) {
  return format === "sarif" ? ["doctor", kind, "--format", "sarif"] : ["doctor", kind];
}

export function auditArguments({ format, strict }) {
  const args = ["audit", "--format", format ?? "markdown"];
  if (strict) args.push("--strict");
  return args;
}

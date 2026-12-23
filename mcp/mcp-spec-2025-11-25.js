/**
 * Dual-era MCP contract for LEIO Code surfaces.
 *
 * Latest: 2026-07-28 (stateless core, server/discover, resultType).
 * Legacy: 2025-11-25 (initialize handshake) — still served so current
 * hosts using the 2025 handshake keep working.
 *
 * Authoritative schema:
 *   schema/2026-07-28/schema.ts in the MCP spec tree
 * Human spec:
 *   https://modelcontextprotocol.io/specification/2026-07-28
 */

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import { ProtocolError, ProtocolErrorCode, createRequestStateCodec } from "@modelcontextprotocol/server";
import { registerReview, REVIEW_PROMPT } from "./review-completion.js";

import { withRequestSignal } from "./cli-process.js";
import { toolInput, toolProgress } from "./tool-interaction.js";
import {
  LEGACY_PROTOCOL_VERSION, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_VERSIONS, STDIO_FALLBACK_VERSIONS,
} from "./wire-2026.js";
export * from "./wire-2026.js";

const here = dirname(fileURLToPath(import.meta.url));
const pkg = JSON.parse(readFileSync(join(here, "package.json"), "utf8"));

export const SPEC_URL =
  "https://modelcontextprotocol.io/specification/2026-07-28";

export const SPEC_TOOLS_URL =
  "https://modelcontextprotocol.io/specification/2026-07-28/server/tools";

export const SPEC_LIFECYCLE_URL =
  "https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning";

export const SPEC_DISCOVER_URL =
  "https://modelcontextprotocol.io/specification/2026-07-28/server/discover";

export const SCHEMA_TS_URL =
  "https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.ts";

export const TOOLS_LIST_TTL_MS = 300_000;

export const PACKAGE_VERSION = String(pkg.version);

export const WEBSITE_URL = "https://github.com/josaum/leio-code";

/** schema.ts `Icon` — clients that render icons MUST support PNG. */
export const IMPLEMENTATION_ICONS = [
  {
    src: "https://raw.githubusercontent.com/josaum/leio-code/main/assets/icon.png",
    mimeType: "image/png",
    sizes: ["any"],
  },
];

/**
 * schema.ts `Implementation` for the stdio server (`initialize.serverInfo`).
 * `name` is the programmatic id; `title` is the UI display name.
 */
export const IMPLEMENTATION_STDIO = {
  name: "leio-code",
  title: "LEIO Code",
  version: PACKAGE_VERSION,
  description:
    "Evidence-first repository intelligence over stdio: status, capabilities, context, find, explain, graph, doctors, formal SPARQL, and lattice navigation. One absolute repo_root per call.",
  websiteUrl: WEBSITE_URL,
  icons: IMPLEMENTATION_ICONS,
};

/** schema.ts `Implementation` for the HTTP / ChatGPT Apps SDK server. */
export const IMPLEMENTATION_APPS_SDK = {
  name: "leio-code-apps-sdk",
  title: "LEIO Code Apps SDK",
  version: PACKAGE_VERSION,
  description:
    "Hosted MCP app for LEIO Code. Inspect allowlisted Git repositories over Streamable HTTP with OAuth, a ChatGPT widget, and the same evidence envelopes as the CLI.",
  websiteUrl: WEBSITE_URL,
  icons: IMPLEMENTATION_ICONS,
};

/**
 * initialize.instructions — hint for the host / model (schema.ts InitializeResult).
 */
export const INSTRUCTIONS_STDIO = [
  "LEIO Code indexes one absolute repo_root per call. Never reuse one tree's index against another.",
  "Start tasks with leio_code_context(task, repo_root); it includes provider and index diagnostics and grounded next calls. Use leio_code_status for health, leio_code_capabilities for supported kinds, and leio_code_guide if unsure. For a known exact file, graph can be called directly.",
  "Prefer those tools over Grep/Glob for symbols, env vars, routes, callers, and deploy wiring.",
  "leio_code_knowledge kind=explain answers only through SPARQL or refuses. kind=sparql is raw SPARQL. kind=compile rebuilds the wiki and formal.nq.",
  "leio_code_nav walks headings and the lattice; nav explain uses the same SPARQL proof and pins current_iri.",
  "For explicitly authorized selected-file reviews of current uncommitted work, use leio_code_task action=review with explicit sources; capture and integrity verification are automatic. Source-root list returns review receipts; follow snapshot-root calls for live status. For independent coding work, use leio_code_task: prepare an explicit clean worktree, submit worker=codex with task and verify_argv (no argv boilerplate), then status/events/result/cancel. Result includes bounded inline review evidence. Guide topic=tasks explains the handoff. Local stdio only; no automatic delegation, commits or merges.",
  "Pin repo_root. Set LEIO_SESSION when two agents share a tree so nav cursors stay isolated.",
  "Tool execution failures (CLI non-zero, validation, timeouts) return CallToolResult.isError=true with actionable text. Retry with adjusted arguments. Unknown tools and malformed JSON-RPC stay protocol errors.",
  `Contract: MCP ${PROTOCOL_VERSION} dual-era with ${LEGACY_PROTOCOL_VERSION} (${SPEC_URL}).`,
].join(" ");

export const INSTRUCTIONS_APPS_SDK = [
  "This is the hosted LEIO Code MCP app. Prefer inspect_repository_status, inspect_repository_capabilities, then guide_repository_tools if the next tool is unclear.",
  "Pass repo_url (allowlisted HTTPS or owner/repo) and optional git_ref on each request. Legacy clients can also select_repository_target for their session. Do not invent absolute server repo_root paths.",
  "search_repository is find. graph_repository is the call/import graph. explain_repository is lineage. audit_repository_contracts is one doctor family. audit_repository_rollup is the composite CLI audit.",
  "search_repository_memory is local Arrow semantic retrieval, not a SPARQL proof.",
  "Auth failures and CLI failures return CallToolResult.isError=true so you can self-correct. Unknown tools stay JSON-RPC errors.",
  `Contract: MCP ${PROTOCOL_VERSION} dual-era with ${LEGACY_PROTOCOL_VERSION} (${SPEC_URL}).`,
].join(" ");

/**
 * Servers that expose tools MUST declare the tools capability.
 * Opt out explicitly because SDK v2 defaults to automatic notifications.
 */
export const TOOLS_CAPABILITY = { listChanged: false };

/** Apps SDK also serves the ChatGPT widget resource. No listChanged. */
export const RESOURCES_CAPABILITY = { listChanged: false };

/**
 * schema.ts ToolExecution.taskSupport.
 * Default when absent is "forbidden". We declare it explicitly.
 */
export const TOOL_EXECUTION_FORBIDDEN = Object.freeze({
  taskSupport: "forbidden",
});

const TOOL_NAME_RE = /^[A-Za-z0-9._-]{1,128}$/;

/**
 * schema.ts ToolAnnotations — all fields are untrusted hints.
 * Display-name precedence: Tool.title, then annotations.title, then name.
 */
export function toolAnnotations({
  title,
  readOnlyHint = false,
  destructiveHint = false,
  idempotentHint = false,
  openWorldHint = false,
} = {}) {
  const annotations = {
    readOnlyHint: Boolean(readOnlyHint),
    destructiveHint: Boolean(destructiveHint),
    idempotentHint: Boolean(idempotentHint),
    openWorldHint: Boolean(openWorldHint),
  };
  if (typeof title === "string" && title.length > 0) {
    annotations.title = title;
  }
  return annotations;
}

/**
 * Hosted inspect tools may clone/fetch a private checkout and refresh the
 * server-side index before returning. Not read-only in the spec sense.
 */
export const readOnlyAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: false,
  idempotentHint: true,
  openWorldHint: false,
});

/** Session-scoped target selection (in-memory MCP session only). */
export const sessionWriteAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: false,
  idempotentHint: true,
  openWorldHint: false,
});

/** Optional Carlos Motta / Vigoros bridge (calls a configured remote MCP). */
export const specialistAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: false,
  idempotentHint: false,
  openWorldHint: true,
});

/** Additive sidecar writes (index, export, knowledge compile). */
export const sidecarWriteAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: false,
  idempotentHint: true,
  openWorldHint: false,
});

/** May overwrite config (init --force). */
export const destructiveWriteAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: true,
  idempotentHint: false,
  openWorldHint: false,
});

/** Detached watcher process control. */
export const processControlAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: false,
  idempotentHint: false,
  openWorldHint: false,
});

/** Talks to a hosted service. */
export const openWorldWriteAnnotations = toolAnnotations({
  readOnlyHint: false,
  destructiveHint: true,
  idempotentHint: false,
  openWorldHint: true,
});

export const ANNOTATION_PRESETS = Object.freeze({
  inspect: readOnlyAnnotations,
  sessionWrite: sessionWriteAnnotations,
  specialist: specialistAnnotations,
  sidecarWrite: sidecarWriteAnnotations,
  destructiveWrite: destructiveWriteAnnotations,
  processControl: processControlAnnotations,
  openWorldWrite: openWorldWriteAnnotations,
});

/**
 * stdio tool catalog: name, title, annotations, execution.
 * `name` MUST match schema tool-name rules (1–128, [A-Za-z0-9._-]).
 */
export const STDIO_TOOL_CATALOG = Object.freeze({
  leio_code_task: {
    title: "Run and inspect explicit coding tasks",
    annotations: openWorldWriteAnnotations,
  },
  leio_code_conversation: {
    title: "Prepare local conversation review",
    annotations: readOnlyAnnotations,
  },
  leio_code_guide: {
    title: "Guide LEIO Code tools",
    annotations: readOnlyAnnotations,
  },
  leio_code_status: {
    title: "Inspect repository status",
    annotations: readOnlyAnnotations,
  },
  leio_code_capabilities: {
    title: "Inspect repository capabilities",
    annotations: readOnlyAnnotations,
  },
  leio_code_context: {
    title: "Prepare repository context",
    annotations: readOnlyAnnotations,
  },
  leio_code_index: {
    title: "Index repository",
    annotations: sidecarWriteAnnotations,
  },
  leio_code_find: {
    title: "Find repository entity",
    annotations: readOnlyAnnotations,
  },
  leio_code_explain: {
    title: "Explain repository entity",
    annotations: readOnlyAnnotations,
  },
  leio_code_doctor: {
    title: "Run architecture doctor",
    annotations: readOnlyAnnotations,
  },
  leio_code_audit: {
    title: "Audit repository rollup",
    annotations: readOnlyAnnotations,
  },
  leio_code_graph: {
    title: "Graph repository",
    annotations: readOnlyAnnotations,
  },
  leio_code_export: {
    title: "Export formal artifacts",
    annotations: sidecarWriteAnnotations,
  },
  leio_code_init: {
    title: "Initialize LEIO Code",
    annotations: destructiveWriteAnnotations,
  },
  leio_code_verify: {
    title: "Verify repository contracts",
    annotations: readOnlyAnnotations,
  },
  leio_code_watch: {
    title: "Control repository watcher",
    annotations: processControlAnnotations,
  },
  leio_code_nav: {
    title: "Navigate lattice and headings",
    annotations: sessionWriteAnnotations,
  },
  leio_code_knowledge: {
    title: "Query knowledge wiki and SPARQL",
    annotations: sidecarWriteAnnotations,
  },
  leio_code_kb: {
    title: "Pure-Arrow knowledge base",
    annotations: sidecarWriteAnnotations,
  },
});

export function assertToolName(name) {
  if (!TOOL_NAME_RE.test(name)) {
    throw new Error(
      `MCP tool name "${name}" must be 1–128 chars of [A-Za-z0-9._-]`,
    );
  }
  return name;
}

/** Result `_meta` noting the negotiated contract (schema.ts Result._meta). */
export function protocolMeta(
  extra = {},
  implementation = IMPLEMENTATION_STDIO,
  negotiatedVersion = PROTOCOL_VERSION,
) {
  const extraMeta =
    extra && typeof extra === "object" && !Array.isArray(extra) ? extra : {};
  const effectiveVersion = SUPPORTED_PROTOCOL_VERSIONS.includes(negotiatedVersion) ||
    STDIO_FALLBACK_VERSIONS.includes(negotiatedVersion)
    ? negotiatedVersion
    : PROTOCOL_VERSION;
  const serverInfo = {
    name: implementation.name,
    title: implementation.title,
    version: implementation.version,
    ...(implementation.description ? { description: implementation.description } : {}),
    ...(implementation.websiteUrl ? { websiteUrl: implementation.websiteUrl } : {}),
    ...(Array.isArray(implementation.icons) ? { icons: implementation.icons } : {}),
  };
  return {
    ...extraMeta,
    "io.modelcontextprotocol/protocolVersion": effectiveVersion,
    "io.modelcontextprotocol/serverInfo": serverInfo,
    "io.leio/mcpProtocolVersion": effectiveVersion,
    "io.leio/mcpSpec": SPEC_URL,
  };
}

function errorMessage(error) {
  if (error instanceof Error && error.message) {
    return error.message;
  }
  if (typeof error === "string" && error.trim()) {
    return error.trim();
  }
  return "Tool execution failed";
}

/**
 * schema.ts CallToolResult for tool execution errors.
 * Used for CLI failures, input validation, timeouts, and business-logic errors.
 * Unknown tools and malformed CallToolRequest stay JSON-RPC protocol errors.
 */
export function executionErrorResult(error, extra = {}) {
  const message = errorMessage(error);
  const structuredContent = {
    ok: false,
    error: message,
    ...extra,
  };
  return {
    resultType: "complete",
    isError: true,
    content: [
      {
        type: "text",
        text: message,
      },
    ],
    structuredContent,
    _meta: protocolMeta({ errorKind: "tool-execution" }),
  };
}

function serializeStructuredContent(structuredContent) {
  try {
    return JSON.stringify(structuredContent);
  } catch {
    return String(structuredContent);
  }
}

/**
 * Normalize a handler return into a CallToolResult:
 * - only terminal results get the LEIO execution envelope
 * - `content` is always a non-empty ContentBlock array
 * - `structuredContent` may carry any JSON value
 * - structured results are also serialized into a text block when the
 *   handler did not already provide text (spec SHOULD dual-write)
 * - CLI / business failures set `isError: true` (not a JSON-RPC error)
 */
export function finalizeCallToolResult(
  result,
  extraMeta = {},
  implementation = IMPLEMENTATION_STDIO,
  negotiatedVersion = PROTOCOL_VERSION,
) {
  if (!result || typeof result !== "object" || Array.isArray(result)) {
    result = executionErrorResult("Tool handler returned a non-object result");
  }
  // Preserve the SDK's discriminated union. A pending request or task has
  // neither a terminal content block nor a cache lifetime.
  if (result.resultType === "input_required" || result.resultType === "task") return result;

  const structured = result.structuredContent;

  const failed =
    result.isError === true ||
    (structured?.ok === false);

  let content = Array.isArray(result.content)
    ? result.content.filter(
        (block) => block && typeof block === "object" && typeof block.type === "string",
      )
    : [];

  if (content.length === 0) {
    content = [
      {
        type: "text",
        text:
          structured !== undefined
            ? serializeStructuredContent(structured)
            : failed
              ? "Tool execution failed"
              : "Tool completed without content",
      },
    ];
  }

  return {
    ...result,
    resultType: "complete",
    content,
    ...(structured !== undefined ? { structuredContent: structured } : {}),
    isError: failed,
    _meta: protocolMeta({ ...result._meta, ...extraMeta }, implementation, negotiatedVersion),
  };
}

/**
 * Wrap a tools/call handler so thrown Errors become execution errors
 * (isError:true) instead of JSON-RPC INTERNAL_ERROR.
 */
export function wrapToolHandler(handler, implementation = IMPLEMENTATION_STDIO) {
  return async (...args) => {
    try {
      const result = await handler(...args);
      return finalizeCallToolResult(result, {}, implementation);
    } catch (error) {
      if (error instanceof ProtocolError) throw error;
      return finalizeCallToolResult(
        executionErrorResult(error),
        {},
        implementation,
      );
    }
  };
}

/**
 * Config object for `McpServer.registerTool`.
 */
export function toolRegistrationConfig({
  title,
  description,
  inputSchema,
  outputSchema,
  annotations,
  extraMeta = {},
} = {}) {
  return {
    title,
    description,
    inputSchema,
    ...(outputSchema ? { outputSchema } : {}),
    annotations: annotations ?? readOnlyAnnotations,
    execution: TOOL_EXECUTION_FORBIDDEN,
    _meta: protocolMeta(extraMeta),
  };
}

export const CACHE_HINTS = Object.freeze({
  "server/discover": { ttlMs: 3_600_000, cacheScope: "public" },
  "tools/list": { ttlMs: TOOLS_LIST_TTL_MS, cacheScope: "public" },
  "prompts/list": { ttlMs: 300_000, cacheScope: "public" },
  "resources/list": { ttlMs: 300_000, cacheScope: "public" },
  "resources/templates/list": { ttlMs: 300_000, cacheScope: "public" },
  "resources/read": { ttlMs: 0, cacheScope: "private" },
});

// One key per process, shared by the per-POST HTTP server instances. The
// binding is opaque and never places credentials into the wire payload.
export const requestStates = createRequestStateCodec({
  key: crypto.getRandomValues(new Uint8Array(32)),
  ttlSeconds: 300,
  bind: ctx => JSON.stringify([ctx.mcpReq.method, ctx.http?.authInfo?.token ?? null]),
});

export function stdioServerOptions() {
  return {
    supportedProtocolVersions: [...SUPPORTED_PROTOCOL_VERSIONS],
    capabilities: {
      tools: { ...TOOLS_CAPABILITY },
      prompts: { listChanged: false },
      resources: { ...RESOURCES_CAPABILITY },
      completions: {},
    },
    cacheHints: CACHE_HINTS,
    requestState: { verify: requestStates.verify },
    instructions: INSTRUCTIONS_STDIO,
  };
}

export function appsSdkServerOptions() {
  return { ...stdioServerOptions(), instructions: INSTRUCTIONS_APPS_SDK };
}

// Shared across HTTP connections so opening a new POST cannot reset the limit.
export function invocationLimit(capacity, perSecond, clock = () => performance.now()) {
  let tokens = capacity;
  let then = clock();
  return () => {
    const now = clock();
    tokens = Math.min(capacity, tokens + Math.max(0, now - then) * perSecond / 1000);
    then = now;
    if (tokens < 1) return false;
    tokens -= 1;
    return true;
  };
}
const acceptInvocation = invocationLimit(120, 20);

const acceptCompletion = invocationLimit(60, 10);

export function installModernProtocol(server, {
  implementation = IMPLEMENTATION_STDIO, interactiveTools = [], interactivePrompts = [], indexes,
} = {}) {
  registerReview(server, acceptCompletion, requestStates);
  const activeProgress = new Set();
  server.server.use("prompts/get", (request, ctx, next) => {
    if ((ctx.mcpReq.requestState() !== undefined || ctx.mcpReq.inputResponses !== undefined) &&
        ![REVIEW_PROMPT, ...interactivePrompts].includes(request.params?.name)) {
      throw new ProtocolError(ProtocolErrorCode.InvalidParams, "No multi-round request is pending");
    }
    return next(request, ctx);
  });
  server.server.use("tools/call", async (request, ctx, next) => {
    const version = server.server.getNegotiatedProtocolVersion() ?? LEGACY_PROTOCOL_VERSION;
    if (!acceptInvocation()) {
      return finalizeCallToolResult(
        executionErrorResult("Tool rate limit reached. Retry later."), {}, implementation, version,
      );
    }
    const input = version === PROTOCOL_VERSION
      ? await toolInput(request, ctx, requestStates, interactiveTools, implementation === IMPLEMENTATION_APPS_SDK)
      : { request };
    if (input.pending) return input.pending;
    if (input.declined) return finalizeCallToolResult(executionErrorResult(input.declined), {}, implementation, version);
    const progress = toolProgress(ctx.mcpReq, activeProgress);
    try {
      await progress?.(1, "Preparing tool request");
      ctx.mcpReq.signal.throwIfAborted();
      const result = await withRequestSignal(ctx.mcpReq.signal, () => next(input.request, ctx), progress);
      ctx.mcpReq.signal.throwIfAborted();
      if (!["input_required", "task"].includes(result?.resultType)) {
        await progress?.(3, "Preparing tool response");
      }
      const output = finalizeCallToolResult(result, {}, implementation, version);
      return indexes && request.params.name === "leio_code_context" ? indexes.link(output) : output;
    } finally {
      if (progress) activeProgress.delete(ctx.mcpReq._meta.progressToken);
    }
  });
}

// Discovery never waits for a CLI process. Concurrent list/call requests share
// a single catalog hydration and a failed attempt can be retried.
export function installLazyToolAccess(server, prepare) {
  let ready;
  const gate = async (request, ctx, next) => {
    ready ??= Promise.resolve().then(prepare).catch(error => {
      ready = undefined;
      throw error;
    });
    await ready;
    ctx.mcpReq.signal.throwIfAborted();
    return next(request, ctx);
  };
  server.server.use("tools/list", gate);
  server.server.use("tools/call", gate);
}

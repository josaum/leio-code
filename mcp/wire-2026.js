// Require explicit legacy initialization. SDK v2 also permits clients to
// open a legacy connection with a metadata-free tools/list request.
import { z } from "zod";

export const PROTOCOL_VERSION = "2026-07-28";
export const LEGACY_PROTOCOL_VERSION = "2025-11-25";
export const SUPPORTED_PROTOCOL_VERSIONS = Object.freeze([PROTOCOL_VERSION, LEGACY_PROTOCOL_VERSION]);
export const STDIO_FALLBACK_VERSIONS = Object.freeze(["2025-06-18", "2025-03-26", "2024-11-05"]);
export const MCP_ERROR_HEADER_MISMATCH = -32020;
export const MCP_ERROR_MISSING_REQUIRED_CLIENT_CAPABILITY = -32021;
export const MCP_ERROR_UNSUPPORTED_PROTOCOL_VERSION = -32022;

const prefix = "io.modelcontextprotocol/";
const versionField = prefix + "protocolVersion";
const capabilitiesField = prefix + "clientCapabilities";
const subscriptionField = prefix + "subscriptionId";
const object = value => value !== null && typeof value === "object" && !Array.isArray(value);
const validId = value => typeof value === "string" || Number.isSafeInteger(value);
const map = z.record(z.string(), z.unknown());
const label = "[A-Za-z](?:[A-Za-z0-9-]*[A-Za-z0-9])?";
const extensionKey = new RegExp("^" + label + "(?:\\." + label + ")*/(?:[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?)?$");
const metaSchema = z.object({
  [versionField]: z.string().min(1),
  [capabilitiesField]: z.object({
    experimental: z.record(z.string(), map).optional(),
    extensions: z.record(z.string().regex(extensionKey), map).optional(),
    roots: map.optional(),
    sampling: z.object({ context: map.optional(), tools: map.optional() }).optional(),
    elicitation: z.object({ form: map.optional(), url: map.optional() }).optional(),
  }),
  [prefix + "clientInfo"]: z.object({
    name: z.string(), version: z.string(), title: z.string().optional(),
    description: z.string().optional(), websiteUrl: z.url().optional(),
    icons: z.array(z.object({
      src: z.url(), mimeType: z.string().optional(), sizes: z.array(z.string()).optional(),
      theme: z.enum(["light", "dark"]).optional(),
    })).optional(),
  }).optional(),
  [prefix + "logLevel"]: z.enum([
    "debug", "info", "notice", "warning", "error", "critical", "alert", "emergency",
  ]).optional(),
  progressToken: z.union([z.string(), z.int()]).optional(),
});

export function fault(request, code, message, data, status = 400) {
  return {
    status,
    body: {
      jsonrpc: "2.0",
      ...(validId(request?.id) ? { id: request.id } : {}),
      error: { code, message, ...(data === undefined ? {} : { data }) },
    },
  };
}

function unsupported(request, requested) {
  return fault(request, MCP_ERROR_UNSUPPORTED_PROTOCOL_VERSION, "Unsupported protocol version", {
    supported: [PROTOCOL_VERSION], requested,
  });
}

function envelopeError(request) {
  if (!object(request) || request.jsonrpc !== "2.0" || typeof request.method !== "string" ||
      ("id" in request && !validId(request.id)) || "result" in request || "error" in request) {
    return fault(request, -32600, "Invalid JSON-RPC request");
  }
  if ("params" in request && !object(request.params)) {
    return fault(request, -32602, "Expected an object in params");
  }
  return null;
}

function modernError(request) {
  const { params, method } = request;
  if (!("id" in request)) return null;
  const meta = params?._meta;
  if (!metaSchema.safeParse(meta).success) {
    return fault(request, -32602, "Invalid params._meta. Include protocolVersion and clientCapabilities under io.modelcontextprotocol/.");
  }
  if (meta[versionField] !== PROTOCOL_VERSION) return unsupported(request, meta[versionField]);
  // The previous task field is an unknown parameter on the modern wire.
  // Only negotiated extensions can change how the SDK dispatches a call.
  if (method === "tools/call" && (typeof params.name !== "string" ||
      ("arguments" in params && !object(params.arguments)))) {
    return fault(request, -32602, "Invalid tools/call parameters");
  }
  if (("requestState" in params || "inputResponses" in params) &&
      (!["tools/call", "prompts/get", "tasks/update"].includes(method) ||
       (method === "tasks/update" && "requestState" in params) ||
       ("requestState" in params && typeof params.requestState !== "string") ||
       ("inputResponses" in params && !object(params.inputResponses)))) {
    return fault(request, -32602, "Invalid multi-round parameters");
  }
  if (method === "resources/read" && (typeof params.uri !== "string" || !URL.canParse(params.uri))) {
    return fault(request, -32602, "Invalid resource URI");
  }
  if (method.endsWith("/list") && "cursor" in params) return fault(request, -32602, "Invalid cursor");
  return null;
}

function header(headers, key) {
  if (typeof headers?.get === "function") return headers.get(key) ?? null;
  const entries = Object.entries(headers ?? {}).filter(([k]) => k.toLowerCase() === key);
  if (!entries.length) return null;
  const values = entries.flatMap(([, value]) => value);
  return values.length === 1 && typeof values[0] === "string" ? values[0] : "";
}

// Only acknowledge resources this transport can actually observe. Leave
// malformed filters to the SDK's standard InvalidParams response.
export function restrictSubscriptions(message, canWatch) {
  if (message.method !== "subscriptions/listen") return;
  const filter = message.params?.notifications;
  const uris = filter?.resourceSubscriptions;
  if (Array.isArray(uris) && uris.every(uri => typeof uri === "string")) {
    filter.resourceSubscriptions = [...new Set(uris.filter(canWatch))];
  }
}

// Node's Base64 decoder accepts truncated and URL-safe input. Require the
// canonical spelling and reject broken UTF-8 before comparing to the body.
function decodeName(value) {
  if (!value || !/^[\x20-\x7e]+$/.test(value) || value.trim() !== value) return null;
  if (!value.startsWith("=?base64?") || !value.endsWith("?=")) return value;
  const encoded = value.slice(9, -2);
  const bytes = Buffer.from(encoded, "base64");
  if (bytes.toString("base64") !== encoded) return null;
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return null;
  }
}

function hasModernMeta(body) {
  const meta = body?.params?._meta;
  return object(meta) && (versionField in meta || capabilitiesField in meta);
}

export function isStatelessHttpRequest({ headers, body } = {}) {
  if (!body) return false;
  // A stale session ID can never turn a modern request into a legacy one.
  if (hasModernMeta(body) || header(headers, "mcp-protocol-version") === PROTOCOL_VERSION ||
      header(headers, "mcp-method") !== null || body.method === "server/discover") return true;
  return body.method !== "initialize" && !header(headers, "mcp-session-id");
}

export function validateHttpProtocolRequest({ headers, body } = {}) {
  const version = header(headers, "mcp-protocol-version");
  if (body === undefined) {
    return version && !SUPPORTED_PROTOCOL_VERSIONS.includes(version) ? unsupported(null, version) : null;
  }
  const invalid = envelopeError(body);
  if (invalid) return invalid;
  if (!isStatelessHttpRequest({ headers, body })) {
    return version && version !== LEGACY_PROTOCOL_VERSION ? unsupported(body, version) : null;
  }
  const mismatch = name => fault(body, MCP_ERROR_HEADER_MISMATCH, "Missing or inconsistent " + name);
  const metaVersion = body.params?._meta?.[versionField];
  if (!version || !/^[\x21-\x7e]+$/.test(version) || version.includes(",") ||
      (typeof metaVersion === "string" && version !== metaVersion)) {
    return mismatch("MCP-Protocol-Version");
  }
  if (version !== PROTOCOL_VERSION) return unsupported(body, version);
  const method = header(headers, "mcp-method");
  if (method !== body.method || !/^[\x21-\x7e]+$/.test(method)) return mismatch("Mcp-Method");
  const name = header(headers, "mcp-name");
  const field = ["tasks/get", "tasks/update", "tasks/cancel"].includes(body.method) ? "taskId" :
    body.method === "resources/read" ? "uri" :
    ["tools/call", "prompts/get"].includes(body.method) ? "name" : null;
  if (field) {
    const decoded = decodeName(name);
    if (decoded === null || (typeof body.params?.[field] === "string" && decoded !== body.params[field])) {
      return mismatch("Mcp-Name");
    }
  } else if (name !== null) {
    return mismatch("Mcp-Name");
  }
  return modernError(body);
}

// Keep the raw envelope until validation has preserved the ID. The SDK's
// standard stdio decoder can discard malformed lines before routing them.
export class DualEraStdioTransport {
  indexResources;
  #legacy = false;
  #closed = false;

  async start() {
    process.stdout.on("error", this.#fail);
    void this.#read().catch(this.#fail);
  }

  #fail = error => {
    if (this.#closed) return;
    this.onerror?.(error);
    void this.close();
  };

  async #read() {
    let parts = [];
    let size = 0;
    const limit = 10 * 1024 * 1024;
    for await (const chunk of process.stdin) {
      if (this.#closed) return;
      let start = 0;
      while (start < chunk.length) {
        const end = chunk.indexOf(10, start);
        const fragment = chunk.subarray(start, end < 0 ? chunk.length : end);
        size += fragment.length;
        if (size <= limit) parts.push(fragment);
        if (end < 0) break;
        if (size > limit) await this.send(fault(null, -32600, "Message exceeds 10 MiB").body);
        else await this.#dispatch(Buffer.concat(parts, size));
        parts = [];
        size = 0;
        start = end + 1;
      }
    }
    await this.close();
  }

  async #dispatch(bytes) {
    let message;
    try {
      message = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
    } catch {
      return this.send(fault(null, -32700, "Parse error").body);
    }
    const invalid = envelopeError(message);
    if (invalid) {
      // A notification has no response channel, even for invalid params.
      if (object(message) && message.jsonrpc === "2.0" &&
          typeof message.method === "string" && !("id" in message)) return;
      return this.send(invalid.body);
    }
    if (!("id" in message)) {
      if (message.method === "notifications/cancelled") {
        const { requestId, reason } = message.params ?? {};
        if (!validId(requestId) || (reason !== undefined && typeof reason !== "string")) return;
        this.indexResources?.cancel(requestId);
      }
      if (message.method === "notifications/cancelled" || this.#legacy) this.onmessage(message);
      return;
    }
    const modern = hasModernMeta(message) || message.method === "server/discover" ||
      (!this.#legacy && message.method !== "initialize");
    const error = modern && modernError(message);
    if (error) return this.send(error.body);
    if (modern) restrictSubscriptions(message, uri => this.indexResources?.has(uri));
    this.onmessage(message);
  }

  async send(message) {
    if (this.#closed) return;
    if (message.result?.protocolVersion && message.result?.capabilities) this.#legacy = true;
    // The SDK emits list_changed while hydrating the first list of tools.
    // No prior list was served and the legacy capability is disabled.
    if (this.#legacy && message.method === "notifications/tools/list_changed") return;
    if (message.method === "notifications/subscriptions/acknowledged") {
      const { _meta, notifications } = message.params;
      this.indexResources?.listen(_meta[subscriptionField], notifications.resourceSubscriptions ?? []);
    }
    if (message.id !== undefined && message.result?._meta?.[subscriptionField] === message.id) {
      // SDK graceful shutdown supplies the final response. Signal stream
      // cancellation first, only for a server-terminated subscription.
      this.indexResources?.cancel(message.id);
      await this.send({
        jsonrpc: "2.0", method: "notifications/cancelled",
        params: { requestId: message.id, _meta: { [subscriptionField]: message.id } },
      });
    }
    await new Promise((resolve, reject) => {
      process.stdout.write(JSON.stringify(message) + "\n", error => error ? reject(error) : resolve());
    });
  }

  async close() {
    if (this.#closed) return;
    this.#closed = true;
    this.indexResources?.close();
    process.stdin.pause();
    process.stdout.off("error", this.#fail);
    this.onclose?.();
  }
}

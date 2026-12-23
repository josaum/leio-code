// Shared black-box checks against the actual stdio and HTTP servers.
// For release validation, set LEIO_MCP_SCHEMA to the tagged upstream schema.json.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

export const version = "2026-07-28";
export const meta = {
  "io.modelcontextprotocol/protocolVersion": version,
  "io.modelcontextprotocol/clientCapabilities": {},
};
const operations = {
  "server/discover": "Discover",
  "tools/list": "ListTools",
  "tools/call": "CallTool",
  "prompts/list": "ListPrompts",
  "prompts/get": "GetPrompt",
  "resources/list": "ListResources",
  "resources/templates/list": "ListResourceTemplates",
  "resources/read": "ReadResource",
  "completion/complete": "Complete",
};

export function rpc(method, params = {}, id = 0) {
  return { jsonrpc: "2.0", id, method, params: { _meta: meta, ...params } };
}

function validator() {
  const path = process.env.LEIO_MCP_SCHEMA;
  if (!path) return () => {};
  const raw = readFileSync(path);
  assert.equal(createHash("sha256").update(raw).digest("hex"),
    "ef70b61f99b6d2e5e3b46863822eab08dff6a45bedc7a08914e0e5b133f40203");
  const require = createRequire(import.meta.url);
  const Ajv = require("ajv/dist/2020");
  const ajv = new Ajv({ strict: false, allErrors: true });
  require("ajv-formats")(ajv);
  ajv.addSchema(JSON.parse(raw), "urn:leio:mcp");
  return (name, value) => {
    const check = typeof name === "string" ? ajv.getSchema("urn:leio:mcp#/$defs/" + name) : ajv.compile(name);
    assert.ok(check, name);
    if (value !== undefined) assert.ok(check(value), String(name) + " " + ajv.errorsText(check.errors));
  };
}

export async function checkProtocol(exchange, hosted) {
  const validate = validator();
  let id = 0;
  const call = async (method, params = {}, code = null) => {
    const request = rpc(method, params, id++ % 2 ? "req-" + id : id - 1);
    const response = await exchange(request);
    assert.equal(response.id, request.id);
    assert.equal(response.jsonrpc, "2.0");
    if (code !== null) {
      assert.equal(response.error?.code, code, method + " " + JSON.stringify(response.error));
      assert.ok(!("result" in response));
      validate("JSONRPCErrorResponse", response);
      return response.error;
    }
    assert.ok(response.result, JSON.stringify(response.error));
    validate(operations[method] + "Request", request);
    validate(operations[method] + "ResultResponse", response);
    const result = response.result;
    assert.equal(result.resultType, "complete");
    const name = result._meta["io.modelcontextprotocol/serverInfo"].name;
    assert.equal(name, hosted ? "leio-code-apps-sdk" : "leio-code");
    if (method.endsWith("/list") || method === "server/discover" || method === "resources/read") {
      assert.equal(result.ttlMs, method === "resources/read" ? 0 : method === "server/discover" ? 3600000 : 300000);
      assert.equal(result.cacheScope, method === "resources/read" ? "private" : "public");
    } else {
      assert.ok(!("ttlMs" in result) && !("cacheScope" in result));
    }
    return result;
  };

  // Calling inline works before discovery. No earlier valid request authorizes
  // another request to omit its metadata or reuse client capabilities.
  const listing = await call("tools/list");
  assert.ok(listing.tools.every(t => !t._meta?.ui));
  const mimeType = "text/html;profile=mcp-app";
  const views = await call("tools/list", { _meta: {
    ...meta, "io.modelcontextprotocol/clientCapabilities": {
      extensions: { "io.modelcontextprotocol/ui": { mimeTypes: [mimeType] } },
    },
  } });
  const item = views.tools.find(t => t.name === (hosted ? "prepare_repository_context" : "leio_code_context"));
  const resourceUri = item._meta.ui?.resourceUri;
  assert.match(resourceUri ?? "", /^ui:\/\//);
  assert.equal(item._meta["ui/resourceUri"], resourceUri);
  assert.deepEqual(item._meta.ui.visibility, hosted ? ["model", "app"] : ["model"]);
  const view = (await call("resources/read", { uri: resourceUri })).contents[0];
  assert.equal(view.mimeType, mimeType);
  assert.deepEqual(view._meta.ui.csp.connectDomains, []);
  assert.match(view.text, /ui\/initialize/);
  assert.match(view.text, /ui\/notifications\/initialized/);
  assert.match(view.text, /<style>[\s\S]+<\/style>/);
  assert.match(view.text, /const LeioResults =/);
  assert.doesNotMatch(view.text, /<!-- leio-app-|<script[^>]+src=|<link[^>]+href=/i);
  assert.ok((await call("tools/list")).tools.every(t => !t._meta?.ui));
  const discovery = await call("server/discover");
  assert.deepEqual(discovery.supportedVersions, [version]);
  assert.equal(discovery.capabilities.extensions?.["io.modelcontextprotocol/tasks"], undefined);
  for (const feature of ["tools", "prompts", "resources", "completions"]) {
    assert.ok(discovery.capabilities[feature], feature);
    assert.ok(!discovery.capabilities[feature].listChanged);
  }
  for (const _meta of [undefined, {}, null, { ...meta, "io.modelcontextprotocol/clientCapabilities": [] },
    { ...meta, "io.modelcontextprotocol/clientInfo": { name: "incomplete" } },
    { ...meta, "io.modelcontextprotocol/clientCapabilities": { extensions: { bad: {} } } }]) {
    await call("tools/list", { _meta }, -32602);
  }
  const unsupported = await call("server/discover", {
    _meta: { ...meta, "io.modelcontextprotocol/protocolVersion": "2099-02-01" },
  }, -32022);
  assert.deepEqual(unsupported.data.supported, discovery.supportedVersions);
  assert.equal(unsupported.data.requested, "2099-02-01");
  for (const method of ["initialize", "logging/setLevel", "ping", "tasks/list", "resources/subscribe", "unknown"]) {
    await call(method, {}, -32601);
  }
  const names = listing.tools.map(t => t.name);
  assert.ok(names.every(name => !name.startsWith("test_")));
  assert.equal(new Set(names).size, names.length);
  assert.equal(names.length, hosted ? 10 : 19);
  for (const tool of listing.tools) {
    assert.match(tool.name, /^[A-Za-z0-9._-]{1,128}$/);
    assert.equal(tool.inputSchema.type, "object");
    validate(tool.inputSchema);
    if (tool.outputSchema) validate(tool.outputSchema);
    if (hosted) assert.ok(!tool.name.startsWith("leio_code_"));
  }
  const name = hosted ? "guide_repository_tools" : "leio_code_guide";
  await call("tools/call", { name: "not_registered" }, -32602);
  await call("tools/call", {
    name: hosted ? "leio_code_context" : "prepare_repository_context",
    arguments: {}, _meta: { ...meta, "io.modelcontextprotocol/clientCapabilities": { elicitation: {} } },
  }, -32602);
  await call("tools/call", { name, arguments: [] }, -32602);
  const badInput = await call("tools/call", { name, arguments: { topic: 42 } });
  assert.equal(badInput.isError, true);
  const guide = await call("tools/call", { name, arguments: { topic: "general" } });
  assert.ok(!guide.isError, guide.content[0].text.slice(0, 150));
  validate(listing.tools.find(t => t.name === name).outputSchema, guide.structuredContent);
  assert.equal(guide._meta["io.leio/mcpProtocolVersion"], version);
  const legacyTask = await call("tools/call", { name, arguments: { topic: "general" }, task: { ttl: 1000 } });
  assert.ok(!legacyTask.isError && !("taskId" in legacyTask));

  const ref = { type: "ref/prompt", name: "code_review" };
  const uri = "leio://review/{language}";
  const prompts = await call("prompts/list");
  assert.ok(prompts.prompts.every(p => !p.name.startsWith("test_")));
  assert.ok(prompts.prompts.some(p => p.name === ref.name));
  const prompt = await call("prompts/get", { name: ref.name, arguments: { language: "rust" } });
  assert.match(prompt.messages[0].content.text, /ownership/);
  // Exercise a real, opt-in in-band prompt on both production transports.
  const review = {
    name: ref.name, arguments: { framework: "flask" },
    _meta: { ...meta, "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {} } } },
  };
  const initial = rpc("prompts/get", review, "interactive");
  const interim = await exchange(initial);
  validate("GetPromptRequest", initial);
  validate("GetPromptResultResponse", interim);
  assert.equal(interim.id, initial.id);
  const pending = interim.result;
  assert.equal(pending.resultType, "input_required");
  assert.equal(pending.inputRequests.language.method, "elicitation/create");
  assert.deepEqual(pending.inputRequests.language.params.requestedSchema.properties.language.enum, ["python"]);
  assert.ok(pending.requestState);
  assert.ok(!("ttlMs" in pending) && !("cacheScope" in pending));
  const inputResponses = { language: { action: "accept", content: { language: "python" } } };
  const retry = { ...review, inputResponses, requestState: pending.requestState };
  const completePrompt = await call("prompts/get", retry);
  assert.match(completePrompt.messages[0].content.text, /python \(flask\)/);
  await call("prompts/get", { ...review, inputResponses }, -32602);
  await call("prompts/get", { ...retry, requestState: retry.requestState + "!" }, -32602);
  await call("prompts/get", { ...retry, arguments: {} }, -32602);
  await call("prompts/get", { ...retry, inputResponses: { language: { action: "decline" } } }, -32602);
  await call("tools/call", { name, arguments: {}, inputResponses }, -32602);
  await call("tools/call", { name, arguments: {}, requestState: retry.requestState }, -32602);
  await call("tools/list", { inputResponses }, -32602);
  await call("prompts/get", { ...review, inputResponses: [] }, -32602);
  await call("prompts/get", { ...review, requestState: null }, -32602);
  await call("prompts/get", { name: ref.name }, -32602);
  await call("prompts/get", { name: ref.name, arguments: { language: "bad" } }, -32602);
  await call("prompts/get", { name: "missing" }, -32602);
  const templates = await call("resources/templates/list");
  assert.ok(templates.resourceTemplates.some(t => t.uriTemplate === uri));
  const resources = await call("resources/list");
  assert.ok(resources.resources.every(r => !r.uri.startsWith("test://")));
  assert.ok(templates.resourceTemplates.every(t => !t.uriTemplate.startsWith("test://")));
  assert.ok(resources.resources.some(r => r.uri === resourceUri && r.mimeType === mimeType));
  const checklist = await call("resources/read", { uri: "leio://review/rust" });
  assert.equal(checklist.contents[0].text, prompt.messages[0].content.text);
  const missing = await call("resources/read", { uri: "leio://unknown/missing" }, -32602);
  assert.equal(missing.data.uri, "leio://unknown/missing");
  for (const method of ["tools/list", "prompts/list", "resources/list", "resources/templates/list"]) {
    await call(method, { cursor: "not-issued" }, -32602);
  }
  for (const state of [{ inputResponses: {} }, { requestState: "unissued" }]) {
    await call("resources/read", { uri: "leio://review/rust", ...state }, -32602);
  }
  const complete = "completion/complete";
  const argument = { name: "framework", value: "fla" };
  const result = await call(complete, { ref, argument, context: { arguments: { language: "python" } } });
  assert.deepEqual(result.completion, { values: ["flask"], total: 1, hasMore: false });
  const rust = await call(complete, { ref, argument, context: { arguments: { language: "rust" } } });
  assert.deepEqual(rust.completion.values, []);
  const resource = await call(complete, {
    ref: { type: "ref/resource", uri }, argument: { name: "language", value: "py" },
  });
  assert.deepEqual(resource.completion.values, ["python"]);
  for (const invalid of [
    { ref }, { ref: { ...ref, name: "missing" }, argument },
    { ref, argument: { name: "path", value: "" } },
    { ref, argument: { name: "language", value: "a".repeat(129) } },
    { ref, argument, context: { arguments: { language: "../private" } } },
  ]) await call(complete, invalid, -32602);
  assert.deepEqual(await call("tools/list"), listing);
}

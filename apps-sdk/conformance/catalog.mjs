// Test primitives named by the official server scenarios. Only the isolated
// loopback runner imports this module. All dispatch is through the LEIO app.
import { ResourceTemplate, completable, fromJsonSchema } from "@modelcontextprotocol/server";
import { z } from "zod";
import { registerRounds } from "./rounds.mjs";
import { registerJobs } from "./jobs.mjs";
import { reportAnalysis } from "../../mcp/cli-process.js";

const text = value => ({ type: "text", text: value });
const message = content => ({ messages: [{ role: "user", content }] });
const image = {
  type: "image", mimeType: "image/png",
  data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
};
const audio = {
  type: "audio", mimeType: "audio/wav",
  data: "UklGRiYAAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YQIAAAAAAA==",
};
const embedded = uri => ({ type: "resource", resource: { uri, mimeType: "text/plain", text: "Review the diff" } });
const strings = { type: "string" };
const addressBook = {
  $schema: "https://json-schema.org/draft/2020-12/schema",
  type: "object", additionalProperties: false,
  $defs: { address: { type: "object", $anchor: "addressDef", properties: { street: strings, city: strings } } },
  properties: {
    name: strings, address: { $ref: "#/$defs/address" },
    contactMethod: { type: "string", enum: ["email", "phone"] }, phone: strings, email: strings,
  },
  allOf: [{ anyOf: [{ required: ["email"] }, { required: ["phone"] }] }],
  if: { required: ["contactMethod"], properties: { contactMethod: { const: "phone" } } },
  then: { required: ["phone"] },
  else: { required: ["email"] },
};

let toolRevision = 0;
let promptRevision = 0;

export function register(server, notify) {
  server.server.registerCapabilities({ tools: { listChanged: true }, prompts: { listChanged: true } });
  function tool(name, run, inputSchema = z.object({})) {
    server.registerTool(name, { description: "Protocol exercise for " + name, inputSchema }, run);
  }
  const note = text("Inspect the changed lines");
  // Every HTTP request gets its own server. Publish an actual catalog change
  // so the subscription and the next list request describe the same update.
  tool("test_trigger_tool_change", () => {
    toolRevision++;
    notify.toolsChanged();
    return { content: [text("Updated tool description")] };
  });
  tool("test_trigger_prompt_change", () => {
    promptRevision++;
    notify.promptsChanged();
    return { content: [text("Updated prompt description")] };
  });
  server.registerTool("test_simple_text", {
    description: "Display review instructions, revision " + toolRevision,
    inputSchema: z.object({}),
  }, () => ({ content: [note] }));
  const resource = embedded("test://example-resource");
  const contents = {
    test_image_content: [image],
    test_audio_content: [audio],
    test_embedded_resource: [resource],
    test_multiple_content_types: [note, image, resource],
  };
  for (const [name, content] of Object.entries(contents)) tool(name, () => ({ content }));
  tool("test_error_handling", () => ({ isError: true, content: [text("Document validation failed")] }));
  tool("test_logging_tool", async (_, { mcpReq }) => {
    await mcpReq.log("info", "Catalog inspected");
    return { content: [note] };
  });
  tool("test_streaming_elicitation", () => ({ content: [note] }));
  tool("test_tool_with_progress", async () => {
    await reportAnalysis();
    return { content: [text("Review completed")] };
  });
  tool("json_schema_2020_12_tool", args => ({ content: [text(JSON.stringify(args))] }), fromJsonSchema(addressBook));
  tool("test_x_mcp_header", ({ region }) => ({ content: [text(region ?? "default")] }), fromJsonSchema({
    type: "object", properties: { region: { type: "string", "x-mcp-header": "Region" }, level: { type: "integer" } },
  }));

  server.registerResource("note", "test://static-text", { mimeType: "text/plain" }, uri => ({
    contents: [{ ...resource.resource, uri: uri.href }],
  }));
  server.registerResource("pixel", "test://static-binary", { mimeType: image.mimeType }, uri => ({
    contents: [{ uri: uri.href, blob: image.data, mimeType: image.mimeType }],
  }));
  server.registerResource("record", new ResourceTemplate("test://template/{id}/data", { list: undefined }),
    { mimeType: "text/plain" }, (uri, { id }) => ({
      contents: [{ uri: uri.href, mimeType: "text/plain", text: "Record " + id }],
    }));
  server.registerPrompt("test_simple_prompt", {
    description: "Review a change, revision " + promptRevision,
  }, () => message(note));
  server.registerPrompt("test_prompt_with_image", { description: "Review a pixel" }, () => message(image));
  server.registerPrompt("test_prompt_with_embedded_resource", {
    description: "Review an embedded note",
    argsSchema: z.object({ resourceUri: z.literal("test://example-resource") }),
  }, ({ resourceUri }) => message(embedded(resourceUri)));
  server.registerPrompt("test_prompt_with_arguments", {
    description: "Combine two terms",
    argsSchema: z.object({
      arg1: completable(z.string(), value => ["test", "testValue1", "review"].filter(s => s.startsWith(value))),
      arg2: z.string(),
    }),
  }, ({ arg1, arg2 }) => message(text([arg1, arg2].join(" "))));
  const interactive = registerRounds(server, tool);
  registerJobs(tool);
  interactive.tools.push("test_tool_with_task");
  return interactive;
}

import { readFileSync } from "node:fs";
import { CLIENT_CAPABILITIES_META_KEY } from "@modelcontextprotocol/server";
import {
  getUiCapability, registerAppResource, RESOURCE_MIME_TYPE, RESOURCE_URI_META_KEY,
} from "@modelcontextprotocol/ext-apps/server";

const appInfo = { name: "leio-code", version: JSON.parse(readFileSync(new URL("package.json", import.meta.url))).version };
const localUri = "ui://leio-code/evidence.html";
const localViews = new Set(["leio_code_context", "leio_code_graph", "leio_code_nav", "leio_code_find", "leio_code_explain"]);

// Both Views are self-contained. Only static assets enter the HTML. Results
// arrive later, via the host, and never become markup or executable code.
export function viewHtml(file) {
  const asset = name => readFileSync(new URL(name, import.meta.url), "utf8");
  return readFileSync(file, "utf8")
    .replace("<!-- leio-app-style -->", () => `<style>${asset("app-view.css")}</style>`)
    .replace("<!-- leio-app-bridge -->", () => `<script>
      const LEIO_VIEW_INFO = ${JSON.stringify(appInfo)};
      ${asset("app-view.js")}
      ${asset("app-results.js")}
    </script>`);
}

export function registerView(server, name, uri, file, title, metadata = {}) {
  const _meta = { ...metadata, ui: { prefersBorder: true, csp: { connectDomains: [], resourceDomains: [] } } };
  registerAppResource(server, name, uri, { title, _meta }, () => ({
    contents: [{ uri, mimeType: RESOURCE_MIME_TYPE, text: viewHtml(file), _meta }],
  }));
}

export function installViews(server, hostedUri) {
  if (!hostedUri) {
    registerView(server, "leio-evidence", localUri, new URL("evidence.html", import.meta.url), "LEIO Code evidence");
  }
  // A modern connection can carry requests from multiple clients. Never
  // mutate the shared tool registry or infer UI support from client names.
  server.server.use("tools/list", async (request, ctx, next) => {
    const result = await next(request, ctx);
    const caps = ctx.mcpReq.envelope?.[CLIENT_CAPABILITIES_META_KEY] ?? server.server.getClientCapabilities();
    const types = getUiCapability(caps)?.mimeTypes;
    if (!Array.isArray(types) || !types.includes(RESOURCE_MIME_TYPE) || !result.tools) return result;
    const resourceUri = hostedUri ?? localUri;
    const tools = result.tools.map(tool => {
      if (hostedUri ? tool._meta?.["openai/outputTemplate"] !== hostedUri : !localViews.has(tool.name)) return tool;
      return { ...tool, _meta: {
        ...tool._meta, ui: { resourceUri, visibility: hostedUri ? ["model", "app"] : ["model"] },
        [RESOURCE_URI_META_KEY]: resourceUri,
      } };
    });
    return { ...result, tools };
  });
}

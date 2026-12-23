// Inline, offline MCP Apps View transport. No remote scripts or network.
// The local evidence view never calls a tool. Only hosted controls opt in.
function createLeioView(render, appInfo, hosted = false) {
  const parent = window.parent;
  const pending = new Map();
  const status = document.getElementById("view-status");
  const version = "2026-01-26";
  const openai = hosted ? window.openai : undefined;
  let output = openai?.toolOutput ?? {};
  let input = openai?.toolInput ?? {};
  let caps;
  let origin;
  let closed = false;
  let observer;
  let seq = 0;
  let active;
  function show(message, error = false) {
    status.textContent = message;
    status.toggleAttribute?.("data-error", error);
  }
  function post(body) {
    if (!closed) parent.postMessage({ jsonrpc: "2.0", ...body }, origin && origin !== "null" ? origin : "*");
  }
  function request(method, params, timeout) {
    return new Promise((resolve, reject) => {
      const id = "leio-" + ++seq;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error("Host request timed out"));
      }, timeout);
      pending.set(id, { resolve, reject, timer, method });
      post({ id, method, params });
    });
  }
  function hostContext(ctx) {
    if (["dark", "light"].includes(ctx?.theme)) document.documentElement.dataset.theme = ctx.theme;
  }
  // A new host result or cancellation supersedes a pending widget action.
  // The legacy bridge has no abort handle, so guard its eventual reply too.
  function cancelCall() {
    active = undefined;
    for (const [id, item] of pending) {
      if (item.method !== "tools/call") continue;
      clearTimeout(item.timer);
      pending.delete(id);
      item.resolve();
    }
  }
  function update(result, fromAction = false) {
    if (closed) return;
    cancelCall();
    const next = result?.structuredContent ?? {};
    const text = result?.content?.find(part => part.type === "text")?.text;
    const summary = next.envelope?.summary || next.summary;
    const hasReport = next.envelope?.entities?.length || next.sections?.length || next.specialist_review;
    const error = text || next.error || summary || "Query failed";
    // Failed in-view actions leave the last result (and form values) usable.
    // Incoming host notifications always replace the previous query. A doctor
    // report can contain useful findings even with isError set.
    if (fromAction && result?.isError && !hasReport && Object.keys(output).length) {
      show(error + "\nShowing the previous result.", true);
      return;
    }
    output = next;
    const message = result?.isError ? (hasReport && summary && text?.startsWith(summary) ? "" : error) :
      Object.keys(output).length ? "" : text || "No results returned.";
    show(message, result?.isError);
    render(output);
    return result;
  }
  function globals(event) {
    if (caps || closed) return;
    const value = event.detail?.globals ?? {};
    hostContext(value);
    if (!("toolOutput" in value || "toolInput" in value)) return;
    cancelCall();
    input = value.toolInput ?? window.openai?.toolInput ?? input;
    output = value.toolOutput ?? window.openai?.toolOutput ?? output;
    show("");
    render(output);
  }
  function close() {
    closed = true;
    cancelCall();
    observer?.disconnect();
    window.removeEventListener("message", receive);
    window.removeEventListener("openai:set_globals", globals);
    for (const { reject, timer } of pending.values()) {
      clearTimeout(timer);
      reject(new Error("View closed"));
    }
    pending.clear();
  }
  function receive(event) {
    const data = event.data;
    if (event.source !== parent || (origin !== undefined && origin !== event.origin) ||
        !data || data.jsonrpc !== "2.0" || closed) return;
    if (!data.method && pending.has(data.id)) {
      const item = pending.get(data.id);
      pending.delete(data.id);
      clearTimeout(item.timer);
      origin = event.origin;
      if (data.error) item.reject(new Error(data.error.message || "Host request failed"));
      else item.resolve(data.result);
      return;
    }
    if (!caps) return;
    const { method, params, id } = data;
    if (method === "ui/resource-teardown" && id !== undefined) {
      post({ id, result: {} });
      close();
    } else if (method === "ui/notifications/tool-input") input = params?.arguments ?? {};
    else if (method === "ui/notifications/tool-result") update(params);
    else if (method === "ui/notifications/host-context-changed") hostContext(params);
    else if (method === "ui/notifications/tool-cancelled") {
      cancelCall();
      show("Query cancelled");
    }
  }
  if (hosted) {
    window.addEventListener("openai:set_globals", globals);
    hostContext(openai);
    if (openai?.toolOutput) show("");
  }
  if (parent !== window) {
    window.addEventListener("message", receive);
    window.addEventListener("pagehide", close, { once: true });
    request("ui/initialize", {
      protocolVersion: version, appInfo, appCapabilities: { availableDisplayModes: ["inline", "fullscreen"] },
    }, 10000).then(result => {
      if (closed || result?.protocolVersion !== version || !result.hostCapabilities) return;
      caps = result.hostCapabilities;
      hostContext(result.hostContext);
      post({ method: "ui/notifications/initialized", params: {} });
      render(output);
      if (typeof ResizeObserver === "function") {
        observer = new ResizeObserver(() => {
          post({ method: "ui/notifications/size-changed", params: { height: document.body.offsetHeight } });
        });
        observer.observe(document.body);
      }
    }).catch(() => {
      if (!closed && !window.openai) show("Use the text result in the conversation.");
    });
  }
  return {
    get toolInput() { return input; },
    get toolOutput() { return output; },
    get canCall() { return hosted && !closed && Boolean(caps ? caps.serverTools : window.openai?.callTool); },
    get canOpen() { return hosted && !closed && Boolean(caps ? caps.openLinks : window.openai?.openExternal); },
    async callTool(name, args) {
      if (!this.canCall) return show("Run this query in the conversation.");
      if (active) return;
      const token = {};
      active = token;
      try {
        show("Running query…");
        const result = caps
          ? await request("tools/call", { name, arguments: args }, 120000)
          : await window.openai.callTool(name, args);
        if (active !== token) return;
        return update(result, true);
      } catch (error) {
        if (active === token) show(error.message, true);
      } finally {
        if (active === token) active = undefined;
      }
    },
    async openExternal(url) {
      if (!hosted || closed || typeof url !== "string" || !URL.canParse(url) ||
          new URL(url).protocol !== "https:") return;
      try {
        if (caps?.openLinks) await request("ui/open-link", { url }, 10000);
        else if (!caps && window.openai?.openExternal) await window.openai.openExternal(url);
        else show("Open the link from the conversation.");
      } catch (error) { if (!closed) show(error.message); }
    },
  };
}

import { randomUUID } from "node:crypto";
import { lstatSync, watch } from "node:fs";
import { basename, dirname, isAbsolute } from "node:path";
import { ProtocolError, ProtocolErrorCode, ResourceTemplate } from "@modelcontextprotocol/server";

// Watch the parent directory so a rename over the original inode still
// produces an invalidation. An unrelated sibling change never emits an event.
export function onFileChange(file, notify) {
  let timer;
  let watcher;
  const stop = () => {
    watcher?.close();
    clearTimeout(timer);
  };
  try {
    watcher = watch(dirname(file), { persistent: false }, (_, name) => {
      if (name && name !== basename(file)) return;
      clearTimeout(timer);
      timer = setTimeout(notify, 120);
      timer.unref();
    });
    watcher.on("error", () => { stop(); notify(); });
  } catch {
    // Reads remain available with zero TTL if the filesystem cannot watch.
    return null;
  }
  return stop;
}

function snapshot(file) {
  try {
    const info = lstatSync(file, { bigint: true });
    if (info.isFile()) return {
      state: "available", bytes: Number(info.size), modifiedNs: String(info.mtimeNs),
      sourceFreshness: "not_checked",
    };
  } catch { /* Missing or inaccessible. Do not reveal the local path. */ }
  return { state: "unavailable" };
}

// Scoped to one local stdio connection. A URI is an opaque handle to an
// index already returned by context. Never resolve a path from an MCP URI.
export function indexResources(server) {
  const entries = new Map();
  const publish = uri => server.server.sendResourceUpdated({ uri }).catch(() => {});
  server.registerResource("index-state", new ResourceTemplate("leio://index/{handle}", {
    list: undefined,
  }), {
    title: "Local index state", mimeType: "application/json",
    description: "Read the index link from a context result. Subscribe to its exact URI for change notifications.",
  }, uri => {
    const entry = entries.get(uri.href);
    if (!entry) throw new ProtocolError(ProtocolErrorCode.InvalidParams, "Unknown index handle", { uri: uri.href });
    return { contents: [{ uri: uri.href, mimeType: "application/json", text: JSON.stringify(snapshot(entry.file)) }] };
  });

  function cancel(id) {
    for (const entry of entries.values()) {
      if (entry.ids.delete(id) && !entry.ids.size) {
        entry.stop?.();
        entry.stop = null;
      }
    }
  }
  return {
    has: uri => entries.has(uri),
    link(result) {
      const index = result.structuredContent?.orientation?.index;
      if (result.isError || index?.state !== "available" ||
          typeof index.path !== "string" || !isAbsolute(index.path)) return result;
      let uri = [...entries].find(([, entry]) => entry.file === index.path)?.[0];
      if (!uri) {
        if (entries.size >= 64) {
          const idle = [...entries].find(([, entry]) => !entry.ids.size);
          if (!idle) return result;
          entries.delete(idle[0]);
        }
        uri = "leio://index/" + randomUUID();
        entries.set(uri, { file: index.path, ids: new Set() });
      }
      return { ...result, content: [...result.content, {
        type: "resource_link", uri, name: "Local index state", mimeType: "application/json",
        description: "Subscribe for index changes, then repeat context to refresh your evidence.",
      }] };
    },
    listen(id, uris) {
      cancel(id);
      for (const uri of uris) {
        const entry = entries.get(uri);
        if (!entry) continue;
        entry.ids.add(id);
        entry.stop ??= onFileChange(entry.file, () => {
          if (entry.ids.size) void publish(uri);
        });
      }
    },
    cancel,
    close() {
      for (const entry of entries.values()) entry.stop?.();
      entries.clear();
    },
  };
}

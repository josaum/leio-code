// Drafts belong to an exact source window. Imported sections are suggestions
// only. A save still requires a fresh source check and a matching wiki heading.
export function documentationQueue({ esc, getRepo, showToast }) {
  const el = (name) => document.getElementById("docs" + name);
  const dialog = el("Editor");
  const list = document.getElementById("fcaUndocList");
  const badge = document.getElementById("fcaUndocBadge");
  const drafts = new Map();
  const imported = new Map();
  const draftKey = (repo, item) => JSON.stringify([repo.root, item.id, item.path, item.line]);
  const heading = (item) => "## `" + item.qual_name + "` · `" + item.path + "`";
  const link = (item) => `[Source](${item.path}#L${item.line})`;
  const compact = matchMedia("(max-width: 760px)");
  const pageSize = 15;
  let queueRepo, queue = [], filtered = [], total = 0, sequence = 0, editor = null;
  let limit = pageSize, visible = pageSize;
  let bookmark = null;
  // Session storage is per tab. Don't persist source excerpts, call graphs or
  // API responses. The original paragraph stays attached to its source hash.
  const storageKey = (repo) => JSON.stringify(["leio.review.v1", repo.root, repo.revision]);
  async function editKey(repo, item, source) {
    const json = JSON.stringify(source);
    if (!globalThis.crypto?.subtle) return JSON.stringify([draftKey(repo, item), json]);
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(json));
    return JSON.stringify([draftKey(repo, item), Array.from(new Uint8Array(digest))]);
  }

  function remember(current) {
    const { item, batch, repo } = current;
    bookmark = { id: item.id, batch };
    if (!globalThis.crypto?.subtle) return;
    try {
      const rows = new Map(queue.map((r) => [r.id, r]));
      const entries = batch.pending.map((id) => {
        const row = rows.get(id);
        const key = draftKey(repo, row);
        return [key, imported.get(key), batch.edits?.[id]];
      });
      const { size, verified, drafts: isDraft } = batch;
      sessionStorage.setItem(storageKey(repo), JSON.stringify({ id: item.id, size, verified, isDraft, entries }));
    } catch {
      // Keep the in-memory bookmark when storage is unavailable or full.
      try { sessionStorage.removeItem(storageKey(repo)); } catch {}
    }
  }

  function forget() {
    bookmark = null;
    el("Bookmark").hidden = true;
    try { sessionStorage.removeItem(storageKey(queueRepo)); } catch {}
  }

  function readBookmark(repo) {
    try {
      const saved = JSON.parse(sessionStorage.getItem(storageKey(repo)));
      if (Array.isArray(saved?.entries) && saved.entries.length <= 500) return saved;
    } catch {}
    return null;
  }

  function restore(saved) {
    const { size, verified, isDraft, entries } = saved;
    if (!Number.isInteger(size) || !Number.isInteger(verified) || size > 500 ||
        verified < 0 || size < entries.length + verified) return;
    const rows = new Map(queue.map((r) => [draftKey(queueRepo, r), r.id]));
    const pending = [], edits = Object.create(null);
    for (const entry of entries) {
      if (!Array.isArray(entry)) continue;
      const [key, suggestion, edit] = entry;
      const id = rows.get(key);
      if (!id || pending.includes(id)) continue;
      pending.push(id);
      if (typeof suggestion === "string" && suggestion.length <= 1200) imported.set(key, suggestion);
      if (typeof edit?.text === "string" && edit.text.length <= 1200 && typeof edit.key === "string") {
        edits[id] = edit;
      }
    }
    if (pending.length) {
      bookmark = {id: saved.id, batch: {pending, size, verified, drafts: !!isDraft, edits}};
    } else forget();
  }

  function showBookmark() {
    el("Bookmark").hidden = true;
    if (!bookmark || dialog.open) return;
    const { batch } = bookmark;
    const ids = new Set(queue.map((r) => r.id));
    batch.pending = batch.pending.filter((id) => ids.has(id));
    if (!batch.pending.length) return forget();
    if (!ids.has(bookmark.id) || !batch.pending.includes(bookmark.id)) bookmark.id = batch.pending[0];
    const row = queue.find((r) => r.id === bookmark.id);
    el("ResumeTitle").textContent = row.qual_name;
    el("ResumeMeta").textContent = `${batch.verified} of ${batch.size} verified · ${batch.pending.length} left in this review`;
    el("Bookmark").hidden = false;
  }

  el("Shortcut").textContent = /Mac/.test(navigator.platform) ? "⌘ ↵" : "Ctrl ↵";

  async function api(path, repo, options) {
    const url = new URL(path, location.href);
    url.searchParams.set("repo", repo.slug);
    const res = await fetch(url, options);
    const data = await res.json();
    if (!res.ok || data.error) throw new Error(data.error || "Could not reach the repository.");
    return data;
  }

  function reset() {
    ++sequence;
    editor = null;
    if (dialog.open) dialog.close();
    queueRepo = bookmark = null;
    el("Bookmark").hidden = true;
    queue = filtered = [];
    total = 0;
    limit = visible = pageSize;
    list.replaceChildren();
    badge.textContent = "…";
    el("Filter").value = el("Status").textContent = "";
    el("Start").disabled = el("Import").disabled = el("Check").disabled = el("Filter").disabled = true;
  }

  const hasDraft = (item) => imported.has(draftKey(queueRepo, item));
  function render() {
    const term = el("Filter").value.trim().toLowerCase();
    filtered = term ? queue.filter((item) =>
      [item.qual_name, item.module, item.path].some((v) => v.toLowerCase().includes(term))) : [...queue];
    if (imported.size) filtered.sort((a, b) => Number(hasDraft(b)) - Number(hasDraft(a)));
    const count = term ? filtered.length : total;
    const shown = filtered.slice(0, visible);
    const draftCount = filtered.filter(hasDraft).length;
    const peak = Math.max(1, ...shown.map((r) => r.fan_in));
    badge.textContent = total;
    badge.className = "badge " + (total ? "badge-warn" : "badge-ok");
    el("Start").disabled = !shown.length;
    el("Import").disabled = !total;
    el("Filter").disabled = !total && !term;
    el("StartText").textContent = draftCount ? `Review drafts (${draftCount})` : "Start review";
    el("Status").textContent = term && total > queue.length
      ? `${count} matches in the first ${queue.length} symbols`
      : `Showing ${shown.length} of ${count}${term ? " matches" : " symbols"}`;
    list.innerHTML = shown.map((u, i) => `
      <div class="docs-row">
        <button type="button" data-open-symbol="${esc(u.id)}" title="Inspect ${esc(u.qual_name)} · ${esc(u.path)}:${u.line}" class="docs-symbol">
          <span class="list-item-title">${esc(u.qual_name)}</span>
          <span class="list-item-sub"><span class="doc-directory">${esc(u.path.slice(0, u.path.lastIndexOf("/") + 1))}</span>${esc(u.path.split("/").pop())}:${u.line}</span>
        </button>
        <span class="docs-count"><span class="doc-bar" aria-hidden="true"><i style="width:${100 * u.fan_in / peak}%"></i></span>
          <span>${u.fan_in} callers</span></span>
        <button type="button" class="doc-action ${hasDraft(u) ? "has-draft" : ""}" data-document="${i}"
          aria-label="${hasDraft(u) ? "Review" : "Document"} ${esc(u.qual_name)}">${hasDraft(u) ? "Review" : "Document"}</button>
      </div>`).join("");
    if (!shown.length) {
      list.innerHTML = term ? '<div class="doc-empty">No matching symbols. <button type="button" class="doc-text-btn" data-clear>Clear filter</button></div>'
        : '<div class="doc-empty">All eligible symbols have a matching wiki heading.</div>';
    } else if (shown.length < count && shown.length < 500) {
      list.insertAdjacentHTML("beforeend", '<button class="doc-text-btn" type="button" data-more>Show more</button>');
    }
  }

  async function load(check = false) {
    const repo = getRepo();
    if (!repo) return;
    const request = ++sequence;
    const saved = !queueRepo || queueRepo.root !== repo.root ? readBookmark(repo) : null;
    if (saved) limit = 500;
    el("Check").disabled = true;
    if (check) el("Status").textContent = "Checking…";
    try {
      const data = await api(`/api/fca/insights?limit=${limit}${check ? "&check=1" : ""}`, repo);
      if (request !== sequence || repo.root !== getRepo()?.root) return;
      if (repo.slug !== data.repo) throw new Error("Repository changed. Reload the page.");
      queueRepo = repo;
      queue = data.undocumented_hotspots;
      total = data.undocumented_total;
      if (saved) restore(saved);
      render();
      showBookmark();
      return data;
    } catch (err) {
      if (request === sequence) el("Status").textContent = err.message;
    } finally {
      if (request === sequence) el("Check").disabled = false;
    }
  }

  function message(text, ok = false) {
    el("Message").textContent = text;
    el("Message").classList.toggle("success", ok);
  }

  function problem(text) {
    if (/[\x00-\x1f\x7f<>]/.test(text) || /^[#>~`*+\-]/.test(text)) return "Use one paragraph without headings or HTML.";
    if (Array.from(text).length < 8) return "At least 8 characters";
    return "";
  }

  function controls() {
    const busy = !!editor.busy;
    const ready = !!editor.key && !busy;
    const text = el("Summary").value.trim();
    const issue = problem(text);
    const left = editor.batch.pending.length;
    el("Close").disabled = busy;
    el("Jump").disabled = busy || left < 2;
    el("Summary").disabled = !ready;
    el("Prev").disabled = el("Next").disabled = busy || left < 2;
    el("Save").disabled = !ready || !!issue || editor.saved;
    el("Copy").disabled = !ready;
    el("Inspect").disabled = busy;
    el("Preview").disabled = !ready;
    el("SaveText").textContent = busy ? "Saving…" : left > 1 ? "Save & next" : "Save & finish";
    el("Validation").textContent = issue;
    el("Validation").classList.toggle("invalid", !!issue && !!text);
    el("Chars").textContent = `${el("Summary").value.length} / 1200`;
    el("Summary").setAttribute("aria-invalid", String(!!issue && !!text));
  }

  // Render the fixed heading, one paragraph and source link as text. No
  // HTML, images or remote links from a draft can execute in the preview.
  function preview(enabled) {
    el("Write").setAttribute("aria-pressed", String(!enabled));
    el("Preview").setAttribute("aria-pressed", String(enabled));
    el("Form").hidden = enabled;
    el("Rendered").hidden = !enabled;
    if (!enabled) return;
    const { item } = editor;
    const body = el("Summary").value.trim();
    el("Rendered").innerHTML = `<h3>${esc(item.qual_name)}</h3><div class="mono">${esc(item.path)}</div>
      <p>${body ? esc(body).replace(/`([^`]+)`/g, "<code>$1</code>") : "Write a description to preview it here."}</p>
      <span>Source · line ${item.line}</span>`;
  }

  function start(item, items = filtered.slice(0, visible)) {
    if (!item) return;
    const selected = hasDraft(item) ? items.filter(hasDraft) : items;
    const pending = selected.map((row) => row.id);
    open(item, { pending, size: pending.length, verified: 0, drafts: hasDraft(item) });
  }

  function move(delta) {
    const { item, batch } = editor;
    const ids = batch.pending;
    const id = ids[(ids.indexOf(item.id) + delta + ids.length) % ids.length];
    open(queue.find((r) => r.id === id), batch);
  }

  function setProgress(batch) {
    const unit = batch.drafts ? "draft" : "symbol";
    el("Position").textContent = `${batch.verified} of ${batch.size} ${unit}${batch.size === 1 ? "" : "s"} verified`;
    el("Meter").max = batch.size;
    el("Meter").value = batch.verified;
  }

  async function open(item, batch, notice = "") {
    const repo = queueRepo;
    if (!item || !repo || repo.root !== getRepo()?.root) {
      showToast("Repository changed. Recheck the wiki before editing.", "warn");
      return;
    }
    const current = editor = { repo, item, batch, saved: false };
    dialog.classList.remove("complete");
    el("Finished").hidden = el("Done").hidden = true;
    el("Title").textContent = item.qual_name;
    el("Progress").textContent = `${repo.slug} / ${item.module}`;
    setProgress(batch);
    const choices = new Map(queue.map((row) => [row.id, row]));
    el("Jump").replaceChildren(...batch.pending.map((id) => {
      const row = choices.get(id);
      return new Option(`${row.qual_name}  ·  ${row.path}:${row.line}`, id, false, id === item.id);
    }));
    el("Path").textContent = `${item.path}:${item.line}`;
    el("CallerCount").textContent = `${item.fan_in} callers`;
    el("Uses").open = !compact.matches;
    el("Callers").replaceChildren();
    el("Summary").value = el("Origin").textContent = "";
    el("Code").textContent = "Loading source…";
    message(notice, true);
    preview(false);
    controls();
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    try {
      const data = await api("/api/symbol?id=" + encodeURIComponent(item.id), repo);
      if (editor !== current) return;
      const { symbol, source, callers } = data;
      if (symbol.id !== item.id || symbol.line !== item.line || symbol.path !== item.path || !source?.lines?.length) {
        throw new Error("Source unavailable. Refresh the index before documenting this symbol.");
      }
      const code = el("Code");
      code.innerHTML = source.lines.map((line) =>
        `<span class="${line.num === item.line ? "definition" : ""}"><i>${line.num}</i>${esc(line.text)}</span>`).join("");
      const definition = code.querySelector(".definition");
      const line = source.lines.find((row) => row.num === item.line)?.text;
      if (!definition || !line?.split(/[^\p{L}\p{N}_$]+/u).includes(symbol.name)) {
        throw new Error("The source no longer matches the index. Refresh the code graph and reopen this symbol.");
      }
      code.scrollTop = Math.max(0, definition.offsetTop - definition.offsetHeight);
      code.scrollLeft = 0;
      el("Callers").innerHTML = callers.slice(0, 3).map((c) =>
        `<li title="${esc(c.path)}:${c.line}"><span>${esc(c.qual_name)}</span><small>${esc(c.path.split("/").pop())}:${c.line}</small></li>`).join("");
      current.source = source;
      const key = await editKey(repo, item, source);
      if (current !== editor) return;
      current.key = key;
      const edit = batch.edits?.[item.id];
      if (edit?.key === key) drafts.set(key, edit.text);
      const lines = source.lines.filter((l) => l.num < item.line).map((l) => l.text.trim());
      while (lines.at(-1)?.startsWith("#[")) lines.pop();
      const comments = [];
      while (/^\/\/\/\s/.test(lines.at(-1))) comments.unshift(lines.pop().slice(4));
      const suggestion = imported.get(draftKey(repo, item));
      el("Summary").value = drafts.get(current.key) ?? suggestion ?? comments.join(" ").slice(0, 1200);
      el("Origin").textContent = drafts.has(current.key) ? "Edited in this tab" : suggestion ? "Imported draft" : comments.length ? "Source comment" : "";
      if (edit && edit.key !== key) {
        message("Source changed. Your previous edit was not applied. Check the current definition.");
      }
      remember(current);
      controls();
      if (!compact.matches) el("Summary").focus({ preventScroll: true });
    } catch (err) {
      if (editor !== current) return;
      el("Code").textContent = "Source unavailable";
      message(err.message);
    }
  }

  function close() {
    editor = null;
    dialog.close();
    showBookmark();
    if (document.activeElement === document.body) el(bookmark ? "Resume" : "Start").focus({ preventScroll: true });
  }

  function finish(batch, note) {
    forget();
    dialog.classList.add("complete");
    el("Finished").hidden = el("Done").hidden = false;
    el("Close").disabled = false;
    el("Result").textContent = `${batch.verified} verified in SYMBOLS.md. ${total} remaining in ${queueRepo.slug}.`;
    el("Title").textContent = "SYMBOLS.md";
    el("Progress").textContent = queueRepo.slug;
    message(note, true);
    setProgress(batch);
    editor = null;
    el("Done").focus();
  }

  async function save() {
    const current = editor;
    if (!current?.key || current.busy || current.saved || el("Save").disabled) return;
    const { item, repo, source, key, batch } = current;
    const summary = el("Summary").value.trim();
    const index = batch.pending.indexOf(item.id);
    current.busy = true;
    controls();
    message("Checking the source…", true);
    try {
      const result = await api("/api/fca/document", repo, {
        method: "POST",
        headers: { "Content-Type": "application/json", "X-Leio-Editor": "documentation" },
        body: JSON.stringify({ repo: repo.slug, root: repo.root, id: item.id, source, summary }),
      });
      if (editor !== current) return;
      current.saved = true;
      if (!result.verified || result.id !== item.id || result.repo !== repo.slug) {
        throw new Error("Saved. Check the wiki for the new heading before continuing.");
      }
      drafts.delete(key);
      imported.delete(draftKey(repo, item));
      const data = await load();
      if (editor !== current) return;
      if (!data) throw new Error("Saved. Recheck the wiki to reload the queue.");
      batch.verified++;
      const remaining = new Set(queue.map((r) => r.id));
      batch.pending = batch.pending.filter((id) => id !== item.id && remaining.has(id));
      const note = `Verified ${item.qual_name} in SYMBOLS.md`;
      if (!batch.pending.length) return finish(batch, note);
      const next = batch.pending[index] ?? batch.pending[0];
      await open(queue.find((r) => r.id === next), batch, note);
    } catch (err) {
      if (editor !== current) return;
      current.busy = false;
      if (err instanceof TypeError) current.saved = true;
      controls();
      message(err instanceof TypeError ? "Connection lost. Recheck the wiki before retrying." : err.message);
    }
  }

  dialog.onkeydown = (ev) => {
    ev.stopPropagation();
    if ((ev.ctrlKey || ev.metaKey) && ev.key === "Enter" && !el("Save").disabled) {
      ev.preventDefault();
      if (!ev.repeat && !ev.isComposing) save();
    }
  };
  el("Summary").oninput = () => {
    if (!editor?.key) return;
    const text = el("Summary").value;
    drafts.set(editor.key, text);
    editor.batch.edits ??= Object.create(null);
    editor.batch.edits[editor.item.id] = { key: editor.key, text };
    remember(editor);
    el("Origin").textContent = "Edited in this tab";
    controls();
  };
  // Files never leave the browser. Only a matching heading and source line
  // can prefill a paragraph. Existing edits take precedence over imports.
  el("Import").onclick = () => el("File").click();
  el("File").onchange = async (event) => {
    const repo = queueRepo;
    const file = event.target.files[0];
    event.target.value = "";
    if (!file || !repo) return;
    try {
      if (file.size > 512 * 1024) throw new Error("Use a Markdown file under 512 KB.");
      const text = await file.text();
      if (queueRepo !== repo || dialog.open) return;
      const sections = new Map();
      for (const block of text.replaceAll("\r\n", "\n").split(/^## /m).slice(1)) {
        const [title, body, source, ...rest] = block.trim().split(/\n{2,}/);
        if (!body || body.includes("\n") || body.length > 1200 || rest.length) continue;
        sections.set("## " + title + "\n" + source, body);
      }
      if (total > queue.length && limit < 500) {
        limit = 500;
        if (!(await load()) || repo !== queueRepo || dialog.open) return;
      }
      const matches = queue.filter((item) => {
        const summary = sections.get(heading(item) + "\n" + link(item));
        if (summary) imported.set(draftKey(repo, item), summary);
        return !!summary;
      });
      if (!matches.length) throw new Error("No matching sections. Use the heading and source link from Copy Markdown.");
      el("Filter").value = "";
      visible = Math.max(pageSize, matches.length);
      render();
      list.scrollTop = 0;
      const pending = matches.map((row) => row.id);
      const unmatched = sections.size - matches.length;
      const hint = unmatched > 0 ? `${unmatched} unmatched. Check names and source lines.` : "Review before saving.";
      open(matches[0], { pending, size: pending.length, drafts: true, verified: 0 },
        `Loaded ${matches.length} matching draft${matches.length === 1 ? "" : "s"}. ${hint}`);
    } catch (err) {
      if (queueRepo === repo) el("Status").textContent = err.message;
    }
  };
  el("Check").onclick = async () => {
    if (await load(true)) showToast(`Checked the wiki. ${total} remaining.`);
  };
  function filterQueue() {
    visible = pageSize;
    list.scrollTop = 0;
    render();
    if (el("Filter").value && queue.length < total && limit < 500) {
      limit = 500;
      load();
    }
  }
  el("Filter").oninput = filterQueue;
  el("Filter").onkeydown = (ev) => {
    if (ev.key === "Enter" && !ev.isComposing) {
      ev.preventDefault();
      el("Start").click();
    }
  };
  list.onclick = (ev) => {
    const doc = ev.target.closest("[data-document]");
    if (doc) start(filtered[Number(doc.dataset.document)]);
    if (ev.target.closest("[data-clear]")) {
      el("Filter").value = "";
      filterQueue();
      el("Filter").focus();
    }
    if (ev.target.closest("[data-more]")) {
      visible += pageSize;
      if (visible > limit) {
        limit = Math.min(visible, 500);
        load();
      } else render();
    }
  };
  el("Resume").onclick = () => {
    if (!bookmark) return;
    open(queue.find((r) => r.id === bookmark.id), bookmark.batch, "Review resumed in this tab.");
  };
  el("Dismiss").onclick = forget;
  el("Jump").onchange = (event) => {
    if (editor && !editor.busy) open(queue.find((r) => r.id === event.target.value), editor.batch);
  };
  el("Write").onclick = () => { preview(false); el("Summary").focus(); };
  el("Preview").onclick = () => preview(true);
  el("Start").onclick = () => start(filtered[0]);
  el("Next").onclick = () => move(1);
  el("Prev").onclick = () => move(-1);
  el("Close").onclick = el("Done").onclick = close;
  dialog.oncancel = (ev) => {
    ev.preventDefault();
    if (!editor?.busy) close();
  };
  el("Inspect").onclick = () => {
    el("Inspect").dataset.openSymbol = editor.item.id;
    close();
  };
  el("Save").onclick = save;
  el("Copy").onclick = async () => {
    const current = editor;
    try {
      await navigator.clipboard.writeText([heading(current.item), el("Summary").value.trim(), link(current.item)].join("\n\n") + "\n");
      if (editor === current) message("Copied. Paste into a wiki page, then recheck.", true);
    } catch {
      if (editor === current) message("Clipboard unavailable. Select the Markdown to copy it.");
    }
  };
  return { load, reset };
}

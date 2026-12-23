// Shared, offline renderer for local evidence and the hosted widget.
// Repository strings are always text nodes, including paths and snippets.
const LeioResults = (() => {
  const list = value => Array.isArray(value) ? value : [];
  const text = value => typeof value === "string" ? value.trim() : "";
  const count = (n, noun) => n + " " + noun + (n === 1 ? "" : "s");

  function el(tag, className, ...children) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    for (const item of children) {
      if (item != null && item !== false) node.append(item);
    }
    return node;
  }

  function icon(name) {
    const paths = {
      branch: "M6 8v8m0-3c0-3 12 0 12-5M3 5a3 3 0 1 0 6 0 3 3 0 1 0-6 0M3 19a3 3 0 1 0 6 0 3 3 0 1 0-6 0M15 5a3 3 0 1 0 6 0 3 3 0 1 0-6 0",
      file: "M5 2h9l5 5v15H5zM14 2v6h5M9 13h6M9 17h4",
      code: "m7 7-5 5 5 5m10-10 5 5-5 5M14 4l-4 16",
      search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6",
      check: "m4 12 5 5L20 6",
      warning: "M12 3 2 21h20zM12 10v4m0 3v.2",
    };
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    const path = document.createElementNS(svg.namespaceURI, "path");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    path.setAttribute("d", paths[name]);
    svg.append(path);
    return svg;
  }

  function disclosure(label, body, meta, open = false) {
    const summary = el("summary", "", label, meta && el("span", "meta", meta));
    const details = el("details", "", summary, body);
    details.open = open;
    return details;
  }

  function facts(entries) {
    const pairs = entries.filter(([, value]) => text(value) || Number.isFinite(value));
    return pairs.length ? el("dl", "", ...pairs.flatMap(([key, value]) => [
      el("dt", "", key), el("dd", "", value),
    ])) : null;
  }

  function bullets(items) {
    const lines = list(items).map(text).filter(Boolean);
    return lines.length ? el("ul", "", ...lines.map(line => el("li", "", line))) : null;
  }

  function evidence(envelope) {
    const entities = list(envelope?.entities);
    const files = list(entities[0]?.files_to_read);
    const anchors = new Map();
    const rows = [];
    for (const item of files.length ? files : [...entities, ...list(envelope?.evidence)]) {
      if (!item || item.kind === "artifact") continue;
      const path = text(item.path) || text(item.file);
      const line = item.line ?? item.start_line ?? item.source?.line_start;
      const name = text(item.qual_name) || text(item.name) || text(item.doctor) ||
        text(item.import) || text(item.symbol).replace(/^urn:.*/, "");
      if (!path && !name) continue;
      // The graph returns both named entities and evidence anchors. A line
      // may define several symbols, but a bare anchor adds no second result.
      if (!anchors.has(path)) anchors.set(path, new Map());
      const byLine = anchors.get(path);
      const names = byLine.get(line);
      if (names && (!name || names.has(name))) continue;
      if (names) names.add(name);
      else byLine.set(line, new Set([name]));
      rows.push({ item, name, path, line });
    }
    if (rows.some(row => row.item.doctor)) {
      rows.sort((a, b) => (b.item.warning_count || 0) - (a.item.warning_count || 0));
    }
    const meta = envelope?.meta;
    const omitted = files.length ? entities[0].omitted_files :
      meta?.truncated && meta.total > meta.returned ? meta.total - meta.returned : 0;
    const file = entities[0]?.kind === "symbols-in" && text(entities[0].resolved_file?.path);
    const sharedPath = file && rows.length && rows.every(row => row.path === file && row.name) ? file : "";
    return { rows, files: files.length > 0, omitted: omitted || 0, sharedPath };
  }

  function sourceWindow(source, pattern) {
    // Preserve leading whitespace, empty lines and the final newline. The
    // gutter is generated in CSS so selecting code never copies line numbers.
    const lines = source.text.match(/[^\n]*\n|[^\n]+$/g) ?? [];
    const raw = el("pre", "source");
    raw.tabIndex = 0;
    raw.setAttribute("aria-label", "Source code");
    const digits = String(source.line_start + lines.length - 1).length;
    raw.style.setProperty("--gutter", Math.max(3, digits) + 2 + "ch");
    for (const [offset, value] of lines.entries()) {
      const number = source.line_start + offset;
      const line = el("span", number === source.definition_line ? "definition" : "", marked(value, pattern));
      line.dataset.line = number;
      raw.append(line);
    }
    // Browser selections omit a terminal newline at a block boundary.
    if (source.text.endsWith("\n")) raw.append(el("br"));
    const wrap = el("button", "", "Wrap lines");
    wrap.type = "button";
    wrap.setAttribute("aria-pressed", "true");
    wrap.onclick = () => {
      const off = raw.classList.toggle("nowrap");
      wrap.setAttribute("aria-pressed", String(!off));
    };
    const select = el("button", "", "Select code");
    select.type = "button";
    select.onclick = () => {
      raw.focus({ preventScroll: true });
      window.getSelection()?.selectAllChildren(raw);
    };
    const label = source.definition_line ? "Definition · L" + source.definition_line : "Source";
    return el("div", "source-view", el("div", "source-tools", el("small", "", label), wrap, select), raw,
      source.window_truncated && el("small", "continued", "File continues beyond this excerpt."));
  }

  function marked(value, pattern) {
    const match = pattern && pattern.exec(value);
    return match ? el("span", "", value.slice(0, match.index), el("mark", "", match[0]),
      value.slice(match.index + match[0].length)) : value;
  }

  // A break after the namespace keeps a long qualified name readable on
  // narrow screens. A wbr leaves the copied text intact.
  function labelPart(value, split) {
    return split > 0 && split <= value.length ?
      el("span", "", value.slice(0, split), el("wbr"), value.slice(split)) : value;
  }

  function updatePart(part, value, split) {
    const wrapped = split > 0 && split <= value.length;
    if (wrapped !== (part.localName === "span")) {
      part.replaceWith(labelPart(value, split));
    } else if (wrapped) {
      const prefix = value.slice(0, split);
      const suffix = value.slice(split);
      if (part.firstChild.data !== prefix) part.firstChild.data = prefix;
      if (part.lastChild.data !== suffix) part.lastChild.data = suffix;
    } else if (part.data !== value) part.data = value;
  }

  function highlight(node, value, match, split) {
    if (!match) {
      if (split != null) {
        node.replaceChildren(value.slice(0, split), split ? el("wbr") : "", el("strong", "", value.slice(split)));
      } else if (node.firstElementChild || !node.firstChild) node.textContent = value;
      return;
    }
    const start = match.index;
    const end = start + match[0].length;
    // Matched labels have a prefix, a mark and a suffix, including empty
    // text nodes at the edges. A location match uses just one mark.
    const mark = node.firstChild?.nextSibling;
    if (mark?.localName === "mark") {
      updatePart(node.firstChild, value.slice(0, start), split);
      updatePart(mark.firstChild, match[0], split - start);
      updatePart(node.lastChild, value.slice(end), split - end);
    } else {
      node.replaceChildren(labelPart(value.slice(0, start), split),
        el("mark", "", labelPart(match[0], split - start)), labelPart(value.slice(end), split - end));
    }
  }

  function evidenceRow({ item, path, line, name }, first, sharedPath, pattern) {
    const warning = item.warning_count > 0;
    const glyph = item.doctor ? (warning ? "warning" : "check") : name ? "code" : "file";
    const number = sharedPath && line ? el("span", "line") : null;
    const title = el("span");
    const label = el("span", "anchor", number ?? icon(glyph), title);
    const location = path + (line ? ":" + line : "");
    const split = name ? (name.includes("::") ? name.lastIndexOf("::") + 2 : 0) : path.lastIndexOf("/") + 1;
    function highlightLabel(query) {
      const match = query && query.exec(name || location);
      const byLocation = name && line && query && !match && query.test(name + ":" + line);
      if (byLocation) {
        title.replaceChildren(el("mark", "", labelPart(name, split)));
        number?.replaceChildren(el("mark", "", "L" + line));
      } else {
        highlight(title, name || location, match, split);
        if (number) highlight(number, "L" + line, query && query.exec("L" + line));
      }
    }
    highlightLabel(pattern);
    if (name && path && !sharedPath) title.append(el("small", "", marked(location, pattern)));
    if (warning) label.classList.add("warning");
    const symbols = list(item.symbols).filter(s => text(s?.name));
    const detail = el("div", "evidence");
    let preview;
    for (const [heading, group] of [["", symbols], ["Calls", list(item.callees)], ["Called by", list(item.callers)]]) {
      if (!group.length) continue;
      if (heading) detail.append(el("small", "", heading));
      for (const symbol of group) {
        if (!text(symbol?.name)) continue;
        const file = symbol.path && symbol.path !== path ? symbol.path : "";
        const position = [file, symbol.line && "L" + symbol.line].filter(Boolean).join(" ");
        const row = el("div", "symbol", el("code", "", marked(symbol.name, pattern)),
          el("small", "", marked(position, pattern)));
        detail.append(row);
        if (pattern && !preview && row.querySelector("mark")) preview = row;
      }
    }
    if (preview) {
      const copy = preview.cloneNode(true);
      copy.classList.add("preview");
      title.append(copy);
    }
    if (item.source?.text && typeof item.source.text === "string" && Number.isInteger(item.source.line_start)) {
      detail.append(sourceWindow(item.source, pattern));
    } else {
      const source = text(item.source?.text) || text(item.source_excerpt) || text(item.snippet) ||
        text(item.signature) || text(item.source?.signature);
      if (source) {
        const snippet = el("pre", "", marked(source, pattern));
        snippet.tabIndex = 0;
        detail.append(snippet);
      }
    }
    const notes = [item.summary, item.detail, item.note, ...list(item.reasons)].map(text).filter(Boolean);
    if (notes.length) detail.append(el("ul", "", ...notes.map(note => el("li", "", marked(note, pattern)))));
    const language = { javascript: "JavaScript", typescript: "TypeScript", rust: "Rust", python: "Python" };
    const meta = item.doctor && Number.isFinite(item.warning_count) ? count(item.warning_count, "warning") :
      symbols.length ? count(symbols.length, "symbol") : text(item.kind) || language[item.language] || text(item.language);
    if (detail.childElementCount) return { node: disclosure(label, detail, meta, first) };
    return { node: el("div", "plain", label, el("span", "meta", meta)), highlightLabel: sharedPath && highlightLabel };
  }

  // Keep search independent of the DOM. A match must stay inside a single
  // field, even if a file name and a line number are rendered side by side.
  function searchFields({ path, line, name, item }, sharedPath) {
    const fields = [name, sharedPath ? "" : path, item.kind, item.language, item.summary, item.note, item.detail,
      item.source?.text, item.source_excerpt, item.snippet, item.signature, item.source?.signature,
      ...list(item.reasons)];
    if (line) {
      fields.push("L" + line);
      if (!sharedPath) fields.push(path + ":" + line);
      if (name) fields.push(name + ":" + line);
    }
    for (const group of [item.symbols, item.callees, item.callers]) {
      for (const symbol of list(group)) {
        if (!symbol?.name) continue;
        fields.push(symbol.name, symbol.path);
        if (symbol.line) fields.push("L" + symbol.line);
      }
    }
    // Search inputs are single-line. A newline separates adjacent fields
    // without testing a regular expression for each individual label.
    return fields.filter(value => typeof value === "string" && value.length).join("\n");
  }

  function literalPattern(term) {
    return term && new RegExp(term.replace(/[.*+?^$()|[\]{}\\]/g, "\\$&"), "iu");
  }

  // Filtering starts from the whole response, never from the visible page.
  function resultIndex(rows, sharedPath) {
    let fields;
    return term => {
      const needle = term.trim();
      if (!needle) return { pattern: null, hits: rows };
      const pattern = literalPattern(needle);
      fields ??= rows.map(row => searchFields(row, sharedPath));
      const exact = [];
      const matches = [];
      const lower = needle.toLowerCase();
      for (let i = 0; i < rows.length; i++) {
        if (!pattern.test(fields[i])) continue;
        const row = rows[i];
        if (sharedPath && row.name.toLowerCase() === lower) exact.push(row);
        else matches.push(row);
      }
      return { pattern, hits: exact.length ? exact.concat(matches) : matches };
    };
  }

  const pageSize = 8;
  function pageRange(total, page, expanded) {
    const pages = total > 20 ? Math.ceil(total / pageSize) : 1;
    const current = Math.max(0, Math.min(page, pages - 1));
    const collapsible = pages === 1 && total > 10;
    const start = current * pageSize;
    const end = pages === 1 && (!collapsible || expanded) ? total : Math.min(total, start + pageSize);
    return { start, end, pages, current, collapsible };
  }

  // Each response owns its position. Changing the query starts a fresh
  // filtered list, while clearing it resumes the original list.
  function resultPager() {
    let original;
    return (total, filtered, page, expanded) => {
      page ??= filtered ? 0 : original?.current ?? 0;
      expanded ??= filtered ? total <= 20 : original?.expanded ?? false;
      const range = pageRange(total, page, expanded);
      if (!filtered) original = { ...range, expanded };
      let back = "";
      if (filtered && original?.current) back = "Back to " + (original.start + 1) + "–" + original.end;
      else if (filtered && original?.expanded) back = "Back to all " + original.end;
      return { ...range, expanded, back };
    };
  }

  function fileList({ rows, omitted, files, sharedPath }) {
    const filter = el("input");
    filter.id = "filter";
    filter.type = "search";
    filter.autocomplete = "off";
    filter.placeholder = files ? "Filter files and symbols" : sharedPath ? "Filter symbols" : "Filter results";
    filter.setAttribute("aria-label", filter.placeholder);
    const output = el("output");
    output.id = "count";
    output.setAttribute("for", filter.id);
    const container = el("div", "results");
    container.id = "rows";
    if (sharedPath) {
      const digits = rows.reduce((width, row) => Math.max(width, String(row.line ?? "").length), 3);
      container.style.setProperty("--line-width", digits + 1 + "ch");
    }
    const clear = el("button", "clear", "Clear filter");
    const empty = el("div", "empty", "No matches in this result.", clear);
    const backLabel = el("span");
    const shortcut = el("kbd", "", "Esc");
    shortcut.setAttribute("aria-hidden", "true");
    const back = el("button", "back", backLabel, shortcut);
    const more = el("button", "more");
    const prev = el("button", "", "Previous");
    const next = el("button", "", "Next");
    const jump = el("select");
    jump.setAttribute("aria-label", "Jump to results");
    const pager = el("nav", "pager", prev, jump, next);
    pager.setAttribute("aria-label", "Result pages");
    for (const control of [filter, clear, back, more, prev, next, jump]) control.setAttribute("aria-controls", container.id);
    filter.setAttribute("aria-description", "Down arrow moves to results. Escape clears the filter and returns to the previous list.");
    container.setAttribute("role", "group");
    container.setAttribute("aria-label", "Results");
    container.setAttribute("aria-description", "Use arrow keys to move, Home or End to jump and Escape to return to the filter.");

    const noun = files ? "file" : sharedPath ? "symbol" : "result";
    const search = resultIndex(rows, sharedPath);
    const paginate = resultPager();
    const open = new Set([rows[0]]);
    let hits, pattern, query;
    let visible = [];
    let range;
    let menuTotal = 0;

    function showPage(page, expand) {
      // Preserve native disclosures without retaining off-screen DOM trees.
      for (const { row, node } of visible) {
        if (node.open) open.add(row);
        else open.delete(row);
      }
      range = paginate(hits.length, Boolean(pattern), page, expand);
      const pageRows = hits.slice(range.start, range.end);
      // As a name is typed, the same symbols often stay on the page.
      // Only plain single-file symbols have no other highlighted content.
      if (pageRows.length && pageRows.length === visible.length &&
          visible.every((entry, i) => entry.highlightLabel && entry.row === pageRows[i])) {
        for (const entry of visible) entry.highlightLabel(pattern);
      } else {
        visible = pageRows.map((row, i) => {
          const entry = evidenceRow(row, open.has(row), sharedPath, pattern);
          const target = entry.node.querySelector("summary") || entry.node;
          if (target === entry.node && rows.length > 1) target.tabIndex = i === 0 ? 0 : -1;
          return { ...entry, row, target };
        });
        container.replaceChildren(...visible.map(entry => entry.node));
        if (!hits.length) container.append(empty);
      }
      back.hidden = !range.back;
      clear.hidden = !back.hidden;
      if (backLabel.textContent !== range.back) backLabel.textContent = range.back;
      more.hidden = !range.collapsible;
      if (!more.hidden) {
        more.textContent = range.expanded ? "Show fewer" : "Show " + (hits.length - pageSize) + " more";
        more.setAttribute("aria-expanded", String(range.expanded));
      }
      pager.hidden = range.pages === 1;
      if (!pager.hidden) {
        // A hidden pager can keep its options. Reuse them when the filter
        // clears or another query has the same number of results.
        if (hits.length !== menuTotal) {
          menuTotal = hits.length;
          const options = [];
          for (let i = 0; i < menuTotal; i += pageSize) {
            options.push(el("option", "", (i + 1) + "–" + Math.min(menuTotal, i + pageSize) + " of " + menuTotal));
          }
          jump.replaceChildren(...options);
        }
        prev.disabled = range.current === 0;
        next.disabled = range.current + 1 === range.pages;
        jump.selectedIndex = range.current;
      }
    }

    function refresh() {
      const term = filter.value.trim();
      if (term === query) return;
      query = term;
      ({ hits, pattern } = search(term));
      const label = pattern ? hits.length + " of " + rows.length : count(rows.length, noun);
      if (output.textContent !== label) output.textContent = label;
      showPage();
    }

    function focusRow(index) {
      if (!hits.length) return;
      index = Math.max(0, Math.min(index, hits.length - 1));
      if (index < range.start || index >= range.end) {
        showPage(Math.floor(index / pageSize), range.collapsible);
      }
      visible[index - range.start].target.focus();
    }

    function clearFilter() {
      filter.value = "";
      refresh();
      filter.focus();
    }
    clear.onclick = back.onclick = clearFilter;
    more.onclick = event => {
      showPage(0, !range.expanded);
      if (event.detail === 0) focusRow(range.expanded ? pageSize : 0);
    };
    prev.onclick = () => focusRow(range.start - pageSize);
    next.onclick = () => focusRow(range.end);
    jump.onchange = () => focusRow(jump.selectedIndex * pageSize);
    filter.oninput = refresh;
    filter.onkeydown = event => {
      if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      if (event.key === "Escape" && filter.value) {
        event.preventDefault();
        clearFilter();
      } else if (event.key === "ArrowDown" && hits.length) {
        event.preventDefault();
        focusRow(range.start);
      }
    };
    container.onkeydown = event => {
      // Leave source scrolling, text selection and native Enter/Space alone.
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
      const local = visible.findIndex(entry => entry.target === event.target);
      if (local < 0) return;
      const current = range.start + local;
      const keys = { ArrowDown: current + 1, ArrowUp: current - 1, Home: 0, End: hits.length - 1,
        PageUp: current - pageSize, PageDown: current + pageSize };
      if (event.key === "Escape" && rows.length > 1) filter.focus();
      else if (Object.hasOwn(keys, event.key)) focusRow(keys[event.key]);
      else return;
      event.preventDefault();
    };
    refresh();
    return el("section", "", rows.length > 1 && el("div", "toolbar",
      el("div", "search", icon("search"), filter), output), back, container, more, pager,
      omitted > 0 && el("p", "muted", "Filter covers " + rows.length + " of " + count(omitted + rows.length, noun) + "."));
  }

  function headingFor(data, sharedPath) {
    const { kind, meta, entities, summary } = data.envelope ?? {};
    const entity = list(entities)[0];
    if (entity?.task) return entity.task;
    if (sharedPath) return "Symbols in " + sharedPath;
    if (kind === "doctor_all" && Number.isInteger(meta?.warning_count) && Number.isInteger(meta.doctor_count)) {
      return count(meta.warning_count, "warning") + " across " + count(meta.doctor_count, "check");
    }
    if (kind === "nav" && meta?.action === "goto" && entity?.source?.line_end) {
      return "Source lines " + entity.source.line_start + "–" + entity.source.line_end;
    }
    if (kind === "explain" && Number.isInteger(meta?.definition_count)) {
      return ["definition", "caller", "callee"].filter(key => Number.isInteger(meta[key + "_count"]))
        .map(key => count(meta[key + "_count"], key)).join(" · ");
    }
    if (kind === "capabilities" && meta?.workspace_profile) return "Workspace profile · " + meta.workspace_profile;
    if (kind === "find") {
      const match = text(summary).match(/^found (\d+) (.+) matches for `(.+)`$/);
      if (match) return match[1] + " " + match[2] + (match[1] === "1" ? " match" : " matches") + " for " + match[3];
    }
    return data.summary || summary || data.envelope_summary?.summary ||
      (data.sections?.length ? "Repository status" : "Repository evidence");
  }

  function render(data) {
    const envelope = data.envelope ?? {};
    const entity = list(envelope.entities)[0];
    const repo = (data.repo_url || data.repo_root || "").split(/[/\\]/).filter(Boolean).at(-1)?.replace(/\.git$/, "");
    const family = envelope.kind === "doctor_all" ? "Checks" : text(data.tool_family || envelope.kind).replaceAll("_", " ");
    const evidenceSet = evidence(envelope);
    const main = document.getElementById("results");
    main.replaceChildren(el("header", "", icon("branch"), el("b", "", "LEIO Code"),
      repo && el("span", "repo", repo), family && el("span", "family", family)));
    if (!Object.keys(data).length) return main;
    const heading = el("h1", "", headingFor(data, evidenceSet.sharedPath));
    heading.tabIndex = -1;
    main.append(heading);
    if (evidenceSet.rows.length) main.append(fileList(evidenceSet));
    const tests = list(entity?.tests_to_run).filter(test => text(test?.command));
    if (tests.length) main.append(disclosure("Suggested checks", el("div", "checks",
      ...tests.map(test => el("div", "", el("code", "", test.command), el("small", "", test.reason)))), tests.length));
    const notes = bullets([...new Set([...list(envelope.warnings), ...list(data.warnings), ...list(entity?.risk_notes), data.limitation])]);
    if (notes) main.append(disclosure("Notes and limitations", notes));
    return main;
  }

  return { el, list, disclosure, facts, bullets, render, evidence, resultIndex, pageRange, resultPager };
})();

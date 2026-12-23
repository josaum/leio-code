# LEIO Code technical guide

[Product overview](../README.md) · [Install](install-stdio.md)

## First run

Start with an explicit repository root.

```bash
leio-code init --repo /path/to/your-repo
leio-code status --repo /path/to/your-repo
leio-code find symbol MyType --repo /path/to/your-repo
leio-code context "fix the payment validation flow" --repo /path/to/your-repo
leio-code graph callers-of validate_amount --repo /path/to/your-repo
leio-code doctor all --repo /path/to/your-repo
```

`init` writes a commented `.leio-code/config.toml`, builds the index, and
prints the profile it detected. Default profile is `generic`: symbols, env
vars, Redis keys, API routes, docker services, binaries, spawn/HTTP edges.

Pass `--repo` on every command (or `cd` there and use `--repo .`).

## Which command

| You want | Use |
| --- | --- |
| Exact ownership of a symbol, env var, Redis key, route | `find` |
| A ranked working set for a natural-language task | `context` |
| Inspect the local model, embed a query or file, or predict unlinked neighbors | `encoder` |
| What a name *means* in this tree (bindings, callers, secrets redacted) | `explain` |
| Contract / wiring drift | `doctor` |
| Callers, callees, imports, dead code | `graph` |
| Walk files, headings, lattice; pin an IRI | `nav` (`explain` = SPARQL proof) |
| Local wiki + formal graph | `knowledge compile\|status\|explain\|sparql` |
| Formal context, code graph, Arrow nodes, hypergraph | `export` |
| Complete text and optional declaration ranges as Arrow batches | [`ingest`](#stream-local-text) |
| Snapshot: profile, facets, packages, session | `status` / `capabilities` |

Start an agent task with `leio_code_context(task, repo_root)`: it returns ranked
files, provider/binary identity, index coverage limitations and exact-file next
calls. Use `status` for health, `capabilities` for supported kinds, `find` for a
name, `graph` for topology, and `doctor` for drift. A known exact file can go
directly to graph; repeating the startup sequence before each edit is unnecessary.

Agent routing: [skills/leio-code/SKILL.md](../skills/leio-code/SKILL.md).
Positioning: [docs/POSITIONING.md](../docs/POSITIONING.md).

## Stream local text

`ingest` reads the exact directory or regular file passed to `--repo`. It
works outside Git. It runs locally without an index, model, network call or
event journal. Raw content stays on the requested output channel. Treat
the stream as sensitive source data.

```bash
leio-code --repo . ingest --output /tmp/project.arrows
leio-code --repo src ingest --symbols --output /tmp/source.arrows
leio-code --repo docs ingest --batch-rows 256 --chunk-bytes 16384 |
  python -c 'import sys, pyarrow.ipc as ipc
for batch in ipc.open_stream(sys.stdin.buffer):
    print(batch.num_rows)'
```

Both output modes produce a **stream**. Use `pyarrow.ipc.open_stream` or
`arrow_ipc::reader::StreamReader`. The CLI writes a JSON summary to stderr.
`--output` publishes a new file only after the writer finishes and refuses
to overwrite an existing path. Rust consumers can pass a synchronous
`RecordBatch` callback to `leio_code::ingest::stream`. Slow readers apply
backpressure, and a consumer error stops the walk.

```python
import pyarrow.ipc as ipc

with ipc.open_stream("/tmp/project.arrows") as batches:
    for batch in batches:
        print(batch.num_rows, batch.column("status").to_pylist()[:3])
```

### Scope and formats

Every regular file in scope is eligible, including hidden files, Markdown,
plain text, configuration, unknown extensions and extensionless files.
The default walk honors ignore rules, `include_roots` and `exclude_dirs`.
`--all` includes ignored and generated directories, which can be large.
The walk skips symlinks, linked worktrees and internal directories such
as `.git` and `.leio-code`. Known credential names such as `.env*` and
some leading private key headers are protected. These checks cannot
guarantee removal of secrets from arbitrary files.

- UTF-8 text is streamed through EOF with its original line endings and
  UTF-8 BOM intact. UTF-16LE and UTF-16BE with a BOM are decoded to UTF-8.
  Decoded NUL marks binary data. Malformed encodings are reported.
- File signatures and container members select the pinned `parsers-rs`
  readers for text-layer PDF, DOCX, PPTX, XLS/XLSX/XLSB, MIME messages
  and Outlook MSG. They project document text such as paragraphs, speaker
  notes, cells and formulas. A reader can materialize one document in
  memory. Document text is an extraction and can lose layout or glyphs.
  There is no OCR, attachment recursion or password prompt.
- Gzip and ordinary ZIP members stream through the text decoder without
  writing member files. There is no recursive archive expansion.
  `--document-mib` defaults to 128 MiB for document input and archive
  expansion. A ZIP may have up to 65,536 entries. Oversize inputs receive
  a terminal status. These budgets do not restrict plain text length.

### Reading the rows

Rows are contiguous per source. `path` is relative to the root, `folder`
holds its parent, and `member` names a ZIP entry or is empty. `format`
records the decoder. `language` is a hint from the name or content.
`chunk_index` starts at zero. `byte_start` and `byte_end` are half-open
byte offsets into the emitted UTF-8 text, including for decoded documents.

| `status` | Consumer action |
| --- | --- |
| `chunk` | Append `text` in order. Keep the source provisional. |
| `symbol` | Read `symbol_name`, `symbol_kind` and the declaration range. The text field is empty. |
| `ok` | Append this last `text` and commit the source. An empty file has one empty `ok` row. |
| Any other status or missing terminal | Discard provisional rows for that source. Inspect the terminal status and summary. |

A completed stream can contain individual failures. Check `errors`,
`skipped` and `statuses` as well as the process exit code. `files` counts
input paths. A ZIP can produce multiple terminal rows. `text_bytes`
counts bytes emitted, including provisional chunks. The default limits
are 1,024 rows, 1 MiB of combined UTF-8 column data per batch and 64 KiB
of text per row. Arrow offsets, fixed-width fields and IPC framing add
overhead. Use `--batch-rows`, `--batch-bytes` and `--chunk-bytes` to
adjust these independently. The payload budget must fit each source path.

`--symbols` runs [fast-code-parsers](../crates/fast-code-parsers/README.md)
on recognized code. It keeps one decoded input up to `--ast-mib` (default
8 MiB) to preserve syntax across chunk boundaries. The terminal
`ast_status` reports a clean tree, error recovery, unsupported syntax,
an input or symbol exceeding the budget, or failure. Text continues
through EOF in each case.

Reproduce the synthetic round-trip check and timed runs after building
the release CLI with `uv run --with pyarrow python scripts/benchmark_ingest.py --repo .`.
The harness verifies a mixed fixture through PyArrow and checks the SHA-256
digest of each completed plain UTF-8 file against the checkout. For emitted
`.py` files up to 8 MiB it compares class and function names and start lines
with Python's standard `ast` parser. It reports reference parse failures
and oversized files separately. It times the
Rust producer separately with a null sink, one warm-up and five measured runs.

## MCP

For local development, install only the `leio-code` stdio connection. The
`leio_code` HTTP Apps SDK is a separate integration surface, not an additional
local prerequisite.

stdio MCP is the host surface (Claude, Cursor, Grok, Codex). Eighteen tools
including `leio_code_nav`. Both stdio and the Apps SDK HTTP server follow
**MCP 2026-07-28** dual-era with **2025-11-25** handshake
([spec](https://modelcontextprotocol.io/specification/2026-07-28),
[LEIO mapping](../docs/MCP-SPEC-2025-11-25.md)): `server/discover`, `resultType`,
`initialize.protocolVersion` (legacy hosts),
`serverInfo` (`title` / `version` / `description` / `websiteUrl` / `icons`),
`instructions`, `capabilities.tools`, tool `title` + `annotations` +
`outputSchema`, `execution.taskSupport: "forbidden"`, structuredContent +
text dual-write, and `isError: true` for tool execution failures.

The wrapper resolves the binary as
`LEIO_CODE_BIN` → `~/.cargo/bin` / PATH (skipping `target/{release,debug}`)
→ walk-up `target/` last.

Project checkout (cwd is this repo):

```json
{
  "mcpServers": {
    "leio-code": {
      "command": "bash",
      "args": ["./scripts/launch-stdio-mcp.sh"],
      "cwd": ".",
      "env": { "LEIO_CODE_BIN": "/Users/you/.cargo/bin/leio-code" }
    }
  }
}
```

Claude / Grok plugin install — the host cwd is usually **not** this repo. `.claude-plugin/plugin.json` launches:

```json
{
  "leio-code": {
    "command": "bash",
    "args": ["${CLAUDE_PLUGIN_ROOT}/scripts/launch-stdio-mcp.sh"]
  }
}
```

A cwd-relative `./scripts/launch-stdio-mcp.sh` from a plugin host fails the handshake (broken pipe). Do not run the hosted HTTP Apps SDK (`leio_code` on `:8181`) and this stdio server in the same session.

Or install this checkout as a Claude Code marketplace:

```bash
claude plugin marketplace add /absolute/path/to/leio-code
claude plugin install leio-code@leio-code
```

HTTP / ChatGPT Apps: [apps-sdk/README.md](../apps-sdk/README.md).
Codex local stdio: [installation guide](../docs/install-stdio.md). `codex/connect.sh` is the optional HTTP bootstrap. Gemini: [GEMINI.md](../GEMINI.md).

## What stays on disk

By default, local index artifacts live in `<repo>/.leio-code/`. Use
`--index-path /writable/directory/index.json` or `LEIO_INDEX_PATH` to keep
the index and its derived model outside the checkout.

| Path | Role |
| --- | --- |
| `index.json` | Symbol / env / Redis / route index |
| `exports/code-encoder-v1/model.bin` | Repository-local context model, sparse postings and file vectors |
| `search.duckdb` | Identifier-aware FTS sidecar |
| `exports/arrow-nodes-v1/nodes.arrow` | Local FCA / adaptive search (Arrow IPC) |
| `exports/arrow-nodes-v1/nodes.search` | Packed mmap sidecar (norms + vectors) |
| `exports/code-graph-v1/` | N-Quads + query cache |
| `exports/formal-context-v1/lattice.json` | Concept lattice + heading functor (v3) |
| `exports/formal-context-v1/induced.ttl` | OWL TBox (`rdfs:subClassOf` = cover) |
| `exports/knowledge-v1/formal.nq` | Formal graph (repo RDF + OWL + wiki cites) |
| `exports/knowledge-v1/formal.json` | Load stats for that graph |
| `nav-session.json` | Shared `nav` cursor (no `LEIO_SESSION`) |
| `sessions/nav-<id>.json` | Per-agent nav cursor |
| `events/events.ndjson` | JSON-LD PROV journal (full path + checkout) |

**No network by default.** Outbound traffic only if you set it:

- `LEIO_CODE_EMBED_URL` / `EMBEDDING_API_URL` — query embeddings. Three endpoint
  forms are detected: direct TEI URLs ending in `/embed`, Google Gemini
  (`generativelanguage.googleapis.com`, needs `LEIO_CODE_EMBED_API_KEY`), and
  other OpenAI-compatible bases (routed to `/v1/embeddings`). Inspected-repo
  `[embed] url` is **not** used on search.
- Apps SDK `repo_url` clone (host allowlist) and the env-gated Vigoros bridge.

Secrets in `explain` are redacted unless `--show-secrets` on a TTY.

### Local code graph encoder

`index` and `context` maintain the [local encoder](research/CODE_ENCODER.md)
automatically. It runs on CPU and uses the local code graph. In a checkout
with at least two supported, nonempty program files, try the following.

```sh
leio-code --json index
leio-code --json encoder inspect
leio-code --json context --limit 5 -- 'resolve imported symbols'
leio-code --json context --limit 8 --read-budget 65536 -- 'resolve imported symbols'
leio-code --json encoder query 'resolve imported symbols'
leio-code --json encoder file src/main.rs
leio-code --json encoder related src/main.rs --limit 5
leio-code --json encoder audit
```

Use paths from your own index. `encoder query` ranks by cosine, while
`context` combines that score with source, path and graph evidence.
`context --codec lexical` omits the cosine. `context --codec off` skips
the encoder for a single query. `LEIO_CONTEXT_CODEC=off` also skips
preparation during indexing.

For a bounded reading session, follow `entities[0].read_plan.files`.
`--read-budget` counts source bytes in inclusive line ranges. `--test-slots 0`
keeps the ranked paths and only allocates ranges. See the
[reading plan contract](CONTEXT_BUNDLE.md#budgeted-reading).

### Configured embedding service model and width

The encoder is described by two values that travel together, in `[embed]` of
`.leio-code/config.toml` (or `LEIO_CODE_EMBED_MODEL` / `LEIO_CODE_EMBED_DIM`,
which win):

```toml
[embed]
url = "http://localhost:8080/embed"
model = "google/embeddinggemma-2"
dim = 768
```

Defaults are `BAAI/bge-m3` / `1024`, the contract every store written before
`dim` existed used, so leaving `[embed]` alone changes nothing. Any width works:
`embeddinggemma-2` is 768 (Matryoshka cuts: 512/256/128), bge-m3 is 1024.

Three rules hold the contract together:

- **Ingest rejects a mismatch.** A response whose width is not `dim` is an
  error on all three endpoint forms, never a stored vector that cannot be
  compared. Gemini requests send `dim` as `outputDimensionality`.
- **Rows carry real provenance.** `embed_model` / `embed_dim` on each row are
  the configured pair that produced it, not a compiled-in default. Rows that
  fell through the graceful-degrade path stay `"none"` / `0`.
- **Search skips incompatible vectors.** Stored vectors of a different width
  than the query vector are not scored; those candidates fall back to on-demand
  embedding or lexical ranking.

Changing `model` or `dim` makes existing stored vectors incomparable. Re-run
`export arrow-nodes` to rebuild them; a store is not migrated in place. Note
that vectors from two *different* models of the same width are not detected
by the width check alone — do not point one store at two encoders.

## Knowledge wiki

Markdown in the repo compiles to a local Arrow wiki — same idea as
`nodes.search`, fully offline.

```bash
leio-code knowledge compile --repo .
leio-code knowledge status --repo .          # wiki + meta.formal
leio-code knowledge explain "hours Alpha" --repo . --json
leio-code knowledge sparql 'SELECT ?s ?h WHERE { ?s :hoursWeekday ?h }' --repo .
leio-code knowledge adaptive "knowledge wiki" --repo .
leio-code export formal-context --repo .
leio-code nav goto "LEIO Code > Knowledge wiki" --repo .
leio-code nav explain --repo .     # same SPARQL proof, pinned to current_iri
leio-code nav related --repo .     # heading parent/siblings + lattice family
leio-code nav align --repo .       # identity + wiki_heading_to_lattice
```

Store: `.leio-code/exports/knowledge-v1/articles.search` (+ `articles.arrow`).
First `text` / `adaptive` call compiles if the store is missing or stale
(source count + max mtime in the sidecar header). Markdown is split into
heading sections (`README.md#Knowledge wiki` is its own hit). Unchanged
files are reused from the previous sidecar. The sidecar carries a packed
inverted index: BM25 over posting candidates, phrase/title boosts, at
most two hits per file, then optional BGE-M3 cosine when
`LEIO_CODE_EMBED_URL` is set. Hits return a match-centered snippet plus
`heading_path` / `line`.

`compile` also writes `formal.nq`. `explain` binds the needle through SPARQL
(or returns `grounded: false`). Adaptive/text stay lexical. `status` reports
wiki counts plus formal triples, prefixes, and cache freshness.

## Concurrent agents

Several CLIs and MCP hosts may hit the same `repo_root` at once. Index, wiki,
`formal.nq`, and lattice rebuilds take `.leio-code/*.lock` and write with
temp+rename. Nav is **not** shared: set `--session` or `LEIO_SESSION` (also
inherited from `CLAUDE_SESSION_ID` / `GROK_SESSION_ID` / …) so each agent
gets `.leio-code/sessions/nav-<id>.json`.

In a monorepo, pin `--repo` to the package you are editing. `status` lists
Cargo/pnpm/npm `workspace_members`. `LEIO_MAX_INDEX_FILES` (default 80000)
caps a whole-tree walk.

For a read-only checkout, set `LEIO_INDEX_PATH` to a writable file such as
`/var/lib/app/leio-code/index.json`. A relative environment value resolves
against the repository root. An explicit `--index-path` takes precedence
and relative CLI paths resolve against the working directory. Both forms
place the index summary, rebuild and session locks, nav sessions, search
sidecar, graph exports and encoder model beside the selected index.
Give each repository its own directory. Use `LEIO_EVENTS_DIR` to move
the event journal or `LEIO_DISABLE_EVENTS=1` to turn it off.

`LEIO_INDEX_TTL_SECS` (default 300) is the freshness window before a lookup
reindexes; set `0` to always rebuild. On-demand concept-lattice induction is
bounded by `LEIO_LATTICE_MAX_ON_DEMAND_OBJECTS` (default 5000) and
`LEIO_LATTICE_MAX_ON_DEMAND_PAIRS` (default 100000); oversized contexts
report the explicit build command instead of hanging.

## Provenance events

Repository-analysis commands append one JSON-LD line to
`.leio-code/events/events.ndjson`. The `conversation` command is the deliberate
exception: it writes no LEIO event journal because its selected transcripts are
private source evidence. Repository events include:
absolute `fullPath`, `file://` `@id`, W3C PROV `used` / `wasGeneratedBy`,
and a `checkout` object (`repoId`, origin, worktree, branch, HEAD, git
common dir) so multi-repo / multi-worktree / multi-branch journals merge
without colliding. `--format jsonld` is the same document on stdout.
`LEIO_EVENTS_DIR` collects `{repoId}/{worktreeHash}-{branch}.ndjson`.
Disable with `LEIO_DISABLE_EVENTS=1`.

## Retrieval

Adaptive / multi-word `find` / `context` prefer the local Arrow export:

1. mmap `nodes.search` when the layout is valid (magic, version, alignment, no overlap)
2. else decode the Arrow IPC stream
3. when an **environment** embed URL is set, use compatible stored vectors as a fast path and bounded on-demand candidate reranking for zero or incompatible vectors (candidate cap: `min(256, max(32, limit * 8))`)
4. lexical/FCA fallback when query embedding is unavailable

On-demand candidate vectors are request-local and are never persisted. An export-time
embed URL may precompute vectors for the whole repository as an optional cache;
without one, `export arrow-nodes` writes the same zero-placeholder vector fields.

Compound path ranking keeps stop words in adjacent pairs (`LEIO Code` →
`leio-code`).

Numbers: [docs/BENCHMARKS.md](../docs/BENCHMARKS.md). Context ranking:
[docs/CONTEXT_BUNDLE.md](../docs/CONTEXT_BUNDLE.md).

## Profiles

`generic` is enough for an arbitrary repo. Facets such as deploy targets,
cartridges, and large doctor suites are opt-in via `.leio-code/config.toml`.

This repository sets `workspace_profile = "leio-code"`. Profile labels do not
add or remove doctors: `doctor_names_for_profile` returns the generic registry
in `src/doctors/mod.rs`, and `doctor_names_for_root` adds the doctors declared
in `.leio-code/native-doctors.json` (`self-contract`, `leio-release-coherence`).
Ask `leio-code capabilities --repo .` for the live list. Do not hard-code it.

## Develop

```bash
cargo test --lib
node --test mcp/resolve-binary.test.js mcp/export-paths.test.js mcp/watch-state.test.js
leio-code doctor self-contract --repo .
```

`make verify` runs the focused crate + JS + start-local checks.
`make package-plugin` builds the Codex/plugin tarball via
`scripts/package_codex_plugin.py`.

## Harness

`leio-harness` lives in this repo (`crates/leio-harness`). It indexes
worktrees in-process through the `leio-code` library, then runs agent lanes
(leases, worktrees, Arrow Flight bus, GEPA). Lane branches integrate onto an
`integration/<id>` branch where the objective runs on the *integrated* tree —
never on isolated lanes — and an improvement gate fast-forwards into the
target only when the integrated outcome beats the baseline (fail-closed on
conflict, regression, or collapse). Design:
[docs/harness/AGENT-FABRIC.md](../docs/harness/AGENT-FABRIC.md).

```bash
leio-harness bus serve --bind 127.0.0.1:8815
leio-harness integrate --repo . --worktree-root wt --target main --branch agents/a --objective-arg ./objective.sh
leio-harness gate --repo . --worktree-root wt --target main --baseline main --branch agents/a --objective-arg ./objective.sh --output-dir runs --promote
leio-harness day --spec day.json
```


## Docs

| Doc | What |
| --- | --- |
| [docs/POSITIONING.md](../docs/POSITIONING.md) | Why this exists |
| [skills/leio-code/SKILL.md](../skills/leio-code/SKILL.md) | Agent first-pass and tool routing |
| [docs/AGENT-ROUTING.md](../docs/AGENT-ROUTING.md) | Pointer to the skill |
| [docs/CONTEXT_BUNDLE.md](../docs/CONTEXT_BUNDLE.md) | How `context` ranks files |
| [docs/BENCHMARKS.md](../docs/BENCHMARKS.md) | Retrieval latency |
| [docs/output-schema.md](../docs/output-schema.md) | JSON / JSON-LD / `--where` |
| [docs/RELEASE-CHECKLIST.md](../docs/RELEASE-CHECKLIST.md) | Cut a release |
| [apps-sdk/README.md](../apps-sdk/README.md) | HTTP MCP / ChatGPT Apps |

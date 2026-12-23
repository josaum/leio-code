# Context bundles (`context` command)

The **`context`** command (and MCP tool `leio_code_context`) builds a **ranked, bounded working set** for a natural-language task: files, symbols, env vars, Redis keys, deploy targets when modeled, plus instruction/memory zones, verification anchors, suggested tests, graph follow-ups, and doctor hints.

This document describes **how files are ranked** and **what agents should read first**.

## CLI

```bash
cd /path/to/leio-code
cargo run -- context "your task description" --repo /path/to/target-repo --limit 8
```

`--limit` caps how many top files/symbols appear in the bundle (clamped internally). Global `--repo` points at the workspace root (same as other subcommands).

## Budgeted reading

```bash
leio-code --json context --read-budget 65536 --limit 8 -- 'resolve imported symbols'
leio-code --json context --read-budget 16384 --limit 8 --test-slots 0 -- 'resolve imported symbols'
```

Use `read_budget` and optionally `test_slots` on `leio_code_context` or
the Apps SDK's `prepare_repository_context`. The server retains its own
repository and index controls. The byte limit is 1 through 131072. It measures
complete source lines, including their line endings. Transport metadata and
tokenization have separate costs. The caller opens the paths and inclusive
line ranges in `entities[0].read_plan.files`. Read the ranges once, in plan
order. `files_to_read` remains the original ranking for comparison. Opening
both lists can exceed the budget.

The default target for tests is one third of the file limit, rounded down
and capped at four. Already ranked tests count toward this target and stay
in place even when they exceed it. A target of zero disables substitutions.
For unrestricted LeJEPA queries with selective terms, the planner considers
tests supported by the query and nearby implementation files. It checks
undirected call or import links, mirrored names, lexical relevance and
learned relation similarity. The O-Laya projection compares sets of
supporting files on a shortlist of at most 32 tests. A suggested test is a
reading lead. Its presence does not establish runtime coverage.

The planner protects the first two files, explicit paths, qualified
definitions, exact source identifier matches and named file stems. A common
bare method name can fill the list. When every source is protected, the
last definition can yield a slot only after four earlier files and only if
at least two earlier files still define each requested name from that file.
The original ranking remains available in `files_to_read`.

The target is an upper bound on test additions. A test competes with the
file it would displace using task terms and graph affinity. With one
test slot or a repeated definition, the test needs a name match plus
competitive lexical support, or a direct counterpart with a graph link.
The `direct_name` flag identifies matching file stems after removing
test conventions and leading underscores. Additional tests require
independent query support. The planner can add one test per implementation.

If the first choices leave room, the planner checks the rest of the
shortlist, including previously rejected candidates. A fallback must
mirror a retained implementation's name or have a call or import link
to it. Its lexical score must reach 0.4 and match or beat any displaced
file. It also needs an exact subject match between a test filename or
declaration and an explicit reference or a word on the first task line.
The comparison ignores ASCII case and underscores. For example,
`DateField` can match `test_date_field`. Only fallback rows include
`support.subject_extent`, the number of distinct test files matching
the rarest such subject (one to four). The usual protections for scarce
slots still apply. The original allowance caps attempts to open extra
test files, including failed reads.

Scoped requests, `--diff`, other codecs and unavailable models use only the
original ranked paths. The selector favors higher ranks and reallocates
spare bytes from short files. Source files use up to two ranges around
matching definitions or concentrations of distinctive task terms.

For a partially read test file, the first explicit `path:line` that fits
the file's share takes priority. Use the exact repository-relative path.
Otherwise the planner can return up to four ranges. It keeps a small
setup excerpt and a final example when possible. The middle excerpts
favor distinct query terms in indexed declarations and their bodies.
On small budgets the setup excerpt requires a matching term. The
planner merges adjacent ranges and keeps whole lines, counting line
endings in the byte total. It retains the ordinary ranges for tests
with less than 1 KiB to spend, more than 65,536 lines, no supported
declarations or no match in the interior. This refinement spends at
most the original file share and leaves later source ranges unchanged.

The plan skips unindexed paths, empty files, environment files, binary or
invalid UTF-8 input, symlinks, metadata drift, files above 2 MiB and reads
past a 16 MiB scan limit. The checks compare size and modification time to
the index. Regenerate the plan after edits. No source text is embedded in
the plan. Ordinary queries omit it and keep the default encoder.

## Read order (agents)

1. **`retrieval_signals`** — whether sparse IDF, intent routes, and optional graph boosts applied; **`reading_order`** explains truncation strategy (top of `files_to_read` is strongest; mitigates “lost in the middle” when the consumer clips context).
2. **`context_zones`** — instructions → memory → anchors → ranked files → graph follow-ups → verification → risks.
3. **`files_to_read`** — each row includes **`score`**, **`reasons`**, **`modified_unix_ms`**, and structured symbol/env/redis snippets.

## Ranking pipeline (files)

Roughly:

| Stage | What it does |
|-------|----------------|
| **Token & IDF** | Task text is tokenized (camelCase split, stopwords dropped). Per-token **smoothed IDF** weights matches so rare terms (few paths/symbols hit) outweigh ubiquitous fragments like shared directory prefixes. |
| **Layers** | Each file gets three additive layers: **path** (path match + segment boost + intent routes + path-side identifier hits), **symbol** (matched definitions + symbol-side identifier hits), **config** (env var + Redis key matches). |
| **Intent routes** | Tasks about tests, code coverage, benchmarks, deployment, UI or authentication boost matching paths at the repository root and inside packages. For implementation tasks, test files use one fusion channel. A matching test filename lets its matching definitions contribute their full weight within that channel. |
| **Identifier needles** | **PascalCase** and **`SCREAMING_SNAKE`** fragments are extracted from the **raw** task string and matched case-sensitively against paths, symbol names, and env names. |
| **Path segments** | Task tokens (length ≥ 3) that equal a directory name or file stem (one extension stripped) get a segment bonus. |
| **RRF** | **Reciprocal Rank Fusion** merges three ranked views (path layer, symbol layer, config layer) with **k ≈ 60** and a fixed scale on top of the lexical sum. **Tied layer scores share the same rank** so identical files tie on RRF and **mtime** breaks ties (newer first). |
| **Graph proximity (optional)** | Import and call neighbors from a current graph break score ties. A missing, unreadable or stale manifest disables graph evidence for ordinary queries. |
| **Source terms** | A distinctive literal identifier or multiple whole terms in a candidate's source can raise its score. Use `--full` to inspect all `reasons` for a file. |

Symbols, env vars, Redis keys, and deploy targets use the **same IDF-weighted lexical scorer** as file rows where applicable.

### How indexed symbols reach a query

LEIO chooses a grammar for each supported language. JavaScript includes
`.js`, `.mjs`, `.jsx` and `.cjs`. TypeScript includes `.ts`, `.mts` and
`.cts`, with a separate grammar for `.tsx`. The indexer and code graph
use a single Tree-sitter cursor per walk, restoring the enclosing scope
when a traversal moves to a sibling. The indexer also has specialized
extractors for SQL, Kotlin, Swift, HTML, CSS and RDF. Swift, HTML and CSS
use Tree-sitter during graph export. Declaration scans keep a running line
count to avoid rescanning the source for every match. Unsupported extensions
do not automatically acquire syntax trees. Recognizing a file does not
make every expression a named declaration.

With a current index, ordinary file ranking uses stored symbols. To see
which evidence located a file, compare the following requests on the
same checkout after indexing.

```sh
LEIO_CONTEXT_ABLATION=path_only leio-code context 'TokenBroker' --limit 5
LEIO_CONTEXT_ABLATION=ast_symbol_only leio-code context 'TokenBroker' --limit 5
leio-code context 'TokenBroker' --limit 5
```

For `files_to_read`, the first control scores paths and path-derived hints.
The second scores indexed symbol names and kinds. Each computes term
rarity from its own evidence and excludes configuration identifiers.
Both controls skip the graph, source reranking, playbook, local nodes and
companion search. Ties still use the indexed modification time and path.
For example, a file named `TokenBroker.rs` containing only `fn idle() {}`
can match the first request. A class named `TokenBroker` in `live.py`
can match the second. The full ranker can combine both with other evidence.
Historical measurements made before the controls were separated are not
directly comparable.

### Default local encoder

Both CLI and local MCP context use `lejepa` by default. Indexing fits the
repository model from source, declarations, paths and typed call and import
edges. Context checks it again and can repair stale or damaged state.
See the [model, limits and paired benchmarks](research/CODE_ENCODER.md).

For an ordinary task the model can surface another file with matching
terms, even if the initial shortlist missed it. Explicit references stay
ahead of indirect evidence. For diff and component-scoped requests, the
encoder only breaks ties within the same score and reference group.

For unrestricted queries with selective source terms, examples, demos,
fixtures and benchmarks receive half their fused score unless the query
asks for supporting material. Explicit paths, definitions and exact source
identifier matches keep their priority. After that adjustment the first two
results stay in place. A lower result can move up when it is the unique
counterpart of a leader in the first 24 candidates. This covers a source
file and a test with the same module name, or a C or C++ source file and
its adjacent header. Both directions must be unambiguous. This step uses
existing candidates and never opens more files or adds a test slot.
Use `--full` to inspect the ranking reasons. A naming convention alone
does not establish test coverage.

For a multiline issue, the opening line can carry the symptom while logs
or reproduction steps dominate the rest of the request. With a limit of
at least five, unrestricted retrieval keeps the first four results from
the full query. It can move the first distinct match among the opening
line's top five into position five. An explicit reference or exact source
identifier there keeps its place. The extra ranking uses the loaded model,
graph and index without opening more source files. It requires a nonempty
body and a first line with at least two searchable terms, selective
postings and at most 512 bytes. Code fences are skipped. The response
reports `selection_policy.codec.opening_line_rank` when a file moves.
Use `--full` for the file's reasons.

Inspect `entities[0].selection_policy.codec`. The status is `applied` when
the model supplied evidence, `no_selective_terms` when the query lacks
useful postings, `bypassed` in isolated controls, or `unavailable` on
failure. A successful load records `cache` as `trained` or `reused`.
`files_with_bonus` counts returned files that received model evidence.
The original ranking remains available when fitting fails.

```sh
leio-code --json context --limit 5 -- 'dispatch billing cache'
leio-code --json context --codec lexical --limit 5 -- 'dispatch billing cache'
leio-code --json context --codec off --limit 5 -- 'dispatch billing cache'
```

`--codec` overrides `LEIO_CONTEXT_CODEC`. The lexical control uses the same
postings and size prior as the default, with the dense similarity removed.

### Optional path and declaration distillation

For a direct comparison, run the following queries on the same index.

```sh
leio-code --json context --codec off --limit 5 -- 'dispatch billing cache'
leio-code --json context --codec b1  --limit 5 -- 'dispatch billing cache'
leio-code --json context --codec b3  --limit 5 -- 'dispatch billing cache'
```

These two older controls fit on a shortlist per request. B1 fits a
static unigram table. B3 adds hashed word pairs and a nonlinear layer.
Both use a spectral teacher fitted in Rust on the current shortlist. The
codecs require no Torch, Python, network connection or pretrained weights.
They persist neither a model nor the request.

The initial ranking selects up to 24 candidates. Each usable file supplies
two views, one from its filename and two enclosing directories and one
from up to 32 indexed declarations. Each view contributes at most 64 terms.
At least three files with distinct, nonempty views are required. Given this
shortlist, the query cannot change the vocabulary or fitted parameters.
The model adds at most 64 points per file before source reranking. A file
needs one query term in the path and a different term in a declaration.
For example, `dispatch_billing.rs` with `fn route_billing_event()` has
support from `dispatch` in its path and `billing` in its declaration.
Repeating `billing` alone cannot qualify it.

These controls skip explicit paths and definitions, component-scoped requests,
diff mode and isolated path or symbol controls. When enabled, inspect
`entities[0].selection_policy.codec`. `requested` records the selected
mode and `files_with_bonus` counts affected candidates before truncation.
A score change need not change which files appear. The individual file's
`reasons` include the mode and points. See the [paired retrieval study](research/RETRIEVAL_REPLAY.md)
for the task results and a separate test with held-out file pairs.

### When source terms contribute

The full, `no_playbook` and `no_olaya` modes check at most 24 ranked
candidates. They use the live checkout, so edits can change the order even
with a reused index. The pass skips diff mode, explicit paths, requests with
a single defining file and tasks handled by component hints. When several
files define the same name, a description can separate them. The pass can
only reorder the initial candidates. Explicit paths and definitions keep
priority over indirect matches.

The first 64 KiB of each file contribute evidence for 2–32 distinct query
terms of 3–64 bytes after filtering common edit verbs and test words.
The query and source agree on punctuation, camelCase and acronym boundaries.
For example, `HTTPServer` matches both `http` and `server`, while `OAuth`,
`IPv6` and `APIs` remain intact. Repetition counts up to 16 times per term, with a logarithmic
weight. At least two distinct terms must match. Files outside the repository,
prefixes containing NUL or malformed UTF-8 and selected data or configuration
formats are skipped. A byte limit that cuts a multibyte character short
preserves the preceding complete characters.

If a source file fails UTF-8 decoding during indexing, LEIO keeps the path,
language, size and modification time. The index command reports the affected
path and extracts no symbols or calls from those bytes. Editing the file
to valid UTF-8 lets the next index update restore those facts. I/O errors
still fail the read.

An explicit call like `decode()` prioritizes its indexed definition. When
no indexed definition or path matches, a query can still name a parameter or
dynamically attached method. For 1–8 identifiers of 5–96 ASCII characters
with underscores or mixed case, LEIO looks for case-sensitive whole names in
the first 128 KiB. If one to four candidates match and at least one does not,
the matching group moves ahead of descriptive matches. This works even on
longer requests. Neither source pass includes excerpts in the response.

### How O-Laya orders evidence

Each file has a set of matched task terms, called its *intent* in formal
concept analysis. Its *extent* consists of candidates containing every term
in that intent. A smaller extent means the combination is more specific.

The distinct intents form a category with one arrow from A to B whenever
A is a subset of B. Each intent includes itself, and inclusions compose.
LEIO projects the mean term weights onto this order by taking the maximum
over all included intents. The projected value cannot decrease along an arrow.
The same holds for O-Laya's extent specificity. Their bounded combination
contributes at most 80 points. The total of local term frequency and this
bonus is capped at 256. This ordering guarantee applies to the categorical
bonus alone. Path, symbol, literal and local frequency evidence remain separate.

`LEIO_CONTEXT_ABLATION=no_olaya` removes the categorical bonus while keeping
the same files, source reads, identifier checks and lexical scores. The
[paired replay](research/RETRIEVAL_REPLAY.md) includes the formula and ablation.
A separate [Rust test](../tests/olaya_retrieval.rs) computes the same bonus by
propagating weights along the cover relation. The shipped Rust CLI runs offline.

## Finding additional coverage work

A named file takes one place in the file limit. For a broad Cargo coverage task, increase `--limit` to explore more partners. After direct matches, LEIO looks for public functions with external callers and no observed direct test call, untested functions used alongside a locally tested peer, and shared test fixtures that allocate a clock-named directory without exclusive creation. Each lead includes its source evidence.

Above the default eight-file limit, spare places can also include files reported by a read-only `rustfmt --check`. LEIO uses this signal when the checkout declares the rustfmt component for a locally installed, numerically pinned Rust release. The probe uses the package edition, respects the existing source scan bounds, and has a five-second total deadline. Source-based retrieval also works when the formatter is unavailable.

## Key JSON fields

| Field | Meaning |
|-------|---------|
| **`selection_policy`** | Strategy name, reranker id string, limits, **`intent_routes_considered`**. |
| **`retrieval_signals`** | **`sparse_idf_weighting`**, **`intent_routes_considered`**, **`identifier_needles_extracted`**, **`graph_cache_loaded`**, optional **`code_graph_refresh_hint`** when no cache, **`signal_stack`** one-line summary of signals. |
| **`files_to_read`** | Ordered strongest-first. Equal scores break on code-graph proximity, then **`modified_unix_ms`** as a freshness cue in display-only tools. |

The CLI JSON envelope's `meta.context_runtime` records the running binary version
and index coverage from the same invocation. Coverage describes the selected
index and includes its path, repository, schema version, and observed languages.

## Enabling graph proximity

Ordinary `context` queries read only the relationship tables they need from the
graph cache. Proximity orders equally scored candidates. To enable it, run
these commands on the same source snapshot.

1. **`cargo run -- index --repo <root>`** (or your usual index refresh).
2. **`cargo run -- export code-graph --repo <root>`** — writes `graph.nq`, `manifest.json`, and **`query-cache.json`** under `.leio-code/exports/code-graph-v1/`.

Bundles still work without a current graph. Check
`retrieval_signals.graph_cache_loaded` and `code_graph_refresh_hint`.
The manifest must match the repository, graph version and indexed source
fingerprint. The query cache must also match the supported schema.
`context --diff` may rebuild missing or stale exports for indexes of up to
1,000 files. The `graph` command can refresh exports independently.

## Related

- Code-graph export layout and query cache: [technical guide § What stays on disk](CLI-GUIDE.md#what-stays-on-disk).
- Agent-oriented overview: [skills/leio-code/SKILL.md](../skills/leio-code/SKILL.md).

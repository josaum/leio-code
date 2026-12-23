# Retrieval before the repository encoder

This replay isolates the changes to discovery, parsing, source ranking
and O-Laya order projection. It compares the original working tree at
`9f7f2e8f9799` with the intermediate executable. SHA-256 prefixes were
`5a15dd821ccd` and `891e0ad3b13b`. The current default adds a separately
measured graph encoder. Use `context --codec off` to study the underlying
retrieval pipeline in a current build.

## How many relevant files did the agent see?

In four repositories held back from the first scoring decisions, the
intermediate build found 49 additional labeled paths in the first five
files. It recovered the entire change for 25 additional tasks.

| Measure across 443 queries | Original | Intermediate |
| --- | ---: | ---: |
| Mean recall at five | 53.42% | 59.03% |
| Changed paths found, out of 837 | 416 | 465 |
| First result was relevant | 201 | 207 |
| At least one relevant result | 313 | 338 |
| Every labeled file present | 164 | 189 |
| Mean reciprocal rank at five | 0.555 | 0.581 |
| Mean recall at eight, separate run | 61.66% | 65.95% |
| Every labeled file in the first eight | 200 | 224 |

Per-task recall improved on 59 queries, tied on 371 and fell on 13.
The paired bootstrap interval for the 5.61 percentage point gain was
+3.20 to +7.92 points. This interval resamples questions within the
observed collection. Four projects give limited evidence about a new
language or a new organization.

With a frozen list, even perfect reordering could reach only 78.67%
recall within the first 24 candidates. Using the entire candidate list
would raise that ceiling to 90.12%. The index contained 85 labeled
paths that never appeared in those candidate lists. That gap motivated
the repository-wide model and sparse postings.

## Source evidence and parser costs

In an untimed follow-up, all 443 full rankings and all 443 rankings
without the projection matched their saved controls exactly. All rows
below retain the same intermediate ranking pipeline outside the bounded
source pass.

| Evidence used by the source pass | Recall at five | Paths found |
| --- | ---: | ---: |
| Neither matcher | 54.95% | 430 |
| Exact identifiers | 55.51% | 435 |
| Whole terms | 58.67% | 460 |
| Whole terms with order projection | 58.65% | 461 |
| Both matchers | 58.97% | 463 |
| Both matchers and order projection | 59.03% | 465 |

Most of the improvement came from matching whole terms in source.
With both matchers enabled, O-Laya changed 82 orders, improved recall
on five questions and lowered it on three. Across all 940 earlier local
queries, it found 10 extra paths. These small differences can reverse on
a different sample. The monotonicity of the projection is a property of
one part of the score.

The parser uses a Tree-sitter grammar selected by language and a cursor
over named nodes. Unsupported languages still need a grammar or a separate
extractor. Swift, Kotlin, SQL, HTML and CSS also have line-oriented
declaration logic in the indexer. JavaScript and TypeScript coverage now
includes `.jsx`, `.cjs`, `.mts` and `.cts`. The Axios archive gained 24
indexed files and 451 declarations. We kept the original labels fixed.

On an Apple M1, one repeat covered 870 source files, 6,736,234 bytes
and 17,111 declarations. All 870 trees parsed without syntax errors.
The parse ran at 7.49 MiB/s. Traversal fell from 266.04 to 196.64 ms
with the iterative cursor. An earlier run measured 4.92 MiB/s and a
23.68% traversal reduction. These figures separate parsing from walking
an existing tree.

| Elapsed time on the four archives | Original | Intermediate |
| --- | ---: | ---: |
| Cold indexing, repeat | 2,031 ms | 1,870 ms |
| Graph export, repeat | 2,904 ms | 2,742 ms |
| Warm CLI context p50 | 64.67 ms | 49.94 ms |
| Warm CLI context p95 | 88.78 ms | 59.58 ms |

The earlier cold index run took 2,808 and 3,033 ms respectively, so
the direction of the cold indexing change depended on the run. The warm
repeat interleaved both binaries twice in reverse order, giving 886
observations per executable. The intermediate build was faster on 436
of the 443 query medians. Wall times include CLI launch on a shared host.

## Cohorts and labels

We built each corpus from the earlier Git archive with no commit
history in the source directory. A question was a later non-merge commit
subject of at least 25 characters. Labels were the paths of one to four
modified source files present at the earlier revision. New, deleted and
renamed paths were excluded. The original suffix set was Rust, Python,
JavaScript, JSX, TypeScript and TSX. The O-Laya archive omitted `models/`.
A subject can mention the answer directly. Only one of the 443 subjects
included a full target basename.

Mean recall gives each question equal weight. The numerator for a
question is the number of distinct labeled paths among the first *k*
files and the denominator is the size of its label set. Counting all
paths together weights large changes more. A useful dependency can be
absent from the labels, and a first hit can still leave a patch unfinished.
These experiments measure file discovery.

| Project | Use | Indexed revision | Last label revision | Files indexed | Queries | Labels |
| --- | --- | --- | --- | ---: | ---: | ---: |
| pytest-dev/pytest | Held out | `aa4c208fc0f1` | `ac98dd5dc430` | 294 | 186 | 351 |
| tokio-rs/axum | Held out | `02f1dd173168` | `6627d33b9446` | 376 | 93 | 139 |
| axios/axios | Held out | `a93b1c90d919` | `c044b62edc4e` | 244 → 268 | 54 | 108 |
| sindresorhus/got | Held out | `6dd7574324d0` | `4167819633e1` | 78 | 110 | 239 |
| python-attrs/attrs | Validation | `19175d91df29` | `48e79a8f89ca` | 68 | 30 | 50 |
| expressjs/express | Validation | `ab022403361c` | `43fca52d28a4` | 159 | 45 | 74 |
| theskumar/python-dotenv | Validation | `e92ab1f18087` | `4fbc6ff07215` | 18 | 88 | 146 |
| BurntSushi/ripgrep | Validation | `3a612f88b805` | `3e85c6c148fd` | 120 | 97 | 141 |
| pallets/click | Development | `8416c6fc6dfd` | `656c391b60c9` | 81 | 185 | 330 |
| LEIO Code | Development | `6189f2b47a66` | `9f7f2e8f9799` | 360 | 13 | 25 |
| O-Laya | Diagnostic | `9a289989ba7d` | `a2ce739d2533` | 159 | 39 | 70 |

The development, validation, held-out and O-Laya rows total 940
queries. They overlap the 443-query comparison. Mean recall rose from
56.15% to 61.91%, the number of paths recovered from 871 to 973 and the
number of complete sets from 384 to 450.

A separate transfer sample added Go, Java, C++ and another Rust
repository. The base is 150 first-parent commits behind the tip, with
up to 100 eligible tasks per repository.

| Repository | Base | Tip | Tasks |
| --- | --- | --- | ---: |
| spf13/cobra | `3dc9761b36e8` | `7e347144575b` | 73 |
| google/gson | `5ce889e2a4b7` | `e44a74aa3147` | 65 |
| serde-rs/json | `f287a3b1a93e` | `fb0e0849a5f3` | 78 |
| fmtlib/fmt | `c4927e6086c2` | `3c181ab82609` | 100 |

On these 316 queries, recall at five rose from 55.56% to 59.99% and
matched paths from 272 to 297 of 540. Thirty queries improved and nine
regressed. The 95% paired interval for the increase was +2.06 to +6.91
points. The warm median went from 51.95 to 38.48 ms.

## Real issue descriptions

We replayed 75 issue descriptions across 12 projects in
[SWE-bench Verified](https://huggingface.co/datasets/princeton-nlp/SWE-bench_Verified)
at dataset revision `c104f840cc67`. Each checkout used the exact base
commit. File labels came from the preimages in the fix and test patches,
which stayed outside indexing and scoring. The archived results contain
issue IDs, query hashes, archive hashes, timings and paths.

The original cold index failed on 15 snapshots containing a non-UTF-8
file. The intermediate index handled all 75, recording metadata for
those files. None was a target. On one shared snapshot SQL declarations
changed from variables to modules. We checked the individual records
and kept an independent original index for that case.

Using the repaired index where needed to compare ranking alone, the
original and intermediate executables reached 46.11% and 50.11% fix-file
recall at five. At eight they reached 53.22% and 55.89%. The 95% paired
interval for the change at five was −1.33 to +9.33 points. The sample
does not resolve an improvement on issue descriptions by itself. Test
recall at eight stayed at 16.78% across 73 issues with test labels.
The later encoder study separates the 60 clean cold starts from all 75.

## Shortlist distillation

On the 443 queries, fitting a B1 student on the shortlist yielded 59.41%
recall at five. B3 yielded 59.63% versus 59.03% without a fit. Both
paired intervals included zero. On the 316 transfer tasks both controls
scored 59.84%, slightly below 59.99% without them. These optional per-query
controls differ from the persistent graph model and its two student types.

## What comes from the two papers

Dionisio Chiuratto Agourakis, *When Does Platonic Alignment Emerge?* and
*Platonic Ontology Alignment Without Torch*, both v2 working papers dated
21 December 2026, motivate two testable choices.

* Two observations need an anchor. Here a path and the declared names
  belong to the **same file**. A control cyclically moves every declaration
  to a different path during the fit. It preserves the vocabulary and word
  counts. This tests what the actual pairing contributes.
* A static token table and a small nonlinear head can approximate a
  multi-view target. This adaptation learns on a few local files. The
  papers' network weights, ontology labels, accuracy and throughput cannot be inferred from this experiment.

The CLI fits in Rust with `nalgebra`. It loads no weights and makes no
network requests for the fit. Python runs the replay and computes summaries.
The JCube numerical reference uses `rust/src/platonic.rs` at
`058e328d498e`. The extent rule follows O-Laya at `a2ce739d2533`.

### Where the category enters

Order the observed term sets by inclusion, one arrow for each inclusion.
This thin category has identity arrows and composition by transitivity.
The order is dual to concept order in formal concept analysis. For each
nonempty intent `A` the extent counts candidates containing all terms of
`A`. The source pass reads at most 24 prefixes and keeps only intents with
at least two distinct hits in the first 64 KiB. A separate literal name
check can extend each read to 128 KiB. The projection uses the matched
terms from the shorter prefix.

```text
w(f) = 16 × sum(bit_length(min(16, occurrences))) over matched terms
m(A) = max { w(f) / |intent(f)|  for nonempty intent(f) contained in A }
s(A) = |A| / query_term_count × (1.25 if extent(A) = 1 else extent(A)^−0.35)
bonus(A) = round((m(A) + 64 × s(A)) / 2)
added(f) = min(256, w(f) + bonus(intent(f)))
```

The maximum is the least monotone majorant of mean evidence per matched
term. An inclusion can only add elements to the maximum, and any monotone
upper bound must cover each of them. Coverage rises and extent cannot
increase along the same arrow. Only the bonus has this monotonicity
guarantee. An individual file retains its own term frequencies and the
other retrieval signals. Empty intents get zero. The density uses the
uncapped sum, with the 256-point cap applied once at the end.

The Rust integration test propagates scores over immediate inclusions,
then compares 288 CLI scores across eight generated contexts, 144 files
and 150 strict inclusions. Turning off the bonus preserves source reads,
identifier matching and local term scores.

### How the codecs fit

1. Start with the top 24 candidates. Pair the file stem and two enclosing
   directories with a uniform stride through at most 32 indexed declaration
   names. Keep at most 64 terms per view. Require at least three usable
   files. Sort by path to make numerical ties deterministic.
2. Form the Hellinger TF-IDF Gram matrix. Each view's features are its
   similarities to the file centroids. Center and whiten those features,
   flooring covariance eigenvalues at the larger of `1e-8` or 1% of the
   largest eigenvalue. Solve the paired cross-view eigensystem. Keep
   at most 12 positive axes and never split a tied group at the cutoff.
   Pivoted Cholesky on the target Gram matrix fixes the coordinate frame
   for the nonlinear layer.
3. **B1** fits a unigram ridge table. With observations `X`, targets `Y`
   and `K = XXᵀ`, the prediction is `xXᵀ(K + 2I)⁻¹Y`. This dual form uses
   a factorization with at most 48 rows. **B3** adds 32,768 hashed bigram
   buckets and concatenates the ridge prediction with 32 fixed GELU
   features. A second ridge fit uses penalty 10. Subtracting the output
   at zero evidence removes a constant direction from cosine scoring.
4. The question influences the shortlist. For a fixed shortlist, query
   terms cannot change the fit, vocabulary or document frequencies.
   Unseen query terms contribute to the norm and interrupt bigrams. Each
   bonus requires a path hit and a **different** declaration hit.
   Positive cosine against the sum of the two encoded views can add up
   to 64 points. Explicit references, scoped requests and diffs are
   protected. A degenerate fit contributes nothing.

The numerical check compares the teacher Gram matrix with a separate
JCube eigensolver, then checks the linear and nonlinear predictions
through the JCube Rust Arrow interface. For 3, 6, 11 and 24 files, the
largest absolute teacher Gram difference was below `1.4e-9` and the
largest absolute final cosine difference was below `3.1e-5`. The release
CLI also repeated active fits with an empty executable search path and
left the warm fixture unchanged.

The monotone extension also has an adjunction. Write `i` for inclusion
of monotone score vectors into all score vectors, ordered pointwise.
For every monotone `b`, the maximum-over-subsets operation `L` satisfies
`L(a) ≤ b` exactly when `a ≤ i(b)`. Each set is its own subset, and
monotonicity of `b` bounds every term of the maximum. This also shows
that a second projection leaves the first result unchanged.

## Replaying a comparison

Use [retrieval_history.py](../../scripts/retrieval_history.py) on a
separate clone to produce the task file. Extract the base tree to an
empty directory. Set `TREE` to the extracted directory, `TASKS` to that
JSON file and `BIN` to the executable under test.

```sh
LEIO_CONTEXT_CODEC=off "$BIN" --repo "$TREE" index
"$BIN" --repo "$TREE" export code-graph
python3 scripts/evaluate_retrieval.py --binary "$BIN" --repo "$TREE" \
  --tasks "$TASKS" --output /tmp/ordinary.json --limit 5 --codec off
python3 scripts/evaluate_retrieval.py --binary "$BIN" --repo "$TREE" \
  --tasks "$TASKS" --output /tmp/shortlist.json --limit 5 --codec b3
cargo test --locked --test olaya_retrieval
```

The [evaluator](../../scripts/evaluate_retrieval.py) verifies repeated
orders and records timings and input fingerprints. A replay with another
executable or source snapshot is a new experiment. The archived metrics
refer to the two executable digests at the top of this document.

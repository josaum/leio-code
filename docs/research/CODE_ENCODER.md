# Local code graph encoder

The default `context` command uses a model fitted to the current repository.
It answers two different questions. Which files help with this request?
Which unlinked files resemble a given file in the code graph? The CLI and
the local stdio MCP use the same Rust implementation. Training and queries
run on CPU, with no Torch runtime, network model, or downloaded weights.

## Check a result

Run these examples from the LEIO Code root. For another repository, replace
`src/main.rs` with a relative path in that index.

```sh
leio-code --json index
leio-code --json encoder inspect
leio-code --json context --limit 5 -- 'resolve imported symbols'
leio-code --json context --limit 5 --codec lexical -- 'resolve imported symbols'
leio-code --json context --limit 5 --codec off -- 'resolve imported symbols'
leio-code --json encoder query -- 'resolve imported symbols'
leio-code --json encoder file src/main.rs
leio-code --json encoder related src/main.rs --limit 5
leio-code --json encoder audit --seed 42 --split-seed 20261222
```

For `context`, inspect `entities[0].selection_policy.codec`. The record
includes the requested mode, status, cache action, and model ID on success.
`trained` includes a refit. `reused` means that a validated model was read.
`refreshed` means that the index changed, but the numerical training input
remained identical. The encoder rebuilt the lookup table and published
a model for the new fingerprint without retraining either teacher.
`no_selective_terms` preserves the incoming rank. `unavailable` includes
a reason and leaves the ordinary retrieval path usable. The compact MCP
response keeps this record. An explicit `--codec` wins over the environment.
`LEIO_CONTEXT_CODEC=off` also suppresses automatic fitting during `index`.

The two 64-dimensional spaces have different coordinates. Compare `query`
and `file` with the same model ID. Use `related` to explore potential
connections. It excludes self and every observed direct pair in either
direction. The score adds `0.2 × ln(1 + degree)` to relation-space cosine.
Verify any suggestion against source before treating it as a dependency.
Similarity provides no SPARQL binding or grounding assertion.

## How the rank changes

For an ordinary task, explicit references and exact source identifiers
already inside the requested window have priority. A file in position
`j`, counting from zero, receives the following score.

```text
base     = 6 / (6 + j)
sparse   = 0.65 × normalized source match + 0.22 × sqrt(file bytes / largest file bytes)
learned  = 0.45 × max(0, cosine(query, file))
combined = base + sparse + learned
```

A file outside the initial list needs a matching source term to enter.
It receives only the sparse and learned contributions. Each distinct
query word present in at most 70% of fitted files contributes
`ln((N + 1) / (df + 0.5))² × (1 + 0.3 × log₂(tf))` to a matching file.
The posting count `tf` saturates at 16. Divide by the highest raw match.
With no selective postings, preserve the original order. For a directory
scope or diff, only break ties within equal score and reference groups.

The `lexical` control uses the same postings, size preference and original
rank. It drops the learned cosine. The difference between `lejepa` and
`lexical` therefore measures the incremental value of learned vectors
in this ranking policy. Comparing `lejepa` with `off` also counts the
effect of source matching, size, new candidates and rank rescaling.

O-Laya contributes a separate step in the incoming ranking. Order observed
query term sets by inclusion. This is a thin category with identity arrows
and composition by transitivity. For each intent take the maximum evidence
density over its subsets. This is the least monotone majorant of the raw
density. Weight specificity using the extent, the number of candidates
containing that intent. The [retrieval replay](RETRIEVAL_REPLAY.md)
describes the intervention and its independent controls. No assumption
of monotonicity is made for cosine or for the combined rank.

## What is trained

The two 21 December 2026 working papers by Dionisio Chiuratto Agourakis,
*When Does Platonic Alignment Emerge?* and *Platonic Ontology Alignment
Without Torch*, motivate the file-aligned views and static students. The
adaptation follows JCube HYP-015 at `058e328d498e` and the O-Laya extent
rule at `a2ce739d2533`. The [LeJEPA objective](https://arxiv.org/abs/2511.08544)
supplies the regularizer. All numbers here come from code retrieval or
local numerical checks. The image and ontology experiments use different
data and tasks.

1. **Anchor each observation to a file.** Take up to 4,096 filtered tokens
   from the first 32 KiB. The second global view combines the path, up to
   128 indexed declarations and a structural histogram. Split the source
   tokens in thirds for three local views. Empty slices reuse the body.
   Term weights use a square root transform over log frequency and IDF.
2. **Keep syntax distinct from runtime values.** The structural vocabulary
   has 29 slots inspired by the [Serde data model](https://serde.rs/data-model.html).
   For example, bytes differ from text, a tuple differs from a sequence,
   and enum variants differ from structs. Tree-sitter supplies syntactic
   observations where a grammar is available. A custom `Serialize` can choose
   a different representation. The model never runs the indexed program.
   `TrainingSet` validates dimensions, column IDs, finite weights and typed
   edges when deserializing the numeric data.
3. **Construct the graph in memory.** Reuse a complete parse for syntax
   and graph extraction where possible. Resolve import candidates and
   unique callable names with the code graph's resolver. A static call
   can be ambiguous or absent. Direct and inverse calls and imports have
   four independent learned gates. Normalize by degree and keep at most
   32 neighbors per direction and type for message passing. Preserve every
   known pair for exclusion. Fitting leaves the public RDF export untouched.
4. **Fit two teachers.** The retrieval teacher adds a neighbor message
   to each global view. The relation teacher adds half the message to the
   global views and mixes it into the last local view. Each teacher learns
   a token table and per-coordinate relation gates using 24 Adam updates,
   balanced batches up to 64 files and seed 42 by default. Align the five
   views to the mean of the two global views. The SIGReg term uses weight
   0.05, 32 random projection directions and 17 quadrature points from 0 to 3.
   Five numerical tests against JCube's Rust SIGReg reference differed by
   at most `1.0e-15` in absolute loss. This checks the statistic only.
5. **Distill the retrieval teacher.** Fit 64 ridge regressions to the
   teacher view vectors. The shared solver uses regularization 2 and up to
   25 conjugate-gradient steps. B1 uses unigrams. B3 adds 65,536 possible
   hashed bigram buckets and a 128-unit fixed GELU expansion alongside
   the original 64 features. The output fit uses regularization 50. Both
   fitting and inference subtract the expansion of zero. Quantize active
   token rows to signed eight-bit values with a scale per row.
6. **Serve local queries.** Read up to 16 KiB and 256 filtered terms.
   Unknown terms interrupt bigrams. A query with no usable direction
   returns a null vector. A vector lookup expands only the requested
   rows. `encoder query` returns the nearest file centroids by cosine.
   The full `context` route also considers the existing repository evidence.

To inspect B1 explicitly, run `leio-code encoder fit --student b1 --seed 42`.
Restore B3 with `leio-code encoder fit --student b3 --seed 42`. A compatible
model retains the chosen seed and student on ordinary source changes.
A refit can change all coordinates. Keep vectors from separate fits apart.

## Costs, limits and failure behavior

By default the model lives in `.leio-code/exports/code-encoder-v1/model.bin`.
With `--index-path` or `LEIO_INDEX_PATH` the same relative export location
is under the chosen index directory. Use a separate directory per repository.
The code graph export, the optional configured embedding service and this
model have independent lifecycles.

* A model needs at least two usable files. The automatic fit admits up to
  16,384 program files, 2 MiB per input, 256 MiB total program source,
  2 million graph facts, 131,072 vocabulary entries, 3 million postings
  and a 64 MiB archive. Some repositories exceed these limits.
* The fingerprint covers the repository root, indexed program paths,
  languages, sizes, modification times and a prefix of each symbol list.
  Moving an identical tree to a new directory can change the model ID.
  Cargo manifests and JSON inputs to TypeScript
  configuration resolution also participate. When a `tsconfig.json` is
  present, JSON invalidation is conservative. A same-size edit preserving
  the indexed timestamp can escape detection. Reindex and force a fit
  when restoring a snapshot with preserved timestamps.
* After a program edit the encoder still reads the indexed sources,
  projects their syntax and resolves the graph. It can skip TF-IDF,
  both teachers and distillation if all numerical inputs match. The
  ordered body and symbol ID sequences determine the five views, bigram
  IDs, counts, postings and IDF. The check also covers file order, shape
  counts, weighted directed edges, known pairs and configuration. This
  permits formatting changes and some consistent identifier renames.
  A rename that merges two vocabulary entries requires a fit.
* The optional `model.inputs` file stores a 64-character digest binding
  those inputs to the exact checksummed v1 model, including its seed and
  student. Spelling is intentionally excluded from the numerical key.
  The token table is rebuilt from current names and checked for collisions.
  Missing or damaged stamps disable refresh for that edit. An old v1 model
  is still readable. `encoder fit` always trains from scratch.
* A full fit can run the two independently seeded teacher instances
  concurrently when more than one CPU is available and the estimated
  additional dense buffers fit in 64 MiB. Each instance keeps the same
  RNG sequence and reduction order as the serial fit. Larger fits and
  failed thread launches use the serial path.
* A detected program change can require full retraining. First use and
  edits can cost considerably more than warm lookups. Repeated automatic
  failures back off for one minute for an unchanged fingerprint. A manual
  fit retries immediately. Tiny or unsupported trees can still use context.
* Writers serialize per destination, check the published index before
  replacing a model, and publish a complete file atomically. A bad checksum
  can be repaired. Automatic fitting leaves recognized newer versions
  alone. The SHA-256 trailer detects accidental corruption. It provides
  no proof of origin. Treat the state directory as trusted local data.
  The archive contains token fingerprints, statistics and vectors from
  the repository. It may reveal source vocabulary. Keep it private.

## Evaluation protocol

The primary measure is the mean across tasks of the fraction of changed
paths present in the first five results. Every task and target remains in
the denominator, including unindexed paths. Hit at one counts a task if
its first answer is relevant. Complete recall counts a task only if all
its targets were found. The whole-file budget simulation stops before
the first file that would exceed the byte limit. It measures source bytes,
independently of the MCP response size.

The confirmation set uses 12 new public repositories. For each, take a
clean tree 150 first-parent steps before its frozen tip. Read subsequent
non-merge subjects of at least 25 characters and label modifications to
at most four supported source paths, retaining only paths present in the
base. Keep up to 100 tasks per project in full commit ID order. The tree
has no Git history or stored playbook. A title can name a target directly.
The fixed base can be stale by the time of a late change. These are
retrieval proxies, and the results do not estimate patch success.

The earlier ten-repository set is a repeat after review. A separate
[SWE-bench Verified](https://huggingface.co/datasets/princeton-nlp/SWE-bench_Verified)
replay uses 75 previously selected cases with the issue description and
the actual pre-change tree. No issue text, later modifications or test
labels enter model training. Test-file retrieval is scored separately
on cases with test targets.

The same binary runs the three primary arms against one checked index
per tree. Warm timings include a fresh CLI process and JSON decoding.
Warm up each arm, rotate the starting arm by task, then reverse the order
on the second pass. Check rank equality and state hashes. Measure fresh
index, unchanged reuse and a one-byte edit separately on disposable copies.
Fresh index means no existing LEIO artifacts. Copying can warm the OS file
cache. For uncertainty, resample whole repositories with replacement
10,000 times, preserving paired tasks and weighting by task count. Also
report equal-project means and two-sided sign flips of project deltas.
Small project counts and related changes limit inference.

The link diagnostic removes one fifth of unordered file pairs before
training. Remove all relation types and both directions of each held
pair before computing degrees or trimming neighbors. Exclude known
neighbors and self at query time. Average over positive source files,
credit ties fractionally and repeat at seeds 42, 43 and 44 on the same
split. Source text and names remain visible. This measures reconstruction
among known files, with at most 1,024 query files per repository.

## Release measurements

The 23 December 2026 run used the local 2.7.3 release based on
`9f7f2e8f9799` with worktree changes. The macOS arm64 executable had
SHA-256 `ecfd5b31583986de24e38b6014ee4356b8af51f78cdf6af1bedb801a6e1da902`.
An M4 Max ran the CLI with two Rayon threads and provenance events disabled.
Each timed request reused the checked index in a new process. The ordinary
condition built the index and its encoder without a separate graph export.
The prepared condition also ran `export code-graph`. Both use file links
to train the encoder. The exported graph can affect the incoming ranking.

| Requests | Files allowed | Off | Lexical | Default |
| --- | ---: | ---: | ---: | ---: |
| 888 new titles, ordinary | 5 | 53.40% | 57.83% | 58.80% |
| Same titles, prepared | 5 | 53.77% | 57.97% | 58.79% |
| 754 repeat titles, ordinary | 5 | 56.05% | 62.15% | 63.70% |
| Same repeat titles, prepared | 5 | 56.38% | 62.15% | 63.90% |
| 75 issue descriptions, patch paths | 8 | 55.89% | 65.56% | 66.89% |
| 73 of those issues, test paths | 8 | 16.78% | 26.37% | 29.11% |

On the 888 new titles with an ordinary index, the default gained 5.41
percentage points over off. The paired repository bootstrap gave a 95%
interval from 2.97 to 7.98 points. It improved 85 queries, tied 794 and
hurt nine. The first five files included 882 of 1,646 targets, compared
with 803 for off. That pooled fraction weights multi-file changes more
heavily than the per-query averages in the table.

Most of the gain came from lexical evidence. Adding vectors improved 25
queries over lexical, tied 853 and hurt ten. The first result was relevant
on 415 queries, compared with 419 for lexical and 395 for off. The learned
increment was 0.98 points. Its paired 95% interval was 0.05 to 2.01 points.
With equal weight per repository it was 0.78 points, with an exact
two-sided sign-flip p-value of 0.1504. The evidence for the incremental
effect is sensitive to how the repositories are weighted.

For example, the fifth file in the default list for jq change
`33d7bce3` was the target `src/jv.c`. Lexical missed it. On `6374ae0b`
the lexical list included `src/util.c` at rank five and the default missed
it. Even when a target is returned, a caller may run out of space before
reading it. With a 64 KiB whole-file prefix, recall on the new titles was
37.23%, 38.18% and 39.40%, in the same order as the table.

| Cost on the new repositories | Off | Lexical | Default |
| --- | ---: | ---: | ---: |
| Median warm CLI request | 11.67 ms | 12.96 ms | 13.03 ms |
| 95th percentile warm CLI request | 44.62 ms | 51.08 ms | 51.84 ms |
| Median fresh index | 117 ms | — | 371 ms |
| Median unchanged index | 15 ms | — | 17 ms |
| Median index after appending one newline | 16 ms | — | 272 ms |
| Median peak resident memory at fresh index | 25.2 MiB | — | 45.0 MiB |

The warm rows use 1,776 observations per mode. The index rows use 24
observations per mode, two per project. Lexical shares the fitted
artifact. The additional fit cost matters most in edit-heavy sessions.
The 95th percentile after one edit was 2.12 seconds with the encoder.
Times depend on machine load, tree size and filesystem caching.

### Separate model diagnostics

The earlier frozen research build used the same model code and a different
build profile. With prepared graphs, every file order in all three modes
matched the release on 1,642 titles. The 75 issue orders also matched.
The following controls use that research build.

* On the 888 prepared queries, seeds 42, 43 and 44 scored 58.79%,
  58.61% and 58.11%. Removing the O-Laya step at seed 42 yielded 59.23%
  and one fewer correct first answer. Its contribution varied by task.
* With 584 hidden pairs and 545 source files, the relation score including
  degree recovered 51.82% of neighbors at five. Body matching with degree
  recovered 46.13%, the no-edge control 43.93%, shuffled edges 41.13%,
  degree alone 42.17% and relation cosine alone 27.98%. One project lacked
  enough pairs. These scores measure a separate task from file retrieval.

### How much does an agent have to read?

Three exploratory checks used the optimized release and ordinary indexes.
They were added after the primary measurements.

1. **Ask for fewer files.** Requests for one or three files returned
   exactly the corresponding prefixes of the five-file rankings on all
   888 titles. With three files, mean recall was 46.70% for off, 48.95%
   for lexical and 50.14% for full. With one file, lexical found a
   relevant file on four more queries than full.
2. **Remove filename clues.** On the 503 original titles without a
   source filename or a standalone word matching an indexed source
   stem of at least four characters, recall was 48.96%, 54.69% and
   56.51%. Removing these clues on the other 385 titles yielded
   47.23%, 52.44% and 53.63% across all 888. Masking can remove
   ordinary words. The test does not remove all symbol references.
3. **Check actual edit locations.** Treat the first old line of a
   contiguous change as an anchor. For an insertion use the following
   old line, clamped to the last existing line. Select text from the
   returned files before scoring against the known edits. Average the
   fraction of visible anchors within each issue. Fixes had 233 anchors
   across 75 cases. Tests had 221 anchors across 73 cases.

| Reading policy at 64 KiB, full ranking | Fix anchors | Test anchors |
| --- | ---: | ---: |
| Stop at the first file that does not fit | 27.47% | 6.16% |
| Skip files that do not fit | 39.24% | 11.64% |
| Read the beginning of each file | 31.82% | 13.47% |
| Read around suggested symbols | 40.48% | 17.25% |
| Read around uncommon query terms | 36.97% | 11.58% |

Each excerpt strategy reserves one eighth of the budget per file, uses
complete lines and reads at most two windows. The symbol strategy uses
the line numbers already in `files_to_read[].symbols` and falls back to
the beginning when none are present. At 16 KiB, skipping large files
performed best for fixes and query terms performed best for tests.
These simulations compare ways of consuming the response. Seeing one
changed line does not establish that the reader can fix the issue.

### Test selection and exact refresh, 2026-12-23

We compared two local builds, `3d59de67b5d7` and `aea1a592d165`
(SHA-256 prefixes), on identical warmed indexes. Both used LeJEPA,
the default test target and eight file slots. We used the previous 159
issues during development, then selected up to 16 unused issues per
remaining repository by SHA-256 of the issue ID. The 89 new issues
come from seven of the same Python repositories. The table reports
only these new issues, using 64 KiB of complete source lines.

| Measure | Previous | Candidate |
| --- | ---: | ---: |
| Implementation file recall | 66.01% | 66.01% |
| Test file recall | 40.73% | 45.22% |
| Joint file recall | 52.58% | 54.64% |
| Test paths in the patch among additions | 14/54 | 18/49 |
| Implementation location recall | 42.21% | 42.21% |
| Test location recall | 18.57% | 20.25% |
| Median CLI wall time | 142.1 ms | 144.5 ms |

File and location recall are means of per-issue fractions. The four
test-file gains came from Matplotlib and scikit-learn. No issue lost
a test target in this sample. The paired 95% bootstrap interval for
test-file recall was +1.12 to +8.99 percentage points, resampling
within repositories. At 16 KiB, test location recall stayed at 14.33%.
The median within-issue difference at 64 KiB was −0.01 ms. Query time
was effectively unchanged. Test patches are incomplete labels for useful
tests. This experiment did not measure whether an agent could fix an issue.

For updates we replayed one single-file implementation patch in each of
12 development repositories. On a Mac Studio M4 Max, `index` finished
sooner for all 12 patches. The median of paired old/new wall-time ratios
was 1.11×. Eleven patches required full fits. The Django edit began
beyond the 32 KiB input prefix and left the graph and other numerical
inputs unchanged, allowing a refresh. Across the same trees the median
ratios were 1.54× for a blank line and 1.52× for a controlled identifier
rename. The two versions produced identical archive bytes for all 60
paired index runs, including the initial index and adding a probe file.
Each edit was timed once per tree.

### Picking lines inside a test file, 2026-12-23

The next comparison held the LeJEPA model, file ranking, selected paths,
test support, and per-file byte ceilings fixed. It compared the installed
build `aea1a592d165` with `ac8fc1907868`. We froze the new selector before
measuring 62 unused SWE-bench Verified issues from the same repository
pool. These comprise 25 Django, 25 SymPy, 11 Sphinx and one Matplotlib
issue, selected by sorting remaining instance IDs by SHA-256 and taking
at most 25 per repository. The two executables shared each warmed index.

| Test readout | 16 KiB previous | 16 KiB new | 64 KiB previous | 64 KiB new |
| --- | ---: | ---: | ---: | ---: |
| Location visible | 10.14% | 10.14% | 17.23% | 19.22% |
| Edit and surrounding lines visible | 5.83% | 7.93% | 16.96% | 18.09% |
| Location in a selected file | 34.61% | 34.61% | 34.61% | 34.61% |

The first row averages per-issue anchor recall. The second requires
every removed line or the insertion anchor plus up to five lines on
both sides in one range, clipped to the old file. The last row gives
credit for every location in a selected file, ignoring the byte limit.
This ceiling leaves 65.39% of the average issue's test locations outside
the plan. Better ranges alone cannot recover them.

At 64 KiB six issues improved and four regressed. The change was
+1.99 percentage points with a paired 95% bootstrap interval of
−3.98 to +8.17 points over 5,000 resamples within repositories.
Removing Sphinx changes the sign of the point estimate. At 16 KiB
eight improved and nine regressed. The interval was −8.52 to +8.23
points. Median paired wall-time differences were −0.54 ms at 16 KiB
and +0.01 ms at 64 KiB. Each CLI arm ran once per issue and budget.
These results leave the direction of the gain uncertain. They measure
context availability, with automated repair success still unknown.

The append convention matters. Among the selected tests, the new plan
showed all four file endings with insertions. The previous plan showed
zero at 16 KiB and three at 64 KiB. Giving appends zero credit for both
versions and retaining all denominators changes the 16 KiB comparison
to 10.14% versus 7.05%, and the 64 KiB comparison to 15.75% versus
16.13%. The evidence for better localization inside existing tests is
therefore weak, especially with small budgets.

Of 166 test locations, 58 were in selected files. At 64 KiB the new
selector covered 13 of 15 import locations, up from 7. Interior coverage
fell from 24 to 18 of 39. At 16 KiB the corresponding counts were 9 to
12 for imports and 12 to 6 for the interior. A simple first-and-last
lines control scored 11.16% and 16.66% on the two budgets. On the same
files a selector with perfect knowledge of edit locations and at most
four ranges could have covered 57 and 58 locations, respectively.
Both choosing the right files and choosing better test bodies remain
open problems. Increasing the byte budget alone has limited headroom.

### Recovering a missed test file, 2026-12-23

We compared the previous executable (`ac8fc1907868`) with a stricter
second pass for empty test slots (`e777d03e586e`). Each had eight
files, the same warm index and the same trained file vectors.
The new rule requires an exact subject shared by at most four test
files, competitive lexical evidence and a connection to a retained
implementation. See the [read plan](../CONTEXT_BUNDLE.md) for details.

There were 190 unused SWE-bench Verified issues after the 310 earlier
cases. Sorting by SHA-256 of the instance ID and taking up to 60 per
repository yielded 60 Django and 17 SymPy issues. Both repositories
appeared in earlier studies. The scores below average the fraction
of pre-change test locations visible for each issue at 64 KiB.

| Sample | Previous | New file rule | New file rule and 1 KiB scoring window |
| --- | ---: | ---: | ---: |
| Django, 60 | 26.42% | 28.09% | 23.75% |
| SymPy, 17 | 46.47% | 46.47% | 49.58% |
| All 77 | 30.85% | 32.14% | 29.45% |

The combined experiment also reduced the weights of headings and named
references when choosing lines. It covered 60 raw locations, up from
54, but one SymPy issue accounted for nine extra hits. Per-issue recall
fell at both budgets. We kept the previous excerpt selector and isolated
the file rule on these same issues. That comparison is exploratory.

The file rule changed four plans and added one test file from the
recorded patches. Test file recall rose from 36.36% to 37.66%.
Implementation file recall stayed at 62.77%. One additional full nearby
test was visible at 64 KiB. The edit recall difference was +1.30 points
with a 95% interval of 0 to +3.90 points from 5,000 paired resamples
within repositories. At 16 KiB both builds scored 17.12%. Median
paired wall-time differences were +0.65 ms and −1.46 ms at 16 and
64 KiB respectively. This sample gives little evidence of a speed
change or better repair outcomes.

Both builds selected the same files on all 120 Rust commits. Test
file recall was 49.12%, test edit recall at 64 KiB was 34.41% and
implementation file recall was 70.35%. We used 30 commits each from
serde_json, Tokio, clap and Syn. Each commit changed existing Rust
implementation files and separate tests. The query was the commit
title and the search used its parent snapshot.

### Choosing the fifth file

A long issue can describe the fault in the first line and spend the
remaining paragraphs on logs. For eligible multiline requests the ranker
can use the fifth slot for a distinct match from the first line. It also
recognizes matching tests and headers in the repository layout.

We isolated the ranking changes in two release-mode builds before
integrating Sounio. Their SHA-256 prefixes were `8154bf2a0cdd` and
`70143d86d826`. Both used the same frozen index and encoder for each
checkout. The query was a commit title or a SWE-bench Verified problem
statement. We scored files present before the change, averaging the
fraction of relevant paths recovered per query. For issues we scored
implementation and test diffs separately.

| Sample | Recall at five before | After | Improved | Regressed |
| --- | ---: | ---: | ---: | ---: |
| 854 titles from 10 new repositories | 71.75% | 72.22% | 14 | 5 |
| 89 held-back issues, implementation | 60.58% | 61.70% | 2 | 1 |
| 89 held-back issues, tests | 12.92% | 24.44% | 15 | 3 |
| All 248 issues, implementation | 60.01% | 63.71% | 14 | 2 |
| All 246 issues with test paths | 16.77% | 25.81% | 30 | 6 |

The first 159 issues informed the rule. The 89 held-back cases came
from seven of the same projects. The 95% intervals for changes on the
three held-back rows were −0.22 to +1.22, −2.56 to +4.49 and −0.45 to
+25.00 percentage points respectively, using 10,000 paired resamples
of whole repositories. All three intervals include zero. The most
promising result is finding companion tests. We did not measure whether
agents fixed more bugs.

On the new titles median warm CLI latency moved from 13.48 to 13.55 ms.
On all 248 issues the median moved from 122.52 to 126.52 ms and p95
from 381.91 to 369.78 ms. These timings include process startup and
exclude indexing. They do not establish a speedup.

### Reproduce a comparison

Build with `cargo build --release --locked --bin leio-code`. Supply a
history containing both revisions and a separate, clean export of the
base. Set `HISTORY`, `BASE`, `TIP`, `TREE` and `BIN` to those inputs.
Use the same task file and executable digest for each paired comparison.

```sh
python3 scripts/retrieval_history.py --repo "$HISTORY" --base "$BASE" --tip "$TIP" --output tasks.json
python3 scripts/benchmark_encoder.py --repo "$TREE" --tasks tasks.json --binary "$BIN" --output scores.json
```

The generic benchmark prepares the exported graph before timing. The
history command uses its default language list. Supply
`--extra-suffix` for additional extensions. The frozen study also applies
the per-repository cap and records inventory digests before scoring.
See the [CLI guide](../CLI-GUIDE.md) and [context schema](../CONTEXT_BUNDLE.md)
for integration details.

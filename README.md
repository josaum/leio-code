<p align="center"><img src="assets/icon.png" width="88" alt="LEIO Code icon"></p>

<h1 align="center">LEIO Code — Give your coding agent a map.</h1>

<p align="center">Find the right files. Follow the calls. Pick up where you left off.</p>

<p align="center"><a href="https://leio.getjai.com/">See LEIO in action</a> · <a href="docs/install-stdio.md">Install with one prompt</a> · <a href="docs/BENCHMARKS.md">Read the benchmarks</a></p>

![LEIO Code: a request becomes bounded context, a code graph, and a persistent navigation session](assets/product-map.svg)

**LEIO Code gives your local coding agent repository context it can act on.**
A Rust CLI and **19-tool stdio MCP** turn a task into a ranked working set,
expose indexed callers and imports, and keep a session cursor as the agent
explores. Each repository keeps its own index and JSON-LD evidence trail.

**Local stdio · Stateful navigation · Open source: MIT OR Apache-2.0**

## Less searching. More understanding.

| When your agent needs to… | LEIO gives it… |
| --- | --- |
| Get oriented in an unfamiliar repository | A bounded context bundle with ranked files and follow-up calls |
| Check what a change might affect | Indexed callers, callees, imports and concrete callsites |
| Explore without losing its place | Named sessions, a cursor, selection, back and forward |
| Leave inspectable evidence | Repository-local artifacts and JSON-LD provenance events |
| Stream files of any extension, including Markdown and supported documents | [Local Arrow batches and optional code declarations](docs/CLI-GUIDE.md#stream-local-text) via `leio-code --repo . ingest --output project.arrows` |

The CLI and local MCP use a [repository-trained code graph encoder](docs/research/CODE_ENCODER.md)
by default. The first index fits it on CPU in Rust. Later requests reuse
the model until the indexed code changes. No model download, Torch or API key
is needed. Optional configured services have their own network behavior.
Inspect suggested files before inferring runtime behavior from a ranking.

## Watch the workflow

![Illustrative LEIO navigation sequence: context, symbol selection, callees, and back](assets/navigation-demo.gif)

*Illustrative walkthrough, not a recorded terminal or a timing measurement.*
[Static, motion-free walkthrough](docs/product-tour.md) · [Interactive site](https://leio.getjai.com/)

## Built for the investigation—not just the lookup.

![Three guided investigations complete in median 1.42 to 1.49 seconds through 11 MCP tool calls and a provider reconnect](assets/benchmark-navigation.svg)

Three real code paths. **11 MCP tool calls per run.** Find context, inventory
symbols, follow a callee, return to the starting symbol, restart the provider,
and confirm the session cursor is still there.

| Guided investigation | Median full sequence |
| --- | ---: |
| Trace context ranking | **1.49 s** |
| Follow workflow policy dispatch | **1.46 s** |
| Investigate MCP binary selection | **1.42 s** |

**15 of 15 scripted runs passed**, including cursor restoration after provider
restart. Measured on this repository's **420 indexed files**, Apple M1,
release 2.6.2. The current release is 2.8.0; these timings were not re-run.
Five runs per scenario; warm index/graph. Timings include the
11 calls, checks and reconnect; setup is excluded.

These are guided navigation benchmarks with labeled targets, not autonomous
bug fixes or an agent productivity comparison. Every sample, including the
slowest 1.71 s run, is published with the methodology.

**[See the complete benchmark and reproduce it →](docs/BENCHMARKS.md)**

## Install

Download the prebuilt programs from the GitHub release. Install the wheel for your operating system with `pip`, or install the release tarball with npm.

```bash
npm install -g https://github.com/josaum/leio-code/releases/download/leio-code-plugin-v2.8.0/leio-code-2.8.0.tgz
```

The Python wheel and the Node package install `leio-code`, `leio-harness`, and the stdio server `leio-mcp`. They register that server with harnesses already on the machine. The release covers macOS arm64, macOS x64, Linux x64, and Windows x64.

For a fresh Windows x64 setup, extract the **Windows portable ZIP**. It bundles Node.js, MinGit, and the MCP dependencies alongside the LEIO executables. From the unpacked folder, run `.\leio-code.cmd --version` or `.\leio-mcp.cmd --register`. Each query takes an absolute `--repo` or `repo_root`.

[Release 2.8.0](https://github.com/josaum/leio-code/releases/tag/leio-code-plugin-v2.8.0)

## Your first useful query

```bash
leio-code --repo /absolute/path/to/repo init
leio-code --repo /absolute/path/to/repo context "fix the payment validation flow"
```

Read the returned files, inspect exact symbols with `graph symbols-in`, then use
the returned symbol identity to navigate. Pin the repository and an explicit
session when multiple agents work in the same tree.

## Go deeper

| Guide | Start here for… |
| --- | --- |
| [Product tour](docs/product-tour.md) | Context → graph → navigation, step by step |
| [Technical guide](docs/CLI-GUIDE.md) | CLI commands, storage, knowledge, profiles and development |
| [Agent skill](skills/leio-code/SKILL.md) | The canonical tool-routing contract |
| [Context bundles](docs/CONTEXT_BUNDLE.md) | Ranking and retrieval limits |
| [Benchmarks](docs/BENCHMARKS.md) | Public measurements and reproducibility |
| [Conversation evidence](docs/conversation-workflow.md) | Working with explicitly selected conversation files |
| [Optional HTTP integration](apps-sdk/README.md) | Hosted adapter setup and its separate capabilities |
| [Contributing](CONTRIBUTING.md) | A focused change, a clear check, and a reviewable PR |

## Built to inspect

First-party source is licensed under **[MIT OR Apache-2.0](LICENSE)**, at your
option. Dependencies retain their own licenses; see [third-party notices](THIRD_PARTY.md).
The [public source policy](docs/PUBLIC-SOURCE.md) describes the distribution.

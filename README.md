# common-law-cite

A fast, deterministic legal citation engine in Rust covering 23 common-law, mixed, and international jurisdictions, with bindings for Rust, Python, WebAssembly/JS, and CLI.

It extracts cases, statutes, regulations, treaties, journals, books, and web sources; parses pinpoints, parentheticals, and history; groups parallel citations; resolves `ibid`/`Id.`, `supra`, and short-form references; generates stable identity keys; formats across major guides (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`); builds deterministic public URLs; and annotates plain text or HTML.

[Try the live browser demo](https://eliziff.github.io/common-law-cite/) (runs locally in WebAssembly).

## Quick start

**Rust**
```rust
let cites = common_law_cite::extract("R v Jordan, 2016 SCC 27 at para 105.", &Default::default());
assert_eq!(cites[0].span.text, "2016 SCC 27");
```

**Python**
```python
import common_law_cite

cites = common_law_cite.extract("See R v Jordan, 2016 SCC 27 at para 5. Ibid at para 7.")["citations"]
common_law_cite.key_for_text("R v Jordan, 2016 SCC 27")["key"]  # "4:neutral:2016:scc:27"
common_law_cite.format("R. v. Jordan, 2016 SCC 27, para. 5")
common_law_cite.annotate(text, before='<a href="{url}">', after="</a>")["text"]
```

Drop-in `eyecite` facade (defaults to `jurisdiction_priority=["us"]` and `eyeciteCompat: true`):
```python
from common_law_cite import eyecite

cites = eyecite.get_citations("Roe v. Wade, 410 U.S. 113, 115 (1973). Id. at 116.")
groups = eyecite.resolve_citations(cites)
```

**JavaScript / WebAssembly** (Node & Deno load synchronously; browsers call `init()` once)
```js
import { init, api } from "common-law-cite";
await init();
const [cite] = api.extract(text).citations;
api.keyForText("R v Jordan, 2016 SCC 27").key;
```

**CLI**
```sh
common-law-cite extract opinion.txt --pretty
common-law-cite url brief.txt --request '{"anchor": true}'
common-law-cite batch < requests.jsonl
```

## Benchmarks

Measured on **2,005 openly licensed legal documents** (`97.7 MB`) across all 23 jurisdictions (`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`), full extract + resolve, scoped by jurisdiction:

| Metric | Result |
|---|---:|
| **Throughput** (`bench_speed`, release) | **574 docs/s** (`28.0 MB/s`) on 1 thread; **2,003 docs/s** (`97.6 MB/s`, up to `130.5 MB/s` with scratch reuse) on 8 threads |
| **Full case citations** | **96.2%** recall (`38,805 / 40,351`; all 23 jurisdictions ≥ 90.6%) |
| **Formal legislation** | **96.5%** recall (`7,123 / 7,385`; **82.1%** across all legislation mentions) |
| **Journals / Books** (full cites) | **94.1%** / **77.7%** recall |
| **Locatable core precision** (`51,112` cores) | **94.5%** core locator usable (**99.0%** gold overlap) |
| **Short-form linking accuracy** | **99.0%** (`50,796` right, `527` wrong; all 23 jurisdictions ≥ 98.2%; `37.0%` left unlinked) |
| **Parallel & repeated authority grouping** | **94.7%** (`12,399 / 13,095`) |

Full per-jurisdiction breakdowns, citation-subtype recall, licensure notes, and commands to score any extractor live in [`benchmarks/public/README.md`](benchmarks/public/README.md).

## API & data model

Every binding wraps [`common_law_cite::api::call`](crates/common-law-cite/src/api.rs) (`extract`, `resolve`, `format`, `url`, `annotate`, `clean`, `keyForText`, `registry`, `hasCitation`). TypeScript declarations ship with the npm package; Rust types live in [`common-law-cite-model`](crates/common-law-cite-model/src/lib.rs).

Each citation separates **how** it refers (`form`: `full`, `short`, `supra`, `ibid`, `reference`, `unknown`) from **what** it cites (`authority`: `case`, `statute`, `regulation`, `constitution`, `court_rule`, `treaty`, `bill`, `debate`, `journal`, `book`, `book_chapter`, `webpage`, …) and its core shape (`format`: `neutral`, `reporter`, `can_lii`, `database`, `docket`, `statute_volume`, `regulation_series`, `code`, `publication`, `url`).

Key options and invariants:
- **Neutral defaults:** `jurisdictionPriority` defaults to `[]`. Shared abbreviations (e.g. `SCR`, `OR`) stay marked `ambiguous_registry` unless form, court, or an explicit `jurisdictionPriority` (e.g. `["ca"]` or `["us"]`) resolves them.
- **Safety tiers:** `detectionTier` and `resolutionTier` independently select `safest`, `safe` (default), `moderate`, or `aggressive`.
- **Offsets:** `offsetUnit` converts every span to `byte` (Rust/CLI default), `char` (Python default), or `utf16` (JS/WASM default).
- **Identity keys:** `key` identifies an authority independent of spelling or language (`2015 SCC 5` and `2015 CSC 5` share `4:neutral:2015:scc:5`; see [`key.rs`](crates/common-law-cite/src/key.rs)).
- **Public URLs:** `url()` maps unambiguous citations to official/public portals across 16 jurisdictions; see [`docs/publishers.md`](docs/publishers.md).

## Registry, conformance & `eyecite`

- **Registry:** Courts, reporters, statute/regulation series, journals, and jurisdictions live in [`crates/common-law-cite/registry/`](crates/common-law-cite/registry/) (authored Commonwealth/McGill tables plus pinned upstream `reporters-db` and `courts-db` in [`upstream.lock`](upstream.lock); see the [registry contract](crates/common-law-cite/registry/README.md)).
- **Conformance:** **639** language-neutral JSON test cases ([`conformance/`](conformance/)) pass identically across Rust, CLI, Python, and WebAssembly/JS (0 pending), including ported tests from Free Law Project's [eyecite](https://github.com/freelawproject/eyecite).
- **`eyecite` compatibility:** `common_law_cite.eyecite` in Python (and `eyeciteCompat: true` across all bindings) provides `eyecite`-shaped calls and span conventions.

## Install

Build from source (Rust crates, abi3 Python wheel for CPython ≥ 3.9, and WebAssembly/JS package) or download prebuilt artifacts from [GitHub Releases](https://github.com/eliziff/common-law-cite/releases).

## License

MIT ([LICENSE](LICENSE)). Includes data derived from Free Law Project's `eyecite`, `reporters-db`, and `courts-db` under the BSD 2-Clause License (see [NOTICE](NOTICE)).

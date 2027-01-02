# common-law-cite

A fast legal citation extractor, resolver, and formatter covering 23 common-law, mixed, and international jurisdictions, available for Rust, Python, JavaScript/TypeScript, and the command line.

Given a judgment, brief, contract, or article, it finds citations to cases, statutes, regulations, treaties, journals, books, and web sources; parses their parts and pinpoints; groups parallel citations; resolves `Ibid.`, `Id.`, `supra`, and short names back to the right authority; formats citations (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`, `sal`, `salj`, `ili`, `pulp`); builds links to official public databases; and annotates plain text or HTML.

[Try the live browser demo](https://eliziff.github.io/common-law-cite/) — paste a document to extract its citations and build a table of authorities locally in your browser (nothing is uploaded).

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

For existing `eyecite` users in Python, `common_law_cite.eyecite` provides a drop-in interface:
```python
from common_law_cite import eyecite

cites = eyecite.get_citations("Roe v. Wade, 410 U.S. 113, 115 (1973). Id. at 116.")
groups = eyecite.resolve_citations(cites)
```

**JavaScript / TypeScript**
```js
import { init, api } from "common-law-cite";
await init(); // not needed in Node or Deno
const [cite] = api.extract(text).citations;
api.keyForText("R v Jordan, 2016 SCC 27").key;
```

**Command line**
```sh
common-law-cite extract opinion.txt --pretty
common-law-cite url brief.txt --request '{"anchor": true}'
common-law-cite batch < requests.jsonl

# Build a citator index over a folder of decisions (or JSONL) and note up a case or statute:
common-law-cite citator build ./cases -o corpus.cites
common-law-cite citator noteup corpus.cites "2019 SCC 65" --pretty
common-law-cite citator cocited corpus.cites "2019 SCC 65" --authority case --limit 10
common-law-cite citator aliases ./cases -o aliases.json
common-law-cite citator extents ./cases -o extents.txt
```

## Accuracy & speed

Tested on **2,248 public legal documents** (`110.0 MB`) across 23 jurisdictions (`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`):

| Metric | Result |
|---|---:|
| **Speed** | **~1,500–2,000 docs/sec** (`~100 MB/s`) deterministic; optional neural resolver adds **~0.1–0.3 ms/doc** via an embedded **61 KB** pure-Rust AVX2+FMA INT8 kernel (zero ONNX, zero external runtime dependencies) |
| **Case citations found** | **95.6%** overall (`43,465 / 45,476`); **98.8%** of reported cases and **98.0%** of neutral citations |
| **Statutes & regulations found** | **94.7%** of formal citations (`9,035 / 9,542`; **99.2%** of chapter statutes, **98.3%** of codes & regulation series); **82.0%** across all legislation mentions |
| **Journal articles & books found** | **93.0%** of journal articles; **78.4%** of books |
| **Formal citation precision** | **95.0%** cleanly identify the authority (**99.4%** match a real citation in the text; **99.8%** in `safest` tier) |
| **Deterministic linking (`Ibid.`, `Id.`, `supra`, short names)** | **97.7%** accurate on case and legislation links (`56,356` right, `1,308` wrong; **98.1%** in `safest` tier) and **96.5%** across all reference types (`65,066` right, `2,341` wrong; leaves ambiguous references unlinked rather than guessing) |
| **Second-pass neural linking (`residual-model`, optional)** | Resolves ambiguous short names, `supra`/`ibid`, and bare references (`s. 51`, `[45]`, `the Act`) — adding **`+454` formal case/legislation links at `100.0%` precision (`0` errors)** in `Strict`, **`+943` at `98.9%`** in `Balanced`, or **`+1,663` (`+36.6%` recall lift) at `96.7%`** in `HighRecall` (see table below) |
| **Grouping parallel & repeated citations** | **93.2%** linked (`14,865 / 15,947`) at **98.5%** link precision (`97.9%` cluster purity) |

### Second-pass neural resolver (`residual-model`)

Deterministic rules intentionally leave ambiguous short forms, bare section/paragraph pinpoints (`s. 51`, `[45]`, `the Act`), and multi-candidate `supra`/`ibid` links unlinked. Enabling the optional `residual-model` Cargo feature runs a **52,708-parameter (`61 KiB` INT8)** 2-hop set-attention and leave-one-out document-graph model directly over the legal candidates that survive hard parser invariants (type compatibility, strict reading-order causality, pinpoint/extent bounds, and lexical constraints — pruning ~50–75 document authorities down to ~2–6 valid candidates per reference before inference).

It executes inside a handwritten pure-Rust AVX2+FMA INT8 kernel with a portable scalar fallback (`~80 GFLOP/s` single-threaded, `~200+ GFLOP/s` multi-threaded, `~0.1–0.3 ms/doc`, `100.000%` top-1 AVX2/scalar parity) — no ONNX Runtime, no BLAS, no Python, and no external shared libraries.

Measured across 917 documents from `benchmarks/public` spanning all 23 jurisdictions (`safest` tier):

| Mode | Formal case & leg links | Added by model (Right / Wrong) | All resolved links | Added by model (Right / Wrong) |
|---|---:|---:|---:|---:|
| **Pass-1 (deterministic)** | `4,547 / 15` (`99.67%`) | — | `13,756 / 347` (`97.54%`) | — |
| **`ResidualMode::Strict`** | **`5,001 / 15` (`99.70%`)** | **`+454 / +0` (`100.00%`)** | `14,276 / 356` (`97.57%`) | `+520 / +9` (`98.30%`) |
| **`ResidualMode::Balanced`** | **`5,490 / 26` (`99.53%`)** | **`+943 / +11` (`98.85%`)** | `15,353 / 395` (`97.49%`) | `+1,597 / +48` (`97.08%`) |
| **`ResidualMode::HighRecall`** | **`6,210 / 72` (`98.85%`)** | **`+1,663 / +57` (`96.69%`)** | `17,404 / 538` (`97.00%`) | `+3,648 / +191` (`95.02%`) |

In `safe` tier on the same 917 documents, `Strict` adds **`+369 / +0` (`100.00%`)** formal case & legislation links, `Balanced` adds **`+694 / +10` (`98.58%`)**, and `HighRecall` adds **`+1,221 / +52` (`95.92%`)** (`+2,508` total links).

```rust
// Cargo.toml: common-law-cite = { ..., features = ["residual-model"] }
use common_law_cite::{Options, ResidualMode, Tier};

let opts = Options {
    detection_tier: Tier::Safest,
    resolution_tier: Tier::Safest,
    residual_mode: Some(ResidualMode::Strict), // or Balanced, HighRecall, Custom { .. }
    ..Default::default()
};
let cites = common_law_cite::extract(text, &opts);
```

Per-jurisdiction tables, citation-type breakdowns, licensing, and instructions for scoring other extractors are in [`benchmarks/public/README.md`](benchmarks/public/README.md).

## How it works

Every language binding returns the same JSON shape (defined in [`api.rs`](crates/common-law-cite/src/api.rs) and [`common-law-cite-model`](crates/common-law-cite-model/src/lib.rs), with TypeScript types included in the npm package).

- **Separate form and authority:** Each citation records *how* it appears (`form`: `full`, `short`, `supra`, `ibid`, `reference`) separately from *what* it cites (`authority`: `case`, `statute`, `regulation`, `constitution`, `treaty`, `journal`, `book`, `webpage`, etc.).
- **No silent guessing between jurisdictions:** By default, no jurisdiction takes priority. Shared abbreviations (like `SCR` in Canada and India) stay marked ambiguous unless context or an explicit `jurisdictionPriority` (e.g. `["ca"]` or `["us"]`) resolves them.
- **Adjustable strictness:** `detectionTier` and `resolutionTier` let you trade recall for caution (`safest`, `safe`, `moderate`, `aggressive`), and `residual_mode` (`Strict`, `Balanced`, `HighRecall`, `Custom`) layers the embedded 61 KB neural resolver on top when the `residual-model` feature is enabled.
- **Stable authority keys:** `key` gives the same ID regardless of spelling or language (`2015 SCC 5` and `2015 CSC 5` both map to `4:neutral:2015:scc:5`).
- **Built-in citator, alias discovery & extents:** Index a whole collection of decisions into a single `.cites` file (from Rust, Python, or the CLI) to note up any case or statute, filter by court, date, pinpoint, or treatment signal, and find co-cited authorities in milliseconds — or scan a corpus directly to discover verified parallel-citation alias tables (`citator aliases`) and decision/reporter/statute page and paragraph bounds (`citator extents`).
- **Official public links:** `url()` builds direct links to public court and legislation websites across 16 jurisdictions when the link is unambiguous; see [`docs/publishers.md`](docs/publishers.md).

## Registry & tests

- **Court and reporter tables:** Maintained in [`crates/common-law-cite/registry/`](crates/common-law-cite/registry/), combining authored Commonwealth/McGill tables with Free Law Project's `reporters-db` and `courts-db` (see the [registry docs](crates/common-law-cite/registry/README.md)).
- **Cross-language tests:** 653 shared test cases in [`conformance/`](conformance/) pass identically across Rust, Python, JavaScript, and the CLI, including tests ported from Free Law Project's [eyecite](https://github.com/freelawproject/eyecite).

## Install

Download prebuilt packages for Python (3.9+), JavaScript/Node, and the CLI from [GitHub Releases](https://github.com/eliziff/common-law-cite/releases), or build directly from this repository.

## License

MIT ([LICENSE](LICENSE)). Includes data derived from Free Law Project's `eyecite`, `reporters-db`, and `courts-db` under the BSD 2-Clause License (see [NOTICE](NOTICE)).

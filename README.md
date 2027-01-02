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

Tested on **2,248 public legal documents** (`110 MB`) across 23 jurisdictions (`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`):

| Metric | Result |
|---|---:|
| **Speed** | **~1,500–2,000 docs/sec** on a laptop (~1s for all 2,248 docs); optional built-in ML adds **< 0.3 ms/doc** |
| **Case citations found** | **95.6%** overall (`98.8%` reported cases, `98.0%` neutral citations) |
| **Statutes & regulations found** | **94.7%** of formal citations (`99.2%` chapter statutes, `98.3%` codes & regulations); **82.0%** across all mentions |
| **Journal articles & books found** | **93.0%** of journal articles; **78.4%** of books |
| **Formal citation precision** | **95.0%** cleanly identify the authority (**99.4%** match a real citation; **99.8%** in `safest`) |
| **Resolving `Ibid.`, `Id.`, `supra`, and short names** | **Rules only:** **97.7%** on cases & statutes (**96.5%** overall), leaving ambiguous refs unlinked<br>**+ Built-in ML (optional, 61 KB):** **`+10%`** more case/statute links with **0 errors** (`Strict`), **`+21%`** (`Balanced`), or **`+37%`** (`HighRecall`) |
| **Grouping parallel & repeated citations** | **93.2%** grouped at **98.5%** precision |

### Rules vs. built-in ML resolver (`residual-model`)

Deterministic rules skip ambiguous references (`the Act`, `s. 51`, `[45]`, short party names) rather than guess. Enable the optional `residual-model` feature to resolve them with a **61 KB** built-in model that runs locally on CPU — no API calls, no Python, and no external ML runtimes.

Measured on 917 public documents across all 23 jurisdictions (`safest` tier):

| Mode | Case & statute links | Accuracy | All links (incl. books/journals) | Extra time |
|---|---:|---:|---:|---:|
| **Rules only** (default) | `4,547` | **99.7%** | `13,756` (`97.5%`) | `0 ms` |
| **`Strict`** *(ML)* | **`5,001`** (+10%, **0 ML errors**) | **99.7%** | `14,276` (+4%, `97.6%`) | `< 0.3 ms/doc` |
| **`Balanced`** *(ML)* | **`5,490`** (+21%) | **99.5%** | `15,353` (+12%, `97.5%`) | `< 0.3 ms/doc` |
| **`HighRecall`** *(ML)* | **`6,210`** (+37%) | **98.9%** | `17,404` (+27%, `97.0%`) | `< 0.3 ms/doc` |

*(In `safe` tier, `Strict` adds `+369` case & statute links with 0 errors, `Balanced` adds `+694` at `98.6%`, and `HighRecall` adds `+1,221` at `95.9%`.)*

```rust
// Cargo.toml: common-law-cite = { ..., features = ["residual-model"] }
use common_law_cite::{Options, ResidualMode, Tier};

let opts = Options {
    detection_tier: Tier::Safest,
    resolution_tier: Tier::Safest,
    residual_mode: Some(ResidualMode::Strict), // or Balanced, HighRecall
    ..Default::default()
};
let cites = common_law_cite::extract(text, &opts);
```

Per-jurisdiction tables, citation-type breakdowns, licensing, and instructions for scoring other extractors are in [`benchmarks/public/README.md`](benchmarks/public/README.md).

## How it works

Every language binding returns the same JSON shape (defined in [`api.rs`](crates/common-law-cite/src/api.rs) and [`common-law-cite-model`](crates/common-law-cite-model/src/lib.rs), with TypeScript types included in the npm package).

- **Separate form and authority:** Each citation records *how* it appears (`form`: `full`, `short`, `supra`, `ibid`, `reference`) separately from *what* it cites (`authority`: `case`, `statute`, `regulation`, `constitution`, `treaty`, `journal`, `book`, `webpage`, etc.).
- **No silent guessing between jurisdictions:** By default, no jurisdiction takes priority. Shared abbreviations (like `SCR` in Canada and India) stay marked ambiguous unless context or an explicit `jurisdictionPriority` (e.g. `["ca"]` or `["us"]`) resolves them.
- **Adjustable strictness & optional ML:** `detectionTier` and `resolutionTier` let you trade recall for caution (`safest`, `safe`, `moderate`, `aggressive`), and `residual_mode` (`Strict`, `Balanced`, `HighRecall`, `Custom`) turns on the built-in 61 KB local ML resolver for ambiguous references.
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

# common-law-cite

A fast legal citation extractor, resolver, and formatter covering 23 common-law, mixed, and international jurisdictions, available for Rust, Python, JavaScript/TypeScript, and the command line.

Given a judgment, brief, contract, or article, it finds citations to cases, statutes, regulations, treaties, journals, books, and web sources; parses their parts and pinpoints; groups parallel citations; resolves `Ibid.`, `Id.`, `supra`, and short names back to the right authority; formats citations (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`, `sal`, `salj`, `ili`, `pulp`); builds links to official public databases; and annotates plain text or HTML.

[Try the live browser demo](https://eliziff.github.io/common-law-cite/) — paste a document to extract its citations and build a table of authorities locally in your browser (nothing is uploaded).

## Accuracy & speed

Benchmarked on **2,248 public legal documents** (`110 MB`) across 23 jurisdictions (`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`):

| What it does | Result |
|---|---|
| **Speed** | **~1,800 docs/sec** on a laptop (~1 second for all 2,248 docs) |
| **Cases found** | **98.8%** reported cases · **98.0%** neutral citations *(95.6% incl. unreported dockets)* |
| **Statutes & regulations found** | **99.2%** chapter statutes · **98.3%** codes & regs *(94.7% all formal)* |
| **Journals & books found** | **93.0%** journals · **78.4%** books |
| **Precision (formal citations)** | **99.4%** real citations (**99.8%** in `safest`) |
| **Grouping parallel citations** | **93.2%** grouped at **98.5%** precision |

**Resolving `Ibid.`, `Id.`, `supra`, and short names** (`the Act`, `s. 51`, `[45]`, short case names) — rules vs. the optional **61 KB** built-in ML model (runs locally on CPU, no APIs or external runtimes):

| Mode | Case & statute accuracy | Extra links found | All links (incl. books & journals) | Speed |
|---|---:|---:|---:|---:|
| **Rules only** *(default)* | **99.7%** | baseline | **97.5%** accuracy | ~1,800 docs/sec |
| **+ ML (`Strict`)** | **99.7%** *(0 ML errors)* | **+10%** | **97.6%** *(+4% links)* | ~1,200 docs/sec |
| **+ ML (`Balanced`)** | **99.5%** | **+21%** | **97.5%** *(+12% links)* | ~1,200 docs/sec |
| **+ ML (`HighRecall`)** | **98.9%** | **+37%** | **97.0%** *(+27% links)* | ~1,200 docs/sec |

*Linking comparison measured in `safest` tier across 917 public documents from all 23 jurisdictions. In `safe` tier, `Strict` adds `+6%` case & statute links with 0 errors (`Balanced` `+12%` at `98.9%`, `HighRecall` `+21%` at `98.4%`). Per-jurisdiction tables, citation-type breakdowns, and licensing are in [`benchmarks/public/README.md`](benchmarks/public/README.md).*

## Quick start

**Rust**
```rust
let cites = common_law_cite::extract("R v Jordan, 2016 SCC 27 at para 105.", &Default::default());
assert_eq!(cites[0].span.text, "2016 SCC 27");

// Optional built-in ML resolver (enable feature = ["residual-model"]):
let opts = common_law_cite::Options {
    residual_mode: Some(common_law_cite::ResidualMode::Strict), // or Balanced, HighRecall
    ..Default::default()
};
let cites = common_law_cite::extract(text, &opts);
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

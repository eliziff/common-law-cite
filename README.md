# common-law-cite

A fast deterministic legal citation engine in Rust for common law jurisdictions.

It finds citations, classifies them, parses their parts, groups parallel
citations, resolves short forms, `supra`, `ibid`/`Id.` and case-name
references, gives each authority a stable identity key, formats citations across
citation guides (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`), links
them to public sources (CanLII, Justice Laws, CourtListener, Cornell LII, eCFR,
Congress.gov, GovInfo, Find Case Law, legislation.gov.uk, BAILII, Irish Statute Book,
AustLII, NZLII, legislation.govt.nz, SAFLII, HKLII, Hong Kong e-Legislation,
eLitigation, PacLII, Kenya Law, TanzLII, MalawiLII, NigeriaLII, CommonLII, EUR-Lex)
and annotates text or HTML.

`common-law-cite` covers 23 common-law, mixed, and international jurisdictions out of the box
(`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`)
with separate detection and resolution safety tiers (`safest`, `safe`, `moderate`, `aggressive`)
and bindings for Rust, Python (abi3), WebAssembly/JS, and CLI.

[Try the live browser demo](https://eliziff.github.io/common-law-cite/) — paste a brief to get a copy-pastable table of authorities (runs locally in WebAssembly).

## Benchmarks

Measured on openly licensed legal documents (full extract + resolve, scoped by document jurisdiction).

### All 23 jurisdictions (`2,005` public docs, `97.7 MB`)

| | Result |
|---|---:|
| **Speed** (`bench_speed`, release) | **574 docs/s** single-threaded (`28.0 MB/s`); **2,003 docs/s** on 8 threads (`97.6 MB/s`, up to `130.5 MB/s` with `extract_into` scratch reuse) |
| **Full case citations found** | **96.2%** (`38,805 / 40,351`; all 23 jurisdictions ≥ 90.6%) |
| **Formal legislation citations found** | **96.5%** (`7,123 / 7,385`; **82.1%** across all legislation mentions) |
| **Journal articles found** (full cites) | **94.1%** (`2,987 / 3,173`) |
| **Books found** (full cites) | **77.7%** (`2,400 / 3,089`) |
| **Locatable citation precision** (`51,112` neutral, reporter, statute, code, ECLI, URL cores) | **94.5%** core locator usable (**99.0%** overlap; **1.5%** core boundary error; **1.0%** no gold overlap) |
| **Short-form linking accuracy** (`ibid`, `Id.`, `supra`, short names, when linked) | **99.0%** (`50,796` right, `527` wrong; all 23 jurisdictions ≥ 98.2%) |
| **Detected short forms left unlinked** | **37.0%** (`63.0%` linked) |
| **Parallel & repeated citations grouped to one authority** | **94.7%** (`12,399 / 13,095`) |

<details>
<summary>Citation-type recall & precision decomposition</summary>

#### Primary recall by citation subtype (`1,007` sub-tagged gold docs)

| Citation subtype | Found | Recall |
|---|---:|---:|
| Reported cases (`[2016] 1 SCR 631`, `410 U.S. 113`) | `14,073 / 14,217` | **99.0%** |
| Neutral citations (`2016 SCC 27`, `[2020] UKSC 1`) | `4,136 / 4,197` | **98.5%** |
| Docket-cited unreported decisions (`Case No. ...`, `Writ Petition ...`) | `2,718 / 2,902` | **93.7%** |
| Date/court-only unreported & foreign civil-law rulings | `587 / 743` | **79.0%** |
| Chapter statutes (`R.S.C. 1985, c. C-46`, `Cap. 32`) | `1,194 / 1,201` | **99.4%** |
| Codes & regulation series (`42 U.S.C. § 1983`, `SOR/2000-187`) | `845 / 854` | **99.0%** |
| Numbered Acts & instruments (`Act No. 23 of 1979`, `2000 No 24`) | `1,882 / 1,970` | **95.5%** |

#### Precision breakdown across all `195,367` predictions (`2,005` docs)

| Prediction class | Total | All 4 fields exact | Core exact (style/pin differs) | Core inside wider gold `<cite>` | Core boundary mismatch | Non-`<cite>` field overlap | No gold overlap |
|---|---:|---:|---:|---:|---:|---:|---:|
| **Locatable cores** (neutral, reporter, CanLII, statute, code, ECLI, URL) | `51,112` | `65.6%` | `13.6%` | `15.3%` | `1.5%` | `3.0%` | `1.0%` |
| **Dockets** (court files & unreported case numbers) | `7,692` | `31.3%` | `13.6%` | `45.9%` | `2.3%` | `1.5%` | `5.4%` |
| **Named works, short forms & references** | `136,563` | `75.6%` | `4.0%` | `3.5%` | `1.7%` | `13.7%` | `1.5%` |
| **All predictions** | `195,367` | `71.2%` | `6.9%` | `8.2%` | `1.7%` | `10.4%` | `1.5%` |

*Notes:* "All 4 fields exact" requires simultaneous character-exact matches on `name`, `cite`, `pin`, and `short` on the same prediction. "Core inside wider gold `<cite>`" covers cases where the engine extracts the exact URL or database identifier inside a wider bibliographic `<cite>` span in gold (still deterministically locatable). Most non-overlapping dockets (`5.4%`) and URLs are unannotated proceeding headers or web links. On the `86` US documents (`4,295` locatable cores), **97.7%** are core-usable and **99.6%** overlap gold (`0.4%` non-overlapping).

</details>

<details>
<summary>Per-jurisdiction breakdown (83–88 public docs each)</summary>

| Jurisdiction | Docs | Full case citations | Formal legislation | Linking accuracy | Left unlinked | Parallel & authority grouping |
|---|---:|---:|---:|---:|---:|---:|
| Australia (`au`) | 88 | 98.0% | 96.2% | 99.7% | 29.5% | 98.7% |
| Bangladesh (`bd`) | 88 | 93.6% | 88.5% | 99.1% | 37.4% | 96.5% |
| Canada (`ca`) | 88 | 98.6% | 95.3% | 98.9% | 35.0% | 97.6% |
| Caribbean (`carib`) | 88 | 97.3% | 98.0% | 98.8% | 33.8% | 91.8% |
| Hong Kong (`hk`) | 86 | 97.2% | 98.0% | 99.3% | 31.1% | 93.5% |
| Ireland (`ie`) | 87 | 96.3% | 91.4% | 98.7% | 36.8% | 95.0% |
| India (`in`) | 88 | 97.7% | 97.8% | 99.2% | 49.3% | 95.8% |
| International (`int`) | 88 | 96.5% | 93.5% | 98.8% | 38.1% | 96.8% |
| Kenya (`ke`) | 87 | 90.6% | 98.0% | 98.2% | 37.4% | 91.5% |
| Sri Lanka (`lk`) | 88 | 92.0% | 93.1% | 99.5% | 36.1% | 97.4% |
| Malawi (`mw`) | 83 | 95.3% | 97.3% | 98.4% | 35.8% | 93.0% |
| Malaysia (`my`) | 88 | 98.5% | 95.2% | 98.8% | 35.4% | 94.2% |
| Nigeria (`ng`) | 88 | 96.9% | 96.4% | 98.4% | 39.7% | 87.8% |
| Northern Ireland (`nir`) | 88 | 93.7% | 86.2% | 98.2% | 46.8% | 97.6% |
| New Zealand (`nz`) | 88 | 96.7% | 93.2% | 99.4% | 33.9% | 98.3% |
| Philippines (`ph`) | 88 | 96.8% | 96.9% | 98.6% | 40.3% | 88.3% |
| Scotland (`sct`) | 88 | 96.7% | 89.5% | 98.9% | 49.3% | 96.7% |
| Singapore (`sg`) | 86 | 95.5% | 97.9% | 99.0% | 40.7% | 97.5% |
| Tanzania (`tz`) | 87 | 94.4% | 99.0% | 98.6% | 38.8% | 89.9% |
| United Kingdom (`uk`) | 86 | 95.6% | 95.6% | 98.9% | 29.8% | 96.9% |
| United States (`us`) | 86 | 96.4% | 96.7% | 99.4% | 23.7% | 93.8% |
| Vanuatu (`vu`) | 88 | 94.8% | 99.4% | 99.0% | 37.7% | 96.5% |
| South Africa (`za`) | 85 | 96.5% | 97.5% | 99.3% | 37.6% | 94.5% |

</details>

Reproduce from the repository root (see [`benchmarks/public/README.md`](benchmarks/public/README.md) to score any extractor against the same gold set):

```sh
cargo run --release -p common-law-cite-cli --bin gold-packets -- score \
  --gold benchmarks/public/gold/version3 \
  --manifest benchmarks/public/manifests \
  --corpus-root benchmarks/public/text --scoped
cargo run --release -p common-law-cite --example bench_speed -- --full-only --threads 1
```

## eyecite compatibility

US citation handling builds on Free Law Project's
[eyecite](https://github.com/freelawproject/eyecite), `reporters-db`, and
`courts-db`: eyecite's own test suite is ported into the conformance suite,
`common_law_cite.eyecite` provides a drop-in Python compatibility layer, and a
weekly job tracks upstream updates. See [`benchmarks/public/README.md`](benchmarks/public/README.md)
for evaluating any extractor on the public US subset.

| eyecite | common-law-cite |
|---|---|
| `get_citations(text)` | `extract(text)` |
| `resolve_citations(cites)` | `extract(text, resolve=True)` / `resolve(...)` |
| `annotate_citations(text, cites)` | `annotate(text, ...)` |
| `clean_text(text, steps)` | `clean(text, steps)` |

## Install

The source repository builds standalone (Rust crates, Python wheel/source
distribution, and JavaScript/WebAssembly tarball). Until registry releases are
certified, install the Python and JavaScript artifacts from the matching
[GitHub release](https://github.com/eliziff/common-law-cite/releases), and pin
Rust consumers to that release commit. All three bindings use the same engine
source and embedded citation data.

Python wheels are abi3 (one wheel per platform for every CPython ≥ 3.9) for
manylinux, musllinux, macOS and Windows.

## Quick start

Rust:

```rust
let citations = common_law_cite::extract("R v Jordan, 2016 SCC 27 at para 105.", &Default::default());
assert_eq!(citations[0].span.text, "2016 SCC 27");
```

Python:

```python
import common_law_cite

for c in common_law_cite.extract("See R v Jordan, 2016 SCC 27 at para 5. Ibid at para 7.")["citations"]:
    print(c["form"], c["authority"], c["span"]["text"], c.get("antecedent"))

common_law_cite.key_for_text("R v Jordan, 2016 SCC 27")["key"]     # '4:neutral:2016:scc:27'
common_law_cite.format("R. v. Jordan, 2016 SCC 27, para. 5")       # McGill form
common_law_cite.format(pinpoint={"kind": "paragraph", "locators": [{"first": "12", "last": "14"}]})
common_law_cite.annotate(text, before='<a href="{url}">', after="</a>")["text"]
```

Every API method is a function under its snake-case name; a positional argument is the request's `text`, keyword
arguments and option names are the API's in snake case, and offsets are Python string indices.

For `eyecite`-shaped calls, use `common_law_cite.eyecite` (enables `eyeciteCompat: true` and defaults to `jurisdiction_priority=["us"]`; exposes
`get_citations`, `resolve_citations`, `annotate_citations`, `clean_text`, `FullCaseCitation`, `ShortCaseCitation`,
`FullLawCitation`, `FullJournalCitation`, `IdCitation`, `SupraCitation`, `ReferenceCitation`, `UnknownCitation`,
`Resource`, and `Metadata`). The same `eyeciteCompat: true` option is also available directly in Rust (`Options::eyecite_compat`), CLI, and WebAssembly/JS to align `span`/`fullSpan` conventions (`supra`/`Id.` pinpoints, parallel leader starts, and trailing explanatory parentheticals) with `eyecite`:

```python
from common_law_cite import eyecite

cites = eyecite.get_citations("Roe v. Wade, 410 U.S. 113, 115 (1973). Id. at 116.")
groups = eyecite.resolve_citations(cites)
```

JavaScript (Node and Deno load the WebAssembly synchronously; browsers and
extensions call `init()` once):

```js
import { init, api } from "common-law-cite";
await init(); // no-op under Node/Deno
const [citation] = api.extract(text).citations;
text.slice(citation.span.start, citation.span.end); // offsets are UTF-16 code units
api.keyForText("R v Jordan, 2016 SCC 27").key;
```

`api`'s every property is the API method of that name; a string argument is the request's `text`.

In a Manifest V3 extension, allow WebAssembly compilation in extension pages:
`"content_security_policy": {"extension_pages": "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'"}`,
and pass `init()` the URL of `common_law_cite_wasm_bg.wasm` from
`chrome.runtime.getURL(...)` if your bundler moves it. The entry point has no
top-level `await`, so it also loads in a service worker.

CLI (JSON out; reads files or stdin):

```sh
common-law-cite extract opinion.txt --pretty --request '{"offsetUnit": "char"}'
common-law-cite keyForText - < note.txt
common-law-cite format notes/*.txt --request '{"language": "fr"}'
common-law-cite url brief.txt --request '{"anchor": true}'
common-law-cite annotate page.txt --raw --request '{"before": "<a href=\"{url}\">", "after": "</a>"}'
common-law-cite registry --request '{"table": "courts", "surface": "FCA"}'
common-law-cite batch < requests.jsonl                  # one process, many calls, JSON Lines
```

The first argument is any API method; each input file is the request's `text`. `--jsonl` treats each input line as
`{"text": ...}`; `--raw` prints a `{text}` response's text; `batch` answers
`{"id", "method", "request"}` lines with `{"id", "result"}` or `{"id", "error"}`
lines. For throughput, send several independent requests without waiting between
lines and drain stdout concurrently. The engine reads ahead within a bounded
window and returns replies in input order. A single request gets a reply even
while stdin stays open. `registerExtents` affects only subsequent requests.

## One JSON API

Every binding is a thin layer over
[`common_law_cite::api::call(method, request_json)`](crates/common-law-cite/src/api.rs),
so all of them accept the same requests and return the same JSON. Each method's request and response are the types
`api.rs` declares for it (`ExtractRequest` and `ExtractResponse`, `ResolveRequest`, `FormatRequest`, …), and
`Options` documents each extraction option; the npm package carries their TypeScript declarations. Unknown keys are
errors, which are `{code, message}` with `code` `unknown_method`, `invalid_request` or `invalid_offset`.

## The model: form × authority

eyecite encodes two questions in one class hierarchy. common-law-cite answers
them separately, so Commonwealth forms fit without new classes:

* `form` — how the text refers to the authority: `full`, `short`, `supra`,
  `ibid`, `reference`, `unknown`.
* `authority` — what is cited: `case`, `statute`, `regulation`,
  `constitution`, `court_rule`, `treaty`, `bill`, `debate`,
  `parliamentary_paper`, `government_document`, `journal`, `book`,
  `book_chapter`, `webpage`, `unknown`.
* `format` — the shape of the core: `neutral`, `reporter`, `can_lii`,
  `database`, `docket`, `statute_volume`, `regulation_series`, `code`,
  `publication`, `url`.

Each citation carries `span` (the core), `fullSpan` (style through
court and date parentheticals, excluding trailing explanations), `style`, `signal`, `parties`, `fields` (year, volume,
reporter, reporterCanonical, page, number, series, chapter, section, note, ...),
`court` (registry id), `jurisdiction`, `language`, `pinpoints` (kind, first,
last), `parentheticals`, `history`, `parallelGroup`, `antecedent` and `key`.
`parties` is the shared parsed name record; either side may be null.
Bindings and resolution use it directly, without reparsing the styled extent.
Every request and response shape is a Rust type ([`common-law-cite-model`](crates/common-law-cite-model/src/lib.rs) for the
citation, `api.rs` for the requests); the npm package carries their TypeScript declarations, generated from them.
`schemaVersion` (5) versions the citation shape: breaking changes bump it; new optional properties do not.

### eyecite → common-law-cite

| eyecite | common-law-cite |
|---|---|
| `get_citations(text)` | `extract(text)` |
| `FullCaseCitation` | `form: full`, `authority: case` |
| `ShortCaseCitation` | `form: short`, `authority: case` |
| `FullLawCitation` | `form: full`, `authority: statute` / `regulation` / ... |
| `FullJournalCitation` | `form: full`, `authority: journal` |
| `SupraCitation` | `form: supra` (also `above n 4`, `(n 4)`) |
| `IdCitation` | `form: ibid` (also `Ibid`) |
| `ReferenceCitation` | `form: reference` |
| `UnknownCitation` | `form: unknown` |
| `groups["volume" / "reporter" / "page"]` | `fields.volume` / `fields.reporter` / `fields.page` |
| `corrected_reporter()` | `fields.reporterCanonical` |
| `groups["title" / "chapter" / "section"]` (laws) | `fields.volume` / `fields.chapter` / `fields.section`, series in `fields.series` |
| `metadata.pin_cite` | `pinpoints[]` (`kind`, `first`, `last`, `span`) |
| `metadata.parenthetical` | `parentheticals[]` with `kind: explanatory` |
| `metadata.year`, `metadata.court` | `fields.year`, `court.id` (courts-db ids for US courts) |
| `metadata.plaintiff` / `defendant` | `parties.plaintiff` / `parties.defendant` |
| `span()` / `full_span()` | `span` / `fullSpan` (for `Id.`, `supra` and references eyecite's `span()` is our `fullSpan`) |
| `resolve_citations()` | `antecedent` on each back reference (`resolve: true`) |
| `annotate_citations()` | `annotate` (exact offset map from `clean`, no diffing) |
| `clean_text(text, steps)` | `clean` with the same step names |
| hash of a `Resource` | `key` (versioned, stable across spellings and languages) |

## Offsets

The Rust API reports UTF-8 byte offsets. The JSON API converts every offset
(spans, pinpoints, parentheticals, history, and `notes`/`annotations` in
requests) to the requested `offsetUnit`: `byte`, `char` (Unicode scalar
values, Python string indices) or `utf16` (JavaScript string indices). The CLI defaults to `byte`, the Python binding to `char`, and the npm package to `utf16`.
`span.text` is always the exact substring.

`extract` also returns `sourceParts` for supplied note ranges. Pass those parts
with the citations and notes to a separate `resolve` call; both use the same
offset unit. `detectionTier` and `resolutionTier` each select `safe` (default), `safest`, `moderate` or `aggressive`.

## Registry

Courts, reporters, statute and regulation series, journals and jurisdictions
are JSON data in [`crates/common-law-cite/registry/`](crates/common-law-cite/registry/):
Canadian, Commonwealth and McGill entries are authored; upstream files are
copied without changing their fields or bytes from reporters-db and courts-db at the commits pinned in
[`upstream.lock`](upstream.lock). Read it with `registry` (`{table, surface}`
returns every entry a surface names, preferred first — `FCA` is the Federal
Court of Appeal before the Federal Court of Australia). Schema v4 exposes the
upstream `laws` table and original field shapes. See the
[registry contract](crates/common-law-cite/registry/README.md) for source identity,
optional extensions and compiled matching records.

## Identity keys

`key` identifies an authority, not a spelling: `2015 SCC 5` and `2015 CSC 5`
share `4:neutral:2015:scc:5`; `RSC 1985, c C-46` and `LRC 1985, ch C-46` share
`4:statute:ca:rsc:1985:c-46` (the leading number is `keyVersion`). The grammar is a durable contract that changes
only with `keyVersion`; see the [`key` module documentation](crates/common-law-cite/src/key.rs).

Reporter keys include their registry id and edition. They preserve the year
when the report's volume numbering resets annually. Incomplete or ambiguous
citations have no key.

Code keys retain captured chapters, subjects, acts and other identifying fields.
Source-edition alternatives remain available when a date or contextual reading
does not select one; unresolved editions do not acquire keys or authority merges.

Known reporter parallels share their canonical authority's key. `alias` reports
the canonical citation and evidence-record ids from
[`registry/aliases.json`](crates/common-law-cite/registry/aliases.json), which
preserves every original A2AJ alias record and the source-backed corrections.
Unresolved records remain available for inspection and do not create links.

Applications with installed source indexes can pass their complete alias
closures to `resolve` as `aliasGroups: [{index, keys}]`. The engine checks that
each closure is reciprocal before grouping cases and resolving their
references. Conflicting closures or contradictory citation identities remain
separate with a `source_alias_conflict` reason. Retrieval stays with the caller;
the engine performs no database or network access.

Both the library and the CLI default to neutral jurisdiction priority (`[]`).
When an abbreviation is shared across jurisdictions (for example `SCR` between Canada
and India, or `OR` vs `Or.`), competing readings remain in `interpretations` with
`ambiguous_registry` unless citation form or an explicit court resolves them. Pass
`jurisdictionPriority: ["ca"]`, `["us"]`, or `["au", "ca"]` (Python: `jurisdiction_priority`)
to break ties in favor of a jurisdiction. Explicit court evidence takes precedence over
this order; equal-ranked meanings remain unresolved. A priority never repairs a
conflicting source alias.

## Conformance

[`conformance/`](conformance/) holds **639** language-neutral JSON cases run by the
one runner (`cargo test -p common-law-cite-cli --test conformance`) through the Rust API, the CLI, the Python binding
and the npm package (`CONFORMANCE_BATCH`), so every binding is held
to the same behavior. All **639** cases pass with **0 pending** (**224** ported `eyecite` cases match verbatim and **64** are locked with explicit `divergence` notes; see [`conformance/README.md`](conformance/README.md)).

## Staying current with upstream

The build compiles the US extractors from the registry's pinned reporters-db
tables (`registry/upstream/reporters-db`) using Eyecite's extractor construction,
so a sync updates them with nothing else to regenerate. They retain named captures, exact and variant edition candidates, original dates,
and prefilter strings. Runtime discovery compiles only the extractors selected
by the shared whitespace-insensitive prefilter. Citation fields expose these
source records separately from registry corrections.

The weekly `upstream` workflow moves the pins, re-ports eyecite's tests and runs the differential harness; see
[CONTRIBUTING.md](CONTRIBUTING.md).

## Public source links

`url()` maps full citations to public case law and legislation portals across 16 jurisdictions when the target URL is deterministic, and returns `null` when a citation is ambiguous or a portal uses opaque database IDs. On the 1,637-document public benchmark (scoped by jurisdiction), `url()` links **93.2%** (`5,468 / 5,867`) of neutral and CanLII case citations across all 23 jurisdictions and **94.6%** (`2,622 / 2,773`) of US locatable primary citations (`97.4%` of US reporters, `96.6%` of `C.F.R.`). See [`docs/publishers.md`](docs/publishers.md) for the full list of supported portals, measured coverage, `jurisdictionPriority` scoping rules, and unsupported portals.

## Public benchmark

[`benchmarks/public/`](benchmarks/public/) contains **4,485 openly licensed, born-digital legal documents** across 23 jurisdictions (`2,005` annotated in `gold/version3`: 83–88 per jurisdiction). Upstream provenance, source attributions, and per-document open licenses (public domain / statutory judgment exclusions, OGL v3.0, EU Open Data, `CC BY 4.0`, and 30 disclosed `CC BY-SA 4.0` rows) are documented in [`benchmarks/public/README.md`](benchmarks/public/README.md) and recorded per row in `benchmarks/public/manifests/*.jsonl`. Restricted-license documents (such as TNA Open Justice Licence or `CC BY-NC`/`ND` items) are excluded from the public repository and kept only in gitignored local storage.

## License

MIT (see [LICENSE](LICENSE)). The registry and grammar include data derived
from Free Law Project's eyecite, reporters-db and courts-db under the BSD
2-Clause License; see [NOTICE](NOTICE), which ships with every package.

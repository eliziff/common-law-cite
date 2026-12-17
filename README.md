# common-law-cite

A fast deterministic legal citation engine in Rust for common law jurisdictions.

It finds citations, classifies them, parses their parts, groups parallel
citations, resolves short forms, `supra`, `ibid`/`Id.` and case-name
references, gives each authority a stable identity key, formats citations across
citation guides (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`), links
them to public sources (CanLII, Justice Laws, CourtListener, Find Case Law,
legislation.gov.uk, BAILII, Irish Statute Book, AustLII, NZLII,
legislation.govt.nz, SAFLII, HKLII, eLitigation, PacLII, EUR-Lex) and annotates
text or HTML.

`common-law-cite` covers 23 common-law, mixed, and international jurisdictions out of the box
(`au`, `bd`, `ca`, `carib`, `hk`, `ie`, `in`, `int`, `ke`, `lk`, `mw`, `my`, `ng`, `nir`, `nz`, `ph`, `sct`, `sg`, `tz`, `uk`, `us`, `vu`, `za`)
with separate detection and resolution safety tiers (`safest`, `safe`, `moderate`, `aggressive`)
and bindings for Rust, Python (abi3), WebAssembly/JS, and CLI.

[Try the live browser demo](https://eliziff.github.io/common-law-cite/) — paste a brief to get a copy-pastable table of authorities (runs locally in WebAssembly).

## Benchmarks

Measured single-threaded on openly licensed legal documents (full extract + resolve).

### All 23 jurisdictions (`1,257` public docs, `63.9 MB`)

| | Result |
|---|---:|
| **Speed** | **201 docs/s** (`10.2 MB/s`) |
| **Full case citations found** | **90.5%** |
| **Formal legislation citations found** | **86.3%** |
| **Short-form linking accuracy** (`ibid`, `Id.`, `supra`, short names, when linked) | **98.5%** (`26,054` right, `387` wrong) |
| **Detected short forms left unlinked** | **45.8%** (`54.2%` linked) |
| **Parallel & repeated citations grouped to one authority** | **89.6%** |

<details>
<summary>Per-jurisdiction breakdown (32–64 public docs each)</summary>

| Jurisdiction | Docs | Full case citations | Formal legislation | Linking accuracy | Left unlinked | Parallel & authority grouping |
|---|---:|---:|---:|---:|---:|---:|
| Australia (`au`) | 64 | 96.4% | 87.1% | 99.5% | 41.3% | 95.9% |
| Bangladesh (`bd`) | 33 | 90.2% | 90.9% | 99.8% | 49.6% | 92.3% |
| Canada (`ca`) | 64 | 96.8% | 87.4% | 99.1% | 36.5% | 93.3% |
| Caribbean (`carib`) | 64 | 84.8% | 89.3% | 96.1% | 55.3% | 88.9% |
| Hong Kong (`hk`) | 64 | 89.9% | 94.1% | 99.8% | 36.8% | 92.8% |
| Ireland (`ie`) | 64 | 90.2% | 94.2% | 97.6% | 51.3% | 90.7% |
| India (`in`) | 64 | 87.4% | 86.8% | 98.8% | 52.5% | 94.8% |
| International (`int`) | 64 | 92.4% | 74.1% | 98.7% | 48.4% | 88.1% |
| Kenya (`ke`) | 64 | 80.5% | 76.0% | 98.8% | 54.4% | 86.6% |
| Sri Lanka (`lk`) | 34 | 85.8% | 96.0% | 100.0% | 52.5% | 86.3% |
| Malawi (`mw`) | 33 | 88.5% | 86.4% | 95.9% | 61.0% | 86.2% |
| Malaysia (`my`) | 64 | 93.6% | 83.3% | 98.9% | 42.3% | 86.8% |
| Nigeria (`ng`) | 64 | 88.4% | 80.8% | 97.0% | 54.8% | 75.7% |
| Northern Ireland (`nir`) | 33 | 92.9% | 68.9% | 98.3% | 60.3% | 96.0% |
| New Zealand (`nz`) | 64 | 88.6% | 78.7% | 98.2% | 34.6% | 95.9% |
| Philippines (`ph`) | 64 | 87.6% | 80.6% | 96.3% | 50.6% | 89.3% |
| Scotland (`sct`) | 32 | 91.1% | 96.0% | 98.5% | 57.6% | 96.2% |
| Singapore (`sg`) | 64 | 89.0% | 86.5% | 98.7% | 50.1% | 93.0% |
| Tanzania (`tz`) | 34 | 89.0% | 95.0% | 98.7% | 49.8% | 87.4% |
| United Kingdom (`uk`) | 64 | 90.2% | 69.6% | 98.9% | 38.6% | 89.5% |
| United States (`us`) | 64 | 94.8% | 93.6% | 97.8% | 28.9% | 82.3% |
| Vanuatu (`vu`) | 34 | 95.1% | 91.6% | 98.7% | 52.8% | 78.8% |
| South Africa (`za`) | 64 | 90.6% | 87.8% | 99.4% | 43.8% | 90.4% |

</details>

### US comparison vs `eyecite` (`64` public US docs, `2.55 MB`)

| | `common-law-cite` | `eyecite` 2.7.8 |
|---|---:|---:|
| **Speed** | **181 docs/s** (`7.22 MB/s`, **42× faster**) | 4.3 docs/s (`0.17 MB/s`) |
| **Full case citations found** | **94.8%** | 90.0% |
| **Statute & code citations found** (e.g. `42 U.S.C. § 1983`) | **93.6%** | 84.4% |
| **All legislation mentions** (incl. titled Acts, rules, sections) | **62.8%** | 33.5% |
| **Journal articles found** (full cites) | **70.7%** | 20.6% |
| **Short-form linking accuracy** (when linked) | **97.8%** (`1,706` right, `39` wrong) | 88.6% (`720` right, `93` wrong) |
| **Detected short forms left unlinked** | **28.9%** (`71.1%` linked) | 49.6% (`50.4%` linked) |

Reproduce with `gold-packets score`, [`tools/eyecite-gold.py`](tools/eyecite-gold.py), and `bench_speed`.

## eyecite compatibility

The US behavior is a superset of Free Law Project's
[eyecite](https://github.com/freelawproject/eyecite): eyecite's own test suite
is ported into the conformance suite, and a weekly job diffs the engine
against the latest eyecite, reporters-db and courts-db.

| eyecite | legal-citations |
|---|---|
| `get_citations(text)` | `extract(text)` |
| `resolve_citations(cites)` | `extract(text, resolve=True)` / `resolve(...)` |
| `annotate_citations(text, cites)` | `annotate(text, ...)` |
| `clean_text(text, steps)` | `clean(text, steps)` |

## Install

The source repository builds the Rust crates, Python wheel/source distribution,
and JavaScript/WebAssembly tarball. Until registry releases are certified, install
the Python and JavaScript artifacts from the matching
[GitHub release](https://github.com/eliziff/common-law-cite/releases), and pin
Rust consumers to that release commit. All three bindings use the same engine
source and embedded citation data.

Python wheels are abi3 (one wheel per platform for every CPython ≥ 3.9) for
manylinux, musllinux, macOS and Windows.

## Quick start

Rust:

```rust
let citations = legal_citations::extract("R v Jordan, 2016 SCC 27 at para 105.", &Default::default());
assert_eq!(citations[0].span.text, "2016 SCC 27");
```

Python:

```python
import legal_citations

for c in legal_citations.extract("See R v Jordan, 2016 SCC 27 at para 5. Ibid at para 7.")["citations"]:
    print(c["form"], c["authority"], c["span"]["text"], c.get("antecedent"))

legal_citations.key_for_text("R v Jordan, 2016 SCC 27")["key"]     # '4:neutral:2016:scc:27'
legal_citations.format("R. v. Jordan, 2016 SCC 27, para. 5")       # McGill form
legal_citations.format(pinpoint={"kind": "paragraph", "locators": [{"first": "12", "last": "14"}]})
legal_citations.annotate(text, before='<a href="{url}">', after="</a>")["text"]
```

Every API method is a function under its snake-case name; a positional argument is the request's `text`, keyword
arguments and option names are the API's in snake case, and offsets are Python string indices.

JavaScript (Node and Deno load the WebAssembly synchronously; browsers and
extensions call `init()` once):

```js
import { init, api } from "legal-citations";
await init(); // no-op under Node/Deno
const [citation] = api.extract(text).citations;
text.slice(citation.span.start, citation.span.end); // offsets are UTF-16 code units
api.keyForText("R v Jordan, 2016 SCC 27").key;
```

`api`'s every property is the API method of that name; a string argument is the request's `text`.

In a Manifest V3 extension, allow WebAssembly compilation in extension pages:
`"content_security_policy": {"extension_pages": "script-src 'self' 'wasm-unsafe-eval'; object-src 'self'"}`,
and pass `init()` the URL of `legal_citations_wasm_bg.wasm` from
`chrome.runtime.getURL(...)` if your bundler moves it. The entry point has no
top-level `await`, so it also loads in a service worker.

CLI (JSON out; reads files or stdin):

```sh
legal-citations extract opinion.txt --pretty --request '{"offsetUnit": "char"}'
legal-citations keyForText - < note.txt
legal-citations format notes/*.txt --request '{"language": "fr"}'
legal-citations url brief.txt --request '{"anchor": true}'
legal-citations annotate page.txt --raw --request '{"before": "<a href=\"{url}\">", "after": "</a>"}'
legal-citations registry --request '{"table": "courts", "surface": "FCA"}'
legal-citations batch < requests.jsonl                  # one process, many calls, JSON Lines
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
[`legal_citations::api::call(method, request_json)`](crates/legal-citations/src/api.rs),
so all of them accept the same requests and return the same JSON. Each method's request and response are the types
`api.rs` declares for it (`ExtractRequest` and `ExtractResponse`, `ResolveRequest`, `FormatRequest`, …), and
`Options` documents each extraction option; the npm package carries their TypeScript declarations. Unknown keys are
errors, which are `{code, message}` with `code` `unknown_method`, `invalid_request` or `invalid_offset`.

## The model: form × authority

eyecite encodes two questions in one class hierarchy. legal-citations answers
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
Every request and response shape is a Rust type ([`legal-citations-model`](crates/legal-citations-model/src/lib.rs) for the
citation, `api.rs` for the requests); the npm package carries their TypeScript declarations, generated from them.
`schemaVersion` (4) versions the citation shape: breaking changes bump it; new optional properties do not.

### eyecite → legal-citations

| eyecite | legal-citations |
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
values, Python string indices) or `utf16` (JavaScript string indices). The
Python binding and the CLI default to `char`, the npm package to `utf16`.
`span.text` is always the exact substring.

`extract` also returns `sourceParts` for supplied note ranges. Pass those parts
with the citations and notes to a separate `resolve` call; both use the same
offset unit. `splitTier` selects `safe` (default), `safest`, `moderate` or `aggressive` linking.

## Registry

Courts, reporters, statute and regulation series, journals and jurisdictions
are JSON data in [`crates/legal-citations/registry/`](crates/legal-citations/registry/):
Canadian, Commonwealth and McGill entries are authored; upstream files are
copied without changing their fields or bytes from reporters-db and courts-db at the commits pinned in
[`upstream.lock`](upstream.lock). Read it with `registry` (`{table, surface}`
returns every entry a surface names, preferred first — `FCA` is the Federal
Court of Appeal before the Federal Court of Australia). Schema v4 exposes the
upstream `laws` table and original field shapes. See the
[registry contract](crates/legal-citations/registry/README.md) for source identity,
optional extensions and compiled matching records.

## Identity keys

`key` identifies an authority, not a spelling: `2015 SCC 5` and `2015 CSC 5`
share `4:neutral:2015:scc:5`; `RSC 1985, c C-46` and `LRC 1985, ch C-46` share
`4:statute:ca:rsc:1985:c-46` (the leading number is `keyVersion`). The grammar is a durable contract that changes
only with `keyVersion`; see the [`key` module documentation](crates/legal-citations/src/key.rs).

Reporter keys include their registry id and edition. They preserve the year
when the report's volume numbering resets annually. Incomplete or ambiguous
citations have no key.

Code keys retain captured chapters, subjects, acts and other identifying fields.
Source-edition alternatives remain available when a date or contextual reading
does not select one; unresolved editions do not acquire keys or authority merges.

Known reporter parallels share their canonical authority's key. `alias` reports
the canonical citation and evidence-record ids from
[`registry/aliases.json`](crates/legal-citations/registry/aliases.json), which
preserves every original A2AJ alias record and the source-backed corrections.
Unresolved records remain available for inspection and do not create links.

Applications with installed source indexes can pass their complete alias
closures to `resolve` as `aliasGroups: [{index, keys}]`. The engine checks that
each closure is reciprocal before grouping cases and resolving their
references. Conflicting closures or contradictory citation identities remain
separate with a `source_alias_conflict` reason. Retrieval stays with the caller;
the engine performs no database or network access.

The CLI defaults to neutral jurisdiction priority, including in batch mode.
The library defaults to Canada first. With that default, a shared abbreviation such as `CLR` or `OR`
takes its Canadian meaning unless the caller passes another order, e.g.
`jurisdictionPriority: ["us"]` or `["au", "ca"]` (Python: `jurisdiction_priority`);
`[]` is neutral. Explicit court evidence takes precedence over this order. `interpretations`
retains competing meanings and explains the selected reading; equal-ranked
meanings remain unresolved. A priority never repairs a conflicting source alias.

## Conformance

[`conformance/`](conformance/) holds language-neutral JSON cases run by the
one runner (`cargo test -p legal-citations-cli --test conformance`) through the Rust API, the CLI, the Python binding
and the npm package (`CONFORMANCE_BATCH`), so every binding is held
to the same behavior. Cases come from eyecite's test suite (ported by running
real eyecite) and from authored Canadian/Commonwealth gold cases. Each case
is `pass` or `pending`; CI fails on a `pass` case that regresses and on a
`pending` case that starts passing, so the pending list only shrinks.

## Staying current with upstream

The build compiles the US extractors from the registry's pinned reporters-db
tables (`registry/upstream/reporters-db`) using Eyecite's extractor construction,
so a sync updates them with nothing else to regenerate. They retain named captures, exact and variant edition candidates, original dates,
and prefilter strings. Runtime discovery compiles only the extractors selected
by the shared whitespace-insensitive prefilter. Citation fields expose these
source records separately from registry corrections.

The weekly `upstream` workflow moves the pins, re-ports eyecite's tests and runs the differential harness; see
[CONTRIBUTING.md](CONTRIBUTING.md).

## Known gaps

- Some CanLII database codes (e.g. `ONLTB`, `ABAER`) are recorded as
  neutral-citation court identifiers, so a neutral citation such as
  `2021 ONLTB 5`, which that body does not issue, is accepted and keyed.
- The French CanLII legislation URL shape (`/fr/.../laws/...`) has not been
  confirmed against CanLII.

## Public benchmark

[`benchmarks/public/`](benchmarks/public/) contains **4,122 openly licensed, born-digital legal documents** across 23 jurisdictions (`1,257` annotated in `gold/version3`: 64 each across the 16 core jurisdictions and 32–34 each across `bd`, `lk`, `mw`, `nir`, `sct`, `tz`, `vu`). Upstream provenance, source attributions, and per-document open licenses (public domain / statutory judgment exclusions, OGL v3.0, EU Open Data, `CC BY 4.0`, and disclosed `CC BY-SA 4.0`) are documented in [`benchmarks/public/README.md`](benchmarks/public/README.md) and recorded per row in `benchmarks/public/manifests/*.jsonl`. Restricted-license documents (such as TNA Open Justice Licence or `CC BY-NC`/`ND` items) are excluded from the public repository and kept only in gitignored local storage for internal testing. Candidate expansion manifests (`128` docs each) are tracked in [`benchmarks/public/manifests-expansion/`](benchmarks/public/manifests-expansion/).

## License

MIT (see [LICENSE](LICENSE)). The registry and grammar include data derived
from Free Law Project's eyecite, reporters-db and courts-db under the BSD
2-Clause License; see [NOTICE](NOTICE), which ships with every package.

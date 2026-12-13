# Inline citation annotations

**Keep this experimental.** The original run predates the internal flag. Opus at high effort produced zero exact documents
on three judgments. All 92 excerpts occurred uniquely on the indicated lines.
Seven rows had no tagged name, citation body or pinpoint. Even the two
documents with valid rows missed sources.

## What the run measured

The run used `claude-opus-5-5` at high effort, one pass per document, with
the original prompt and schema identified by the hashes below. The working tree was based on
`3d6dc41` with local changes. The three saved provider responses report
15,614 output tokens and a combined cost estimate of US$0.742712.
This estimate covers the completed run only.

Each match requires identical source character ranges for all four fields
(`name`, `cite`, `pin`, `short`), including absent fields. Each gold row can
match once. An exact document also requires the same order, roles, authority
types and links, quotation flags and history, allowing authority IDs to be
renumbered. An invalid row fails its document.

| Document | Returned | Invalid | Exact fields before gold review | Exact fields after gold review |
|---|---:|---:|---:|---:|
| us-cl-ndiowa-1964-dfbdcdd2 | 29 | 0 | 26/35 | 27/35 |
| ca-clean-fca-2023-98 | 39 | 0 | 34/45 | 34/45 |
| hk-clean-dis-125173 | 24 | 7 | 11/27 | 13/28 |
| All three | 92 | 7 | 71/107 | 74/108 |

The responses were held fixed. The US source included the court and year
after a page break in *Johnson v. Stevenson*. In the Hong Kong judgment,
the old placement code used the definition of `2014 Judgment` as a later
reference. Paragraph 6 also had two misplaced `D&C` references and paragraph
9 had an omitted one. The two paragraph 6 rows still differ on the pinpoint.
The Canadian response omitted references including `that decision` and
`its decision`. It also grouped Rule 109 with the Federal Courts Rules
where the existing annotations use two rows.

## Regrading the same responses

The table above records the original requirement that each mention occupy
one object. The grader now accepts a pinpoint as a separate reference or
as a field of the adjacent citation when the authority and exact spans agree.
Rule 109 and the Federal Courts Rules therefore both receive credit. The
Canadian result becomes 36/45 and the combined result becomes 76/108.
No other comparison changed.

The three documents were reviewed by use of each source in context.
The scope labels describe the gold. Opus did not predict them.

| How the source was used | US | Canada | Hong Kong | Total |
|---|---:|---:|---:|---:|
| Law, precedent or commentary | 27/27 | 34/35 | 7/7 | 68/69 |
| Record or procedural history of this dispute | 0/8 | 2/10 | 6/21 | 8/39 |

The latter group includes the disputed contract, correspondence in evidence
and earlier decisions in the matter. The one external mismatch was the
Canadian reference "the Rule", where Opus tagged only "Rule". The group
counts measure exact fields, with resolution assessed separately. These
three documents cannot establish performance on unreviewed documents.

Four rejected Hong Kong rows contained no tags, two tagged only a short
form, and one tagged only a history cue. For example, Opus selected the
correct later occurrence of `2014 Judgment`, but left the original
`judgment of 26 June 2014` untagged. No rejected rows were filled in.
The sample was used to review gold and cannot serve as a held-out estimate.

## External citations under the current rubric

The saved responses matched all four character fields on 70 of 71 external
mentions. The US result was 27/27, Canada 36/37 and Hong Kong 7/7. Both formal
Canadian docket citations count as external. The citation ends at T-1417-22,
before the judicial attribution. Opus omitted the article in "the Rule".
Only Hong Kong matched as a complete external document. Two US mentions
had the right characters and authority but differed on `src` versus `ref`.

For this replay a temporary copy supplied `internal: false` on the old
responses. Gold controls exclusions. The original receipts are unchanged.
This replay does not test the revised prompt or its classification accuracy.

## Offline checks

Run from the common-law-cite root with the local benchmark sources available.

```sh
cargo test --offline -j 1 -p legal-citations-cli --example inline-gold
cargo run --offline -j 1 -p legal-citations-cli --example inline-gold
cargo run --offline -j 1 -p legal-citations-cli --example inline-gold -- --review "$CURRENT_SCHEMA_RUN_DIRECTORY"
```

The round trip preserved 94,265 mentions across 428 documents, including
3,523 multiline excerpts, 149,278 fields and 166 history cues. Inserting a
NUL at the beginning of each excerpt caused all 94,265 altered rows to fail.
These checks establish that the format can preserve the supplied annotations.
They cannot establish that every annotation selected the intended occurrence.
Original first-pass outputs were available for 270 documents.

The review command checks saved source hashes, reports discrepancies and
returns a failure status on discrepancies. Only `--opus` launches fresh inference.
Each run archives the prompt, schema, per-document inputs, source hashes and
responses privately under `benchmarks/local-data/gold-responses/`.

| Input | SHA-256 |
|---|---|
| prompt.txt | `f5defe20d45931f4e41f98dcbef2d3de976cf7a42a36b937523f3ffdd18c8cba` |
| schema.json | `047049b28e2d79a0085b6054f469346329d237bd7e7edec16e7690b4fdc7ffc6` |
| us-cl-ndiowa-1964-dfbdcdd2 | `f46c7dd9f500b99a2fc07e1994411960cbc376ad3ba4d037d297bdda0efde3f2` |
| ca-clean-fca-2023-98 | `86c1e9c65aa750bd26149e5b66a808b9b0ae867a50bd0255887d40e7dff36cdb` |
| hk-clean-dis-125173 | `9f3f19d15ad82fe6356120fa64213d769e95e4967f1e100c777e2e1510aa82aa` |

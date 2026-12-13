# What the citation annotations can express

The [prompt](prompt.txt) and [schema](gold.schema.json) describe the response and the stored gold. `authorities` declares each cited work's integer ID and coarse `type`. In `mentions`, `role` distinguishes introductions, repeated citations, table entries, and references (default when omitted), `internal` and `quoted` are emitted only when true, and single-excerpt mentions place `line` and `text` directly on the mention (using `forms` only for parallel reports or split excerpts). The reader checks the full excerpt against its numbered line and reads field boundaries from the tags. It never searches for individual field values.

Run `cargo run --offline -j 1 -p legal-citations-cli --example citation-forms --` with one of these commands from the repository root.

- `prompt <jurisdiction> <document-id>` prints the complete input.
- `check <source.txt>` validates a tagged response from stdin. Add `--spans` to print the one-based mention, form and excerpt numbers, tag and original zero-based character range (end excluded) for each field in a valid response.
- `check <source.txt> --comparison-spans` prints ranges for comparing annotations. It omits a redundant `date` tag for a four-digit year ending a legislative name and ends `cite` at `pages` when only a comma and a tagged `pin` follow inside it. The complete name, opening page and pinpoint still have to match exactly.
- `replay <run-directory>` checks the document ID, digest and numbered lines, validates the raw response and compares it with accepted gold when present. It does not write files.

The private fixture `benchmarks/local-data/citation-forms/tagged-excerpts.jsonl` contains hand-tagged passages with source digests and independently recorded character ranges. They are placement tests only. Run `cargo test --offline -j 1 -p legal-citations-cli --example citation-forms international_excerpts -- --ignored` to check them.

## Version 3

Only `opus <jurisdiction> <document-id>` and `opus-batch <workers>` contact a model. Both use the same prompt, schema and high-effort Opus invocation. Each attempt has a private directory under `benchmarks/local-data/gold-responses/` with run metadata, prompt, schema, CLI stdout and stderr. Validation must succeed before the runner copies the exact response payload to `gold.json`.

- `opus-batch 4` selects the first 16 document IDs and source hashes from each version 2 jurisdiction file. It interleaves jurisdictions and schedules shorter replies first using only the old mention count. Opus sees the numbered source text and the annotation instructions. Each new attempt claims `version3/<document-id>/` under the private response directory.
- A provider failure stops new submissions. After a quota reset, rerun the same command. It skips completed documents and packets awaiting review. Refusals with HTTP 429 and no annotation are retried after unattempted documents. Original refusals are preserved under `version3/rate-limited/`.
- `collect` runs offline. It verifies the source, prompt, schema and original reply before appending new accepted rows to `benchmarks/public/gold/version3/<jurisdiction>.jsonl`. A second collection preserves existing rows, including direct corrections. For a rejected packet, inspect the original response and source, check the corrected `{"mentions":[...]}` with `check <source.txt>`, and put the corrected record directly in version 3. Leave the original receipt intact.

The historical studies below use version 2. They measure what their respective encodings preserve.

## Coverage across all 428 annotated documents

Columns after the group and the independent sample are from source-validated gold. A field set is the four original ranges for name, body, pinpoint and definition within a document. Reusing the same set for different targets counts once here. Fixed loses sets that cannot be emitted as disjoint name, body, pinpoint, definition in that order. Flat allows any order but forbids overlap. Nesting preserves all 86,770 sets after four corrected body starts. The original figures were 71,083, 85,452 and 86,766 representable sets respectively.

Shared names and shared bodies count verbatim strings assigned to multiple external case authorities **in the same document**. Both counts use source rows only. Mixed counts case authorities with source rows both with and without a body. No decision about the relationship between the two rows follows from this count.

| Group | Independent texts | Field sets | Fixed loses | Flat loses | Shared names | Shared bodies | Mixed |
|---|---:|---:|---:|---:|---:|---:|---:|
| au | 1274 | 9565 | 1031 | 16 | 12 | 0 | 136 |
| ca | 216 | 9597 | 1558 | 25 | 19 | 0 | 53 |
| carib | 354 | 5210 | 722 | 74 | 8 | 1 | 142 |
| hk | 374 | 5736 | 799 | 121 | 6 | 8 | 75 |
| ie | 873 | 5072 | 1116 | 42 | 5 | 0 | 74 |
| in | 9536 | 4242 | 939 | 7 | 0 | 6 | 128 |
| int | 10826 | 4338 | 1402 | 46 | 13 | 4 | 28 |
| ke | 392 | 5049 | 1603 | 4 | 1 | 19 | 49 |
| my | 474 | 3938 | 899 | 4 | 1 | 1 | 14 |
| ng | 260 | 4494 | 1069 | 29 | 0 | 1 | 40 |
| nz | 442 | 6540 | 518 | 62 | 29 | 1 | 119 |
| ph | 7612 | 5359 | 788 | 231 | 7 | 2 | 88 |
| sg | 837 | 3196 | 498 | 32 | 3 | 1 | 33 |
| uk | 2856 | 5673 | 1052 | 9 | 8 | 1 | 53 |
| us | 234 | 3676 | 721 | 612 | 6 | 2 | 8 |
| za | 374 | 5085 | 969 | 0 | 6 | 0 | 108 |
| Total | 36,934 | 86,770 | 15,684 | 1,314 | 124 | 47 | 1,148 |

- 100,470 rows include 86,951 external rows. Field order varies everywhere. The US accounts for 612 of 1,314 overlaps. A US-only exception would leave 702 elsewhere.
- The repeated names occur in 82 documents and the repeated bodies in 25. Of 10,214 document-local external case authorities with source rows, 3,675 have multiple source rows and 2,165 have multiple distinct body strings. These counts include differences in spacing and pinpoints.
- 93 written references have 264 target assignments. 122 authority IDs have both internal and external rows. 3,051 references and 1,268 list entries precede the first external source for their target. Neither the first occurrence nor a document-wide default for scope is reliable.
- Legacy gold has no explicit lookup boundaries or introduction labels. Those fields cannot be scored by filling in guesses.

## Earlier study of which printed fields identify a work

The following selections were made for the design study. They are not annotation fields in the draft.

From each group take the lower median count of external source rows. Among documents with at least one external case, legislative source, other publication and reference, select the closest count to that median, breaking ties by document ID. The 16 documents contain 3,366 rows. I reviewed all 781 external source rows for this comparison. Every row remains in the denominator, including rows without any usable lookup. Tables, references and internal rows remain in the full documents but do not contribute source rows.

The observations in the private `requirements.jsonl` give the authority and exact source ranges, including components such as dates and issuing institutions outside the old fields. Each lookup is a set of parts that serve one search. An additional URL or a second published route can be a separate search. I recorded 697 such examples on 691 rows. They are editorial selections for comparing representations. A title search or a bibliographic search is a different question from whether the citation prints a complete numbered address. The study does not claim to enumerate every possible search for a work.

- Partial includes a case style alone, a proceeding number without a decision, and other dependent forms. Several have a complete counterpart elsewhere.
- Layout identifies pieces interleaved by text extraction. All ten are from one Philippine article. This does not establish a Philippine convention.
- Open means that I could not confidently select a boundary, for example for a damaged foreign reporter abbreviation.
- Whole requires an entire name or body to equal the lookup. Subspan permits a single exact substring within one of those two fields. Parts allows any selection within the four old fields. Range is a separate, generous test of one interval **anywhere** in the source, allowing punctuation or whitespace in gaps but no intervening letters or numbers.

| Group | Rows | Partial | Layout | Open | Lookups | Whole | Subspan | Parts | Range |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| au | 57 | 0 | 0 | 1 | 56 | 44 | 56 | 56 | 56 |
| ca | 51 | 2 | 0 | 0 | 49 | 39 | 44 | 44 | 47 |
| carib | 37 | 1 | 0 | 0 | 36 | 30 | 34 | 36 | 35 |
| hk | 37 | 9 | 0 | 0 | 28 | 10 | 28 | 28 | 28 |
| ie | 37 | 4 | 0 | 0 | 33 | 33 | 33 | 33 | 33 |
| in | 41 | 14 | 0 | 0 | 27 | 27 | 27 | 27 | 27 |
| int | 36 | 6 | 0 | 0 | 32 | 8 | 29 | 32 | 29 |
| ke | 53 | 17 | 0 | 0 | 36 | 21 | 26 | 33 | 30 |
| my | 58 | 7 | 0 | 2 | 49 | 39 | 40 | 48 | 41 |
| ng | 60 | 0 | 0 | 0 | 64 | 40 | 57 | 64 | 64 |
| nz | 93 | 6 | 0 | 1 | 86 | 60 | 72 | 86 | 83 |
| ph | 53 | 0 | 10 | 0 | 43 | 6 | 43 | 43 | 43 |
| sg | 38 | 1 | 0 | 0 | 37 | 31 | 33 | 37 | 34 |
| uk | 35 | 3 | 0 | 0 | 32 | 27 | 29 | 31 | 30 |
| us | 47 | 0 | 0 | 0 | 47 | 7 | 43 | 47 | 47 |
| za | 48 | 4 | 0 | 2 | 42 | 11 | 28 | 42 | 41 |
| Total | 781 | 74 | 10 | 6 | 697 | 433 | 622 | 687 | 668 |

| Reviewed search | Examples | Whole | Subspan | Parts | Range |
|---|---:|---:|---:|---:|---:|
| Report | 297 | 144 | 297 | 297 | 297 |
| Neutral decision citation | 36 | 34 | 36 | 36 | 36 |
| Assigned document or dated docket | 20 | 4 | 13 | 19 | 14 |
| Numbered instrument or code | 34 | 20 | 27 | 33 | 33 |
| Publication address | 26 | 6 | 24 | 26 | 25 |
| URL | 7 | 7 | 7 | 7 | 7 |
| Title search | 191 | 191 | 191 | 191 | 191 |
| Bibliographic search | 86 | 27 | 27 | 78 | 65 |

**Interpretation.** 46 of the 75 multi-part selections differ from a single interval only by punctuation or whitespace. The remaining 29 include connectors such as “in” and “dated” as well as unrelated prose, other dates and publication details. They quantify the cost of preserving exact component boundaries under the stated choices. They do not imply that all 29 would fail a database search. The ten selections extending outside old fields occur in five Canadian bill and document descriptions, three African regional references, one Malaysian newspaper pair and one European order in a UK decision. Speakers are a separate observation on three rows. No country-specific JSON member was needed for these examples.

The 16 texts are purposively mixed. One text does not estimate the frequency of a practice in a country. In particular, the Kenyan text is a regional committee decision, the Caribbean text is from Bermuda, and the Philippine text has broken reading order. Use the guides and the independent sample to find missing families and a fresh document panel to test annotation quality.

## Reproducing the analysis

Run from this checkout with the private data mounted. Run one command at a time.

```sh
cargo run --offline -j 1 -p legal-citations-cli --example citation-forms -- gold
cargo run --offline -j 1 -p legal-citations-cli --example citation-forms -- study
cargo run --offline -j 1 -p legal-citations-cli --example inline-gold
```

The third command without flags only round-trips the current four-field protocol. It also makes one deliberately incorrect copy of every source excerpt and checks rejection. It does not simulate new annotations. The study verifies the exact document digest, the complete selected set of row indices, their target IDs and every part against the original character positions. The manual decisions are private benchmark inputs under `benchmarks/local-data/citation-forms/`. The checked-in code does not regenerate human decisions from citation syntax.

### Independent text survey

Run `cargo run --offline -j 1 -p legal-citations-cli --example citation-forms -- sample` to rebuild the two discovery files. The input is the unannotated public benchmark pool, local `common-law-cite-v2/<group>/*.txt` in the OpenLegalData corpus store, then the eight [pinned shards](shards.tsv). Each cloud source is `open-corpora/<source>/<source>_shard000.jsonl.gz`, stored through the corpus store as `citation-research/<group>/shard/<sha256>.bin`. Use `OPEN_LEGAL_DATA_HOME` to override the default local data directory. See the [guide cache](../../benchmarks/guides/README.md) for originals, source URLs, missing manuals and receipts.

Each text must contain at least 1,000 UTF-8 bytes. Seed duplicate detection with all annotated texts. Reject repeated IDs, repeated nonempty public URLs, equivalent lowercased alphanumeric text and likely copies sharing at least six sampled 72-byte fingerprints covering 60% of the smaller fingerprint set. This filter cannot guarantee independence of editions or boilerplate. The sample contains 36,484 texts outside Canada and the US. It overrepresents Indian orders, European materials and Philippine legislation. Avoid pooling it into a country-weighted performance statistic.

1. `passages.jsonl` holds one roughly 800-byte passage per accepted document, using the first 32 digest bits to choose the offset. The offset in this file is in UTF-8 bytes. For the blind reading, sort within group by digest after the first eight hex digits, then ID. Take eight texts, then four remaining public decisions or opinions and four other remaining public texts. No citation term, known reporter, model or parser result influences selection. The private `panel.jsonl` records all 256 readings including passages without citations. Its 274 illustrative excerpts use collapsed whitespace for reading only.
2. `recurring.jsonl` lists short numeric word sequences after masking decimal runs. A sequence must recur in at least two accepted texts and be absent from the 428 annotated source texts under this search. Registry membership is appended after sampling. Terminology, footers, unrelated numbers and self-citations are present. Inspect context and corroborate independently. A count of these strings is never a count of citations, a frequency estimate for a legal convention or a reason to change the grader.

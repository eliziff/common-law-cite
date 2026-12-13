# Public Multi-Jurisdictional Citation Benchmark

Redistributable multi-jurisdictional benchmark for `common-law-cite` covering **4,096 born-digital legal documents** across **16 jurisdictions** (`256` per jurisdiction: `192` judgments + `64` non-judgments spanning briefs/factums, law reform and regulatory reports, Advocate General opinions, and open-access legal scholarship). The first 16 gold rows per jurisdiction cover 12 judgments and 4 other documents.

Raw binaries and downloaded originals stay in `%LOCALAPPDATA%/OpenLegalData/corpus` (indexed by SHA-256 in `corpus.sqlite`). Extracted LF UTF-8 plain text (PDFs extracted via `legal-pdf-parser`) and per-document manifests live here. Each row in [`manifests/<jur>.jsonl`](manifests/) carries the document's `source_url`, `sha256`, `text_reader`, `bucket`, and upstream `license`.

## Provenance & Licensure by Jurisdiction

| Code | Styles | Judgments (192/jur) | Non-Judgments (64/jur) | Primary Provenance | Governing Licensure / Statutory Basis |
|---|---|---|---|---|---|
| `au` | `aglc` | 192 | 48 scholarship, 16 report | NSW Caselaw, Federal Court & High Court via Open Australian Legal Corpus (OALC) & `corto-ai/nsw-caselaw`; ALRC; QUT *Law, Technology and Humans* (`LTHJ`), *IJCJSD*, *AJLR* | `CC BY 4.0` (OALC, ALRC, LTHJ, IJCJSD, DOAJ); NSW Caselaw Open Licence; Commonwealth Crown Copyright (`hcourt.gov.au`) |
| `ca` | `mcgill` | 192 | 41 factum, 12 report, 11 scholarship | SCC, FCA, FC, CMAC, TCC & ONCA (via A2AJ Canadian Legal Data & direct Decisia PDFs); SCC/BCCLA/LEAF/KPMG/JCCF factums; ULCC, CIAJ, CFCJ reports; *Dalhousie Law Journal*, *CJLJ*, *CJLS*, UA/Ottawa/Érudit | A2AJ court reproduction notices (unofficial reproductions; see notes below); Reproduction of Federal Law Order (`SI/97-5`); Open Access court filings & commission reports; `CC BY 4.0` journals |
| `carib` | `commonwealth` | 192 | 48 scholarship, 16 report | Eastern Caribbean Supreme Court (ECSC), Caribbean Court of Justice (CCJ), Court of Appeal of Jamaica, Trinidad & Tobago Judiciary, Barbados ERT; CCJ & ECSC publications; UWI, *VUWLR*, Cambridge, TSpace OA | Official court public records / Open Judgments (ECSC, CCJ, Jamaica CA, TT Law Courts); `CC BY` & institutional Open Access journals |
| `hk` | `oscola` | 192 | 53 report, 11 scholarship | HK Judiciary & HKLII, Board of Review decisions (`info.gov.hk`), Market Misconduct Tribunal (`mmt.gov.hk`); DOJ, HK Law Reform Commission, IRD DIPNs, SFC consultations; Cambridge/OJS OA journals | HK Judiciary / HKLII public domain decisions; `DATA.GOV.HK` Terms and Conditions; HKSAR public commission & regulatory publications; `CC BY 4.0` / OA scholarship |
| `ie` | `oscola` | 192 | 56 scholarship, 8 report | Courts Service of Ireland (`courts.ie`), Workplace Relations Commission (`workplacerelations.ie`), An Bord Pleanála, FSPO; Law Reform Commission of Ireland; Galway/UCC/UCD/Maynooth MURAL repositories & *Irish Judicial Studies Journal* | Public domain court judgments; Irish Public Sector Information (PSI) / Re-use Open Data (`CC BY 4.0`); Law Reform Commission Open Data; institutional Open Access repositories |
| `in` | `commonwealth` | 192 | 44 scholarship, 20 report | Indian High Courts & Supreme Court via AWS Open Data; Law Commission of India (`s3waas.gov.in`); *NUJS Law Review*, *Christ University Law Journal*, *Panjab University Law Review*, *NLIU Law Review* | `CC BY 4.0` (Indian HC/SC AWS Open Data) & Indian Copyright Act 1957 s 52(1)(q) public domain; Government Open Data License – India; `CC BY` / OA journals |
| `int` | `commonwealth` | 194 (`65 egc`, `48 cjeu`, `46 judgment`, `33 echr`) | 47 `ag-opinion`, 11 report, 6 scholarship | EU Court of Justice, General Court & Advocate General opinions (`eur-lex.europa.eu`), ECtHR HUDOC, UN Dispute/Appeals Tribunals, ITLOS; UN ILC reports (`legal.un.org`); Frontiers / Utrecht / OA journals | `CC BY 4.0` / EU Open Data (Commission Decision 2011/833/EU); Council of Europe ECtHR HUDOC public decisions; UN & ITLOS official public documents; `CC BY` journals |
| `ke` | `commonwealth` | 192 | 62 scholarship, 1 brief, 1 report | African human rights bodies via IHRDA Case Law Analyser (`caselaw.ihrda.org`), Judiciary of Kenya, Kenya Law (`new.kenyalaw.org` & MakiniAI corpus), Katiba Institute, PPARB, EACJ, AfCHPR; *AHRLJ* (SciELO SA), *Kabarak Law Review*, UoN eRepository, Strathmore | `CC BY 4.0` (Kenya Law Attribution / MakiniAI, SciELO AHRLJ, Kabarak OJS); Judiciary of Kenya & PPARB public domain / OA; IHRDA, EACJ, AfCHPR, KELIN & KLRC Open Access |
| `my` | `commonwealth` | 192 | 59 scholarship, 5 report | Malaysian Judiciary (`efs.kehakiman.gov.my`), LHDN Tax Cases, Industrial Court (`mp.gov.my`), MyCC; SUHAKAM reports; UUM OJS (`UUMJLS`), IIUM Law Journal, *AJLP* / GAExcellence | Malaysian Judiciary / official statutory public domain; `CC BY 4.0` & 3 `CC BY-SA 4.0` OA articles; **17 `CC BY-NC 4.0` articles** (IIUM Law Journal & 1 *AJLP*; see caveats) |
| `ng` | `oscola` | 192 | 56 scholarship, 8 report | National Industrial Court (`nicnadr.gov.ng`), Tax Appeal Tribunal, Supreme Court of Nigeria, Edo State & FCT High Courts, ECOWAS Court; PLAC & NIALS reports; *PELJ*, AJOL (*NAUJILJ*), Nigerian OJS | Official court public domain decisions; PLAC & NIALS Open Access legislative reports; `CC BY 4.0` / DOAJ / AJOL OA journals |
| `nz` | `nzlsg` | 192 | 47 scholarship, 15 factum, 1 brief, 1 report | NZ Courts via OpenLaw NZ (`justice.govt.nz`, `courtsofnz.govt.nz`, OpenLaw NZ S3), Employment Court, Commerce Commission, Legal Complaints Review Officer, HPDT, ERA; Waitangi Tribunal filings (`forms.justice.govt.nz`); *VUWLR* & Auckland/Waikato OA | NZ Open Court Judgments (OpenLaw NZ); `CC BY 4.0` (NZ Commerce Commission, *VUWLR*); NZ Crown Copyright; institutional Open Access archives |
| `ph` | `bluebook`, `commonwealth` | 192 | 54 scholarship, 6 brief, 4 report | Supreme Court of the Philippines via LawPhil (`lawphil.net`) & `sc.judiciary.gov.ph`, Philippine Competition Commission (`phcc.gov.ph`); SC amicus/court filings & UP Law/BSP reports; *Ateneo Law Journal*, *Philippine Law Journal* (UP), *UST Law Review*, Cambridge | Philippine Republic Act No. 8293 s 176 public domain (official judicial decisions); Supreme Court public records; `CC BY 4.0`, 4 `CC BY-SA 4.0`, and Philippine law-school Open Access journals |
| `sg` | `oscola` | 192 | 34 report, 30 scholarship | Singapore Supreme Court / State Courts / Family Justice Courts / SICC / PDPC via `elitigation.sg` & `gov.sg`; AGC, MAS, CCCS, IRAS reports (`isomer-user-content.by.gov.sg`); Singapore Law Watch & NTU DR-NTU | Public domain Singapore Judiciary decisions (`eLitigation`); Singapore Open Data Licence (`gov.sg` statutory boards & agencies); DR-NTU, Singapore Law Watch & DOAJ Open Access |
| `uk` | `oscola` | 192 | 62 scholarship, 2 factum | The National Archives Find Case Law (`caselaw.nationalarchives.gov.uk`, 168 docs), Competition Appeal Tribunal, GOV.UK tribunals, UKSC, `judiciary.uk`; *Denning LJ*, *SCRIPTed*, *LEAD*, *feminists@law*, *OJLS*, *UCLJLJ*, *NILQ* | **Open Government Licence v3.0 / TNA Open Justice Licence** (`caselaw.nationalarchives.gov.uk`; see caveats); OGL v3.0 (UKSC, CAT, tribunals, gov.uk); `CC BY` / DOAJ journals (1 `CC BY-NC-ND 4.0`) |
| `us` | `bluebook` | 192 | 43 scholarship, 21 brief | Federal appellate & district opinions via CourtListener / Free Law Project, `govinfo.gov`, `supremecourt.gov`, SEC; DOL, SEC & CourtListener S3 briefs; *University of Pittsburgh Law Review*, *Texas Law Review*, Cambridge | Public domain under 17 U.S.C. § 105 (federal court opinions & agency filings / CourtListener); `CC BY 4.0` law review OA; **7 `CC BY-NC-ND 3.0`** (*U. Pitt. L. Rev.*) |
| `za` | `saflii`, `oscola` | 192 | 44 scholarship, 16 factum, 4 report | Constitutional Court (`collections.concourt.org.za`), SARS tax judgments, SCA via DSFSI `zasca-sum` (SAFLII ZASCA), CER, CSOS, Competition Tribunal; ConCourt heads of argument; *De Jure* (SciELO SA), *PELJ*, UP/UCT theses | Public domain under South African Copyright Act 98 of 1978 s 12(8); **22 `CC BY-SA 4.0` docs** (`dsfsi/zasca-sum`); Open ConCourt records; `CC BY 4.0` (SciELO SA, PELJ) |

## Licensure, Attribution & Reuse Notes

1. **Manifest-level authority:** Always inspect the `license` and `source_url` fields in [`manifests/<jur>.jsonl`](manifests/) before downstream redistribution or commercial training/serving:
   - `uk` **TNA Open Justice Licence (168 docs):** Unlike earlier drafts that excluded Find Case Law, 168 UK judgments come from `caselaw.nationalarchives.gov.uk`. Upstream judgment text from Find Case Law is governed by The National Archives' Open Justice Licence (and Crown Copyright / OGL v3.0 where applicable), which places restrictions on computational analysis without separate TNA permission.
   - `my` / `ph` **`CC BY-NC 4.0` (18 docs):** 16 *IIUM Law Journal* articles and 1 *AJLP* article in `my`, plus 1 comparative OA article (`ph-jurnal-hukum-sasana-2024-juvenile`) in `ph`, carry `CC BY-NC 4.0`.
   - `us` / `uk` **`CC BY-NC-ND` (8 docs):** 7 *University of Pittsburgh Law Review* articles in `us` carry `CC BY-NC-ND 3.0`, and 1 *SCRIPTed* article (`uk-doaj-scripted-a-journal-of-la-2026-78230`) carries `CC BY-NC-ND 4.0`.
   - `za` / `ph` / `my` **`CC BY-SA 4.0` (29 docs):** 22 South African SCA judgments from `dsfsi/zasca-sum` (`huggingface.co`), 4 `ph` scholarship docs, and 3 `my` scholarship docs carry `CC BY-SA 4.0` (share-alike).
   - **Canadian court notices:** A2AJ-sourced Canadian federal/ONCA judgments retain upstream court reproduction notices: they are unofficial reproductions not affiliated with or endorsed by the courts or Government of Canada, and downstream users remain responsible for any publication bans, statutory anonymity rules, or privacy obligations.
   - **Manifest completeness** All 4,096 rows have license information. Three US district court documents lack source URLs (`us-court-ilnd-360networks`, `us-court-txsd-omni` and `us-court-txsd-westport`).

2. **Upstream Dataset Attribution:** We gratefully acknowledge the open legal data projects and institutional repositories whose collections underpin this corpus: Open Australian Legal Corpus (OALC, `CC BY 4.0`), NSW Caselaw Open Licence / `corto-ai/nsw-caselaw`, A2AJ Canadian Legal Data, Free Law Project / CourtListener, Indian High Court Judgments on AWS Open Data (`CC BY 4.0`), EUR-Lex (Decision 2011/833/EU), Council of Europe ECtHR HUDOC, OpenLaw NZ, MakiniAI / Kenya Law Corpus, IHRDA African Human Rights Case Law Analyser, DSFSI ZASCA-Sum (`CC BY-SA 4.0`), SciELO South Africa, LawPhil, HKLII, Singapore eLitigation, and DOAJ / OJS open-access legal journals.

## Gold versions

- Version 3 uses [tagged excerpts](../../experiments/citation-forms/README.md) in [gold/version3](gold/version3/). The first batch uses the same 16 texts per jurisdiction as the previous QC sample. Each JSONL row carries the document ID, the SHA-256 of the exact source text, the model and its `mentions`. The archived provider reply stays private when a reviewer corrects a row.
- [Version 2](gold/version2/) contains the 428 previous annotations and their [rubric](gold/version2/GOLD_RUBRIC.md). Both versions share the manifests and source texts.
- Version 1 is the older corpus and annotations in the private archive at `benchmarks/local-data/archive/version1`.

Run `gold-packets status` for version 3 counts. The [batch instructions](../../experiments/citation-forms/README.md#version-3) describe how to resume inference and import checked results.

## Scoring version 2

Run `gold-packets score --gold benchmarks/public/gold/version2 --manifest benchmarks/public/manifests` from the repository root for all version 2 documents. Add `--limit-per-jurisdiction 16` for the 256-document QC sample. The scorer selects rows in gold file order and joins the manifests by document ID. For one jurisdiction, pass its two JSONL files instead of the directories.

`score` reports exact detection recall in `recall_by_scope`. External mentions determine the headline score. Internal mentions are a separate diagnostic on the same parser output. Add `--scoped` to give the parser each document's jurisdiction where supported.

Gold supplies the roles. Introductions, repeats, parallel citations and standalone names use the annotated `source_role`. Sources without this label count under `unlabeled_source`. References and table entries have their own counts.

### Citations inside and outside quotations

Both `score` and `score-spans` split external results into `quoted` and `unquoted` using the gold flag on each mention. Both groups count toward the totals.

- `recall_by_quotation` reports exact matches for all printed citations and for each role. A phrase referring to several authorities counts once for detection.
- `resolution_by_quotation` groups links by the location of the reference. An unquoted reference to a case cited inside a quotation counts under `unquoted`. Each target is checked separately against the entire document.

### Lookup information

`lookup.by_identifier` checks the exact text and positions of identifiers explicitly marked in gold. For example, a reporter identifier can mark just `700 F.3d 297` in `700 F.3d 297, 302 (7th Cir. 2012)`. Sources without annotated identifiers remain in headline recall and appear under `sources_without_identifiers`. `case_style` measures the printed case name separately. `references_by_fields` groups references by the fields present in gold.

## Repository Layout

- `manifests/<jur>.jsonl`: 16 per-jurisdiction manifests (256 rows each, 4,096 total) with `id`, `sha256`, `corpus_path`, `bucket`, `jurisdiction`, `subjurisdiction`, `court_level`, `court`/`reporter`, `era`, `text_reader`, `source_url`, and `license`.
- [`qc_flags.jsonl`](qc_flags.jsonl): Automated QC audit flagging 949 corpus documents for reading-order inversions, mid-sentence footnotes, margin-letter furniture, HTML inline splits, flattened lines, font/OCR corruption, or near-duplicates.
- `text/<id>.txt`: Canonical LF UTF-8 plain text for versions 2 and 3 (PDFs extracted via `legal-pdf-parser`).
- `units/<id>.json`: Version 1 archive only.
- `gold/version3/<jur>.jsonl`: Current annotations. Use the document ID to join each record to its manifest.
- [`synth/`](synth/) & [`generate_synth.py`](generate_synth.py): Synthetic "messy drafts" covering 6 citation style guides with injected author citation errors.
- [`admit_doc.py`](admit_doc.py): Programmatic corpus admission gate and `corpus.sqlite` registrar.
- [`sources.json`](sources.json) & [`register_corpus.py`](register_corpus.py): Initial seed source list and registration helper.

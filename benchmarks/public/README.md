# Public Multi-Jurisdictional Citation Benchmark

Redistributable multi-jurisdictional benchmark for `common-law-cite` covering **3,887 openly licensed, born-digital legal documents** across **16 jurisdictions** (judgments plus non-judgments spanning briefs/factums, law reform and regulatory reports, Advocate General opinions, and open-access legal scholarship), with **1,024 checked version 3 gold documents** (`64` per jurisdiction). Restricted-license documents (`TNA Open Justice Licence`, `CC BY-NC`, `CC BY-NC-ND`, Competition Appeal Tribunal private-research notices, ALRC `CC BY-NC-ND`, UN ILC, HK LRC, and Law Commission of India — 257 docs total) were moved out of this public directory into ignored local private storage (`benchmarks/local-data/private-benchmark/`) for internal-only evaluation. Candidate manifests for 7 additional openly licensed common-law and mixed jurisdictions (`128` docs each) live separately in [`manifests-expansion/`](manifests-expansion/).

Raw binaries and downloaded originals stay in `%LOCALAPPDATA%/OpenLegalData/corpus` (indexed by SHA-256 in `corpus.sqlite`). Extracted LF UTF-8 plain text (PDFs extracted via `legal-pdf-parser`) and per-document manifests live here. Each row in [`manifests/<jur>.jsonl`](manifests/) carries the document's `source_url`, `sha256`, `text_reader`, `bucket`, and upstream `license`.

## Provenance & Licensure by Jurisdiction

| Code | Styles | Public Docs | Primary Provenance | Governing Licensure / Statutory Basis |
|---|---|---|---|---|
| `au` | `aglc` | 240 (192 J, 48 NJ) | NSW Caselaw, Federal Court & High Court via Open Australian Legal Corpus (OALC) & `corto-ai/nsw-caselaw`; QUT *Law, Technology and Humans* (`LTHJ`), *IJCJSD*, *AJLR* | `CC BY 4.0` (OALC, LTHJ, IJCJSD, DOAJ); NSW Caselaw Open Licence; Commonwealth Crown Copyright (`hcourt.gov.au`) |
| `ca` | `mcgill` | 256 (192 J, 64 NJ) | SCC, FCA, FC, CMAC, TCC & ONCA (via A2AJ Canadian Legal Data & direct Decisia PDFs); SCC/BCCLA/LEAF/KPMG/JCCF factums; ULCC, CIAJ, CFCJ reports; *Dalhousie Law Journal*, *CJLJ*, *CJLS*, UA/Ottawa/Érudit | A2AJ court reproduction notices (unofficial reproductions; see notes below); Reproduction of Federal Law Order (`SI/97-5`); Open Access court filings & commission reports; `CC BY 4.0` journals |
| `carib` | `commonwealth` | 255 (192 J, 63 NJ) | Eastern Caribbean Supreme Court (ECSC), Caribbean Court of Justice (CCJ), Court of Appeal of Jamaica, Trinidad & Tobago Judiciary, Barbados ERT; CCJ & ECSC publications; UWI, *VUWLR*, Cambridge, TSpace OA | Official court public records / Open Judgments (ECSC, CCJ, Jamaica CA, TT Law Courts); `CC BY` & institutional Open Access journals |
| `hk` | `oscola` | 237 (192 J, 45 NJ) | HK Judiciary & HKLII, Board of Review decisions (`info.gov.hk`), Market Misconduct Tribunal (`mmt.gov.hk`); DOJ, IRD DIPNs, SFC consultations; Cambridge/OJS OA journals | HK Judiciary / HKLII public domain decisions; `DATA.GOV.HK` Terms and Conditions; `CC BY 4.0` / OA scholarship |
| `ie` | `oscola` | 256 (192 J, 64 NJ) | Courts Service of Ireland (`courts.ie`), Workplace Relations Commission (`workplacerelations.ie`), An Bord Pleanála, FSPO; Law Reform Commission of Ireland; Galway/UCC/UCD/Maynooth MURAL repositories & *Irish Judicial Studies Journal* | Public domain court judgments; Irish Public Sector Information (PSI) / Re-use Open Data (`CC BY 4.0`); Law Reform Commission Open Data; institutional Open Access repositories |
| `in` | `commonwealth` | 252 (192 J, 60 NJ) | Indian High Courts & Supreme Court via AWS Open Data; *NUJS Law Review*, *Christ University Law Journal*, *Panjab University Law Review*, *NLIU Law Review* | `CC BY 4.0` (Indian HC/SC AWS Open Data) & Indian Copyright Act 1957 s 52(1)(q) public domain; Government Open Data License – India; `CC BY` / OA journals |
| `int` | `commonwealth` | 245 (192 J, 53 NJ) | EU Court of Justice, General Court & Advocate General opinions (`eur-lex.europa.eu`), ECtHR HUDOC, UN Dispute/Appeals Tribunals, ITLOS; Frontiers / Utrecht / OA journals | `CC BY 4.0` / EU Open Data (Commission Decision 2011/833/EU); Council of Europe ECtHR HUDOC public decisions; UN & ITLOS official public documents; `CC BY` journals |
| `ke` | `commonwealth` | 256 (192 J, 64 NJ) | African human rights bodies via IHRDA Case Law Analyser (`caselaw.ihrda.org`), Judiciary of Kenya, Kenya Law (`new.kenyalaw.org` & MakiniAI corpus), Katiba Institute, PPARB, EACJ, AfCHPR; *AHRLJ* (SciELO SA), *Kabarak Law Review*, UoN eRepository, Strathmore | `CC BY 4.0` (Kenya Law Attribution / MakiniAI, SciELO AHRLJ, Kabarak OJS); Judiciary of Kenya & PPARB public domain / OA; IHRDA, EACJ, AfCHPR, KELIN & KLRC Open Access |
| `my` | `commonwealth` | 239 (192 J, 47 NJ) | Malaysian Judiciary (`efs.kehakiman.gov.my`), LHDN Tax Cases, Industrial Court (`mp.gov.my`), MyCC; SUHAKAM reports; UUM OJS (`UUMJLS`), GAExcellence | Malaysian Judiciary / official statutory public domain; `CC BY 4.0` & 3 `CC BY-SA 4.0` OA articles |
| `ng` | `oscola` | 256 (192 J, 64 NJ) | National Industrial Court (`nicnadr.gov.ng`), Tax Appeal Tribunal, Supreme Court of Nigeria, Edo State & FCT High Courts, ECOWAS Court; PLAC & NIALS reports; *PELJ*, AJOL (*NAUJILJ*), Nigerian OJS | Official court public domain decisions; PLAC & NIALS Open Access legislative reports; `CC BY 4.0` / DOAJ / AJOL OA journals |
| `nz` | `nzlsg` | 256 (192 J, 64 NJ) | NZ Courts via OpenLaw NZ (`justice.govt.nz`, `courtsofnz.govt.nz`, OpenLaw NZ S3), Employment Court, Commerce Commission, Legal Complaints Review Officer, HPDT, ERA; Waitangi Tribunal filings (`forms.justice.govt.nz`); *VUWLR* & Auckland/Waikato OA | NZ Open Court Judgments (OpenLaw NZ); `CC BY 4.0` (NZ Commerce Commission, *VUWLR*); NZ Crown Copyright; institutional Open Access archives |
| `ph` | `bluebook`, `commonwealth` | 255 (192 J, 63 NJ) | Supreme Court of the Philippines via LawPhil (`lawphil.net`) & `sc.judiciary.gov.ph`, Philippine Competition Commission (`phcc.gov.ph`); SC amicus/court filings & UP Law/BSP reports; *Ateneo Law Journal*, *Philippine Law Journal* (UP), *UST Law Review*, Cambridge | Philippine Republic Act No. 8293 s 176 public domain (official judicial decisions); Supreme Court public records; `CC BY 4.0`, 4 `CC BY-SA 4.0`, and Philippine law-school Open Access journals |
| `sg` | `oscola` | 256 (192 J, 64 NJ) | Singapore Supreme Court / State Courts / Family Justice Courts / SICC / PDPC via `elitigation.sg` & `gov.sg`; AGC, MAS, CCCS, IRAS reports (`isomer-user-content.by.gov.sg`); Singapore Law Watch & NTU DR-NTU | Public domain Singapore Judiciary decisions (`eLitigation`); Singapore Open Data Licence (`gov.sg` statutory boards & agencies); DR-NTU, Singapore Law Watch & DOAJ Open Access |
| `uk` | `oscola` | 123 (60 J, 63 NJ) | UKSC (`supremecourt.uk`), `judiciary.uk`, GOV.UK tribunals (EAT, UT-AAC, UT-TCC, ET, FTT-PC); *Denning LJ*, *LEAD*, *feminists@law*, *OJLS*, *UCLJLJ*, *NILQ* (TNA Open Justice Licence & CAT moved to private local testing; Scotland & Northern Ireland OGL v3.0 candidates in `manifests-expansion/`) | Open Government Licence v3.0 (UKSC, `judiciary.uk`, GOV.UK tribunals); `CC BY` / DOAJ journals |
| `us` | `bluebook` | 249 (192 J, 57 NJ) | Federal appellate & district opinions via CourtListener / Free Law Project, `govinfo.gov`, `supremecourt.gov`, SEC; DOL, SEC & CourtListener S3 briefs; *Texas Law Review*, *Berkeley Tech. L.J.*, Cambridge OA | Public domain under 17 U.S.C. § 105 (federal court opinions & agency filings / CourtListener); `CC BY 4.0` law review OA |
| `za` | `saflii`, `oscola` | 256 (192 J, 64 NJ) | Constitutional Court (`collections.concourt.org.za`), SARS tax judgments, SCA via DSFSI `zasca-sum` (SAFLII ZASCA), CER, CSOS, Competition Tribunal; ConCourt heads of argument; *De Jure* (SciELO SA), *PELJ*, UP/UCT theses | Public domain under South African Copyright Act 98 of 1978 s 12(8); 22 `CC BY-SA 4.0` docs (`dsfsi/zasca-sum`); Open ConCourt records; `CC BY 4.0` (SciELO SA, PELJ) |

## Licensure, Attribution & Reuse Notes

1. **Manifest-level authority:** Always inspect the `license` and `source_url` fields in [`manifests/<jur>.jsonl`](manifests/) before downstream redistribution or commercial training/serving:
   - **Zero `NC`, `ND`, or TNA Open Justice Licence rows in `benchmarks/public/`:** 257 documents carrying restrictive terms (168 UK TNA Open Justice Licence, 12 UK CAT, 16 AU ALRC `CC BY-NC-ND`, 19 HK LRC, 17 MY `CC BY-NC`, 11 UN ILC, 7 US `CC BY-NC-ND`, 4 Law Commission of India, and 3 miscellaneous `CC BY-NC`/`NC-ND` articles) were moved to ignored private local storage (`benchmarks/local-data/private-benchmark/`).
   - `za` / `ph` / `my` **`CC BY-SA 4.0` (29 docs):** 22 South African SCA judgments from `dsfsi/zasca-sum` (`huggingface.co`), 4 `ph` scholarship docs, and 3 `my` scholarship docs carry `CC BY-SA 4.0` (share-alike).
   - **Canadian court notices:** A2AJ-sourced Canadian federal/ONCA judgments retain upstream court reproduction notices: they are unofficial reproductions not affiliated with or endorsed by the courts or Government of Canada, and downstream users remain responsible for any publication bans, statutory anonymity rules, or privacy obligations.
   - **Manifest completeness:** All 3,887 public rows have license information. Three US district court documents lack source URLs (`us-court-ilnd-360networks`, `us-court-txsd-omni` and `us-court-txsd-westport`).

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

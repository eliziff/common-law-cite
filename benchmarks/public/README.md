# Public Multi-Jurisdictional Citation Benchmark

Redistributable multi-jurisdictional citation benchmark covering **5,092 openly licensed, born-digital legal documents** across **23 jurisdictions** (judgments plus non-judgments spanning briefs/factums, law reform and regulatory reports, Advocate General opinions, and open-access legal scholarship), with **2,248 annotated gold documents** (`95`–`100` per jurisdiction).

Extracted plain text lives in [`text/`](text/) and per-document manifests live in [`manifests/<jur>.jsonl`](manifests/). Each manifest row records `id`, `corpus_path`, `bucket`, `jurisdiction`, `subjurisdiction`, `court_level`, `court`/`reporter`, `era`, `text_reader`, `source_url`, and upstream `license`.

## Quick start (score any extractor)

Build the scorer once from the repository root:

```sh
cargo build --release -p common-law-cite-cli --bin gold-packets
```

### 1. Score `common-law-cite` on all 23 jurisdictions (`2,248` docs)

```sh
./target/release/gold-packets score \
  --gold benchmarks/public/gold/version3 \
  --manifest benchmarks/public/manifests \
  --corpus-root benchmarks/public/text
```

Add `--scoped` to pass each document's jurisdiction as `jurisdictionPriority`, or pass a single file (`--gold benchmarks/public/gold/version3/us.jsonl --manifest benchmarks/public/manifests/us.jsonl`) for one jurisdiction.

### 2. Score your own extractor (`score-spans`)

Pipe one JSON object per line to stdin:

```sh
./target/release/gold-packets score-spans \
  --gold benchmarks/public/gold/version3/us.jsonl < predictions.jsonl
```

Each JSONL line must contain:

```json
{
  "doc": "<manifest doc id>",
  "text": "<exact UTF-8 source text from benchmarks/public/text/<id>.txt>",
  "predictions": [
    {
      "name": [0, 11],
      "cite": [13, 25],
      "reporter": null,
      "pin": [27, 30],
      "short": null,
      "reference": null,
      "target": null
    }
  ]
}
```

- All ranges are zero-based half-open **Unicode scalar (`char`)** indices `[start, end)` into `text`.
- Omit or pass `null` for fields your extractor does not produce.
- For back-references (`ibid`, `Id.`, `supra`, short names), set `reference` to the reference span and `target` to the resolved antecedent's citation span.
- Every document in `--gold` must appear exactly once on stdin; `score-spans` verifies that `text` matches the benchmark document and excludes internal self-citations consistently for all systems.

### 3. Speed & US benchmark

```sh
cargo run --release -p common-law-cite --example bench_speed -- --full-only --threads 1
cargo run --release -p common-law-cite --example bench_speed -- --full-only --threads 8
python tools/eyecite-gold.py --gold benchmarks/public/gold/version3/us.jsonl
```

## Results (`common-law-cite`, 2,248 docs, `110.0 MB`, `--scoped`)

<details>
<summary>Citation-type recall & precision decomposition</summary>

#### Primary recall by citation subtype (`1,240` sub-tagged docs)

| Citation subtype | Found | Recall |
|---|---:|---:|
| Reported cases (`[2016] 1 SCR 631`, `410 U.S. 113`) | `17,187 / 17,401` | **98.8%** |
| Neutral citations (`2016 SCC 27`, `[2020] UKSC 1`) | `5,030 / 5,134` | **98.0%** |
| Docket-cited unreported decisions (`Case No. ...`, `Writ Petition ...`) | `3,276 / 3,570` | **91.8%** |
| Date/court-only unreported & foreign civil-law rulings | `702 / 1,084` | **64.8%** |
| Chapter statutes (`R.S.C. 1985, c. C-46`, `Cap. 32`) | `1,531 / 1,543` | **99.2%** |
| Codes & regulation series (`42 U.S.C. § 1983`, `SOR/2000-187`) | `1,167 / 1,187` | **98.3%** |
| Numbered Acts & instruments (`Act No. 23 of 1979`, `2000 No 24`) | `2,851 / 3,070` | **92.9%** |

#### Precision breakdown across all `225,902` predictions (`2,248` docs)

| Prediction class | Total | All 4 fields exact | Core exact (style/pin differs) | Core inside wider gold `<cite>` | Core boundary mismatch | Non-`<cite>` field overlap | No gold overlap |
|---|---:|---:|---:|---:|---:|---:|---:|
| **Locatable cores** (neutral, reporter, CanLII, statute, code, ECLI, URL) | `57,007` | `66.5%` | `13.7%` | `14.8%` | `1.7%` | `2.6%` | `0.6%` |
| **Dockets** (court files & unreported case numbers) | `8,223` | `32.0%` | `13.5%` | `46.5%` | `2.5%` | `1.5%` | `4.0%` |
| **Named works, short forms & references** | `160,672` | `75.3%` | `4.1%` | `3.8%` | `2.0%` | `13.6%` | `1.3%` |
| **All predictions** | `225,902` | `71.5%` | `6.8%` | `8.1%` | `1.9%` | `10.4%` | `1.2%` |

</details>

<details>
<summary>Per-jurisdiction scores (95–100 docs each)</summary>

| Jurisdiction | Docs | Full case citations | Formal legislation | Linking accuracy | Left unlinked | Parallel & authority grouping |
|---|---:|---:|---:|---:|---:|---:|
| Australia (`au`) | 100 | 97.5% | 92.7% | 97.6% | 36.3% | 97.4% |
| Bangladesh (`bd`) | 100 | 91.4% | 89.0% | 98.1% | 39.9% | 95.8% |
| Canada (`ca`) | 99 | 98.4% | 95.3% | 97.0% | 39.6% | 96.4% |
| Caribbean (`carib`) | 98 | 96.6% | 95.9% | 95.4% | 40.5% | 87.5% |
| Hong Kong (`hk`) | 97 | 96.8% | 96.9% | 96.8% | 34.0% | 92.0% |
| Ireland (`ie`) | 98 | 95.8% | 91.4% | 96.7% | 38.2% | 94.3% |
| India (`in`) | 98 | 96.9% | 97.1% | 98.2% | 49.7% | 95.1% |
| International (`int`) | 98 | 96.4% | 94.1% | 94.2% | 41.5% | 97.1% |
| Kenya (`ke`) | 98 | 89.8% | 92.9% | 95.6% | 40.7% | 89.8% |
| Sri Lanka (`lk`) | 97 | 90.3% | 94.9% | 98.2% | 37.6% | 94.8% |
| Malawi (`mw`) | 95 | 92.9% | 94.8% | 95.2% | 38.2% | 90.8% |
| Malaysia (`my`) | 98 | 97.9% | 94.7% | 96.6% | 34.6% | 93.5% |
| Nigeria (`ng`) | 97 | 96.3% | 95.1% | 95.5% | 38.2% | 89.5% |
| Northern Ireland (`nir`) | 97 | 93.5% | 84.9% | 94.9% | 49.0% | 95.0% |
| New Zealand (`nz`) | 99 | 95.5% | 90.5% | 95.8% | 38.2% | 95.1% |
| Philippines (`ph`) | 96 | 95.8% | 90.8% | 94.6% | 41.9% | 87.3% |
| Scotland (`sct`) | 99 | 97.7% | 83.0% | 97.2% | 50.9% | 95.8% |
| Singapore (`sg`) | 96 | 96.8% | 95.2% | 97.8% | 44.8% | 96.9% |
| Tanzania (`tz`) | 97 | 94.3% | 98.4% | 96.8% | 38.9% | 89.3% |
| United Kingdom (`uk`) | 98 | 95.8% | 94.8% | 94.8% | 31.3% | 96.0% |
| United States (`us`) | 98 | 95.1% | 95.6% | 97.4% | 23.3% | 92.0% |
| Vanuatu (`vu`) | 97 | 94.4% | 97.5% | 97.2% | 41.1% | 87.3% |
| South Africa (`za`) | 98 | 96.1% | 96.4% | 98.1% | 40.2% | 91.8% |

</details>

## Provenance & Licensure by Jurisdiction

| Code | Styles | Public Docs (J / NJ) | Annotated | Primary Provenance | Governing Licensure / Statutory Basis |
|---|---|---:|---:|---|---|
| `au` | `aglc` | 256 (192 / 64) | 100 | NSW Caselaw, Federal Court & High Court via OALC & `corto-ai/nsw-caselaw`; QUT *LTHJ*, *IJCJSD*, *AJLR* | `CC BY 4.0` (OALC, LTHJ, IJCJSD, DOAJ); NSW Caselaw Open Licence; Commonwealth Crown Copyright (`hcourt.gov.au`) |
| `bd` | `commonwealth` | 136 (72 / 64) | 100 | Supreme Court of Bangladesh (`supremecourt.gov.bd`); open-access law journals | Public domain (Bangladesh Copyright Act 2000 s 72(1)(q) / 2023 Act); `CC BY 4.0` |
| `ca` | `mcgill` | 256 (192 / 64) | 99 | SCC, FCA, FC, CMAC, TCC & ONCA (via A2AJ & Decisia PDFs); factums; ULCC, CIAJ, CFCJ; *Dalhousie LJ*, *CJLJ*, *CJLS*, Érudit | Court reproduction notices (unofficial reproductions; see notes below); Reproduction of Federal Law Order (`SI/97-5`); `CC BY 4.0` |
| `carib` | `commonwealth` | 256 (192 / 64) | 98 | ECSC, CCJ, Jamaica CA, Trinidad & Tobago Judiciary, Barbados ERT; UWI, *VUWLR*, Cambridge OA | Official court public records / Open Judgments; `CC BY` & OA journals |
| `hk` | `oscola` | 255 (192 / 63) | 97 | HK Judiciary & HKLII, Board of Review (`info.gov.hk`), MMT (`mmt.gov.hk`); DOJ, IRD DIPNs, SFC; OA journals | HK Judiciary / HKLII public domain decisions; `DATA.GOV.HK` Terms; `CC BY 4.0` |
| `ie` | `oscola` | 256 (192 / 64) | 98 | Courts Service (`courts.ie`), WRC, An Bord Pleanála, FSPO; Law Reform Commission; Irish OA repositories | Public domain judgments; Irish PSI Open Data (`CC BY 4.0`); LRC Open Data |
| `in` | `commonwealth` | 255 (192 / 63) | 98 | Indian High Courts & Supreme Court via AWS Open Data; *NUJS*, *Christ*, *Panjab*, *NLIU* law reviews | `CC BY 4.0` (AWS Open Data) & Indian Copyright Act 1957 s 52(1)(q); GODL-India; `CC BY` / OA |
| `int` | `commonwealth` | 256 (46 / 210) | 98 | CJEU, General Court & AG opinions (`eur-lex.europa.eu`), ECtHR HUDOC, UNDT/UNAT, ITLOS; OA journals | EU Open Data (Decision 2011/833/EU); CoE ECtHR HUDOC; UN & ITLOS public documents; `CC BY` |
| `ke` | `commonwealth` | 256 (192 / 64) | 98 | IHRDA Case Law Analyser, Judiciary of Kenya, Kenya Law (`new.kenyalaw.org` & MakiniAI), PPARB, EACJ, AfCHPR; *AHRLJ*, *Kabarak LR* | `CC BY 4.0` (Kenya Law / MakiniAI, SciELO AHRLJ, Kabarak OJS); public domain / OA |
| `lk` | `commonwealth` | 138 (89 / 49) | 97 | Supreme Court of Sri Lanka (`supremecourt.lk`); Law Commission; Cambridge & OA journals | Public domain (Intellectual Property Act No. 36 of 2003 s 8(b)); `CC BY 4.0` |
| `mw` | `commonwealth` | 115 (52 / 63) | 95 | Judiciary of Malawi (`judiciary.mw`), RAT eLibrary; *PELJ* & OA journals | Public domain (Copyright Act 2016 s 28(a)); `CC BY 4.0` (1 `CC-BY-SA` article) |
| `my` | `commonwealth` | 256 (192 / 64) | 98 | Malaysian Judiciary (`efs.kehakiman.gov.my`), LHDN, Industrial Court, MyCC; SUHAKAM; *UUMJLS* | Official statutory public domain; `CC BY 4.0` & 3 `CC BY-SA 4.0` OA articles |
| `ng` | `oscola` | 256 (192 / 64) | 97 | NICN, Tax Appeal Tribunal, Supreme Court of Nigeria, Edo State & FCT High Courts, ECOWAS Court; PLAC & NIALS; AJOL & OA | Official court public domain decisions; PLAC & NIALS OA; `CC BY 4.0` / DOAJ |
| `nir` | `oscola` | 123 (87 / 36) | 97 | Judiciary of Northern Ireland (`judiciaryni.uk`); Cambridge & UK OA journals | Open Government Licence v3.0; `CC BY 4.0` |
| `nz` | `nzlsg` | 256 (192 / 64) | 99 | NZ Courts via OpenLaw NZ (`justice.govt.nz`, `courtsofnz.govt.nz`), Employment Court, Commerce Commission, LCRO, HPDT, ERA; *VUWLR* | NZ Open Court Judgments (OpenLaw NZ); `CC BY 4.0`; NZ Crown Copyright |
| `ph` | `bluebook`, `commonwealth` | 255 (192 / 63) | 96 | Supreme Court of the Philippines (`lawphil.net`, `sc.judiciary.gov.ph`), PhCC; *Ateneo LJ*, *PLJ*, *UST LR* | Republic Act No. 8293 s 176 public domain; `CC BY 4.0`, 4 `CC BY-SA 4.0` & OA |
| `sct` | `oscola` | 227 (192 / 35) | 99 | Scottish Courts and Tribunals Service (`scotcourts.gov.uk`); OA scholarship | Open Government Licence v3.0; `CC BY 4.0` |
| `sg` | `oscola` | 255 (192 / 63) | 96 | Singapore Judiciary (`elitigation.sg`, `gov.sg`), PDPC; AGC, MAS, CCCS, IRAS; DR-NTU & DOAJ | Public domain Judiciary decisions; Singapore Open Data Licence; OA |
| `tz` | `commonwealth` | 133 (76 / 57) | 97 | Judiciary of Tanzania (`emaktaba.judiciary.go.tz`); *AHRLJ* & OA journals | Public domain (Copyright and Neighbouring Rights Act, Cap. 218 s 7(a)); `CC BY 4.0` |
| `uk` | `oscola` | 256 (192 / 64) | 98 | UKSC (`supremecourt.uk`), `judiciary.uk`, GOV.UK tribunals (EAT, UT-AAC, UT-TCC, ET, FTT-PC); *Denning LJ*, *LEAD*, *OJLS*, *UCLJLJ*, *NILQ* | Open Government Licence v3.0; `CC BY` / DOAJ journals |
| `us` | `bluebook` | 256 (192 / 64) | 98 | Federal appellate & district opinions via CourtListener / Free Law Project, `govinfo.gov`, `supremecourt.gov`, SEC; briefs; *Texas LR*, *BTLJ* | Public domain under 17 U.S.C. § 105; `CC BY 4.0` law review OA |
| `vu` | `commonwealth` | 128 (94 / 34) | 97 | Judiciary of Vanuatu (`courts.gov.vu`); Cambridge & OA scholarship | Public domain (Copyright and Related Rights Act, Cap. 277 s 7(b)); `CC BY 4.0` |
| `za` | `saflii`, `oscola` | 256 (192 / 64) | 98 | Constitutional Court, SARS tax judgments, SCA via DSFSI `zasca-sum`, CER, CSOS, Competition Tribunal; *De Jure*, *PELJ* | Public domain (Copyright Act 98 of 1978 s 12(8)); 22 `CC BY-SA 4.0` (`dsfsi/zasca-sum`); `CC BY 4.0` |

## Licensure, Attribution & Reuse Notes

1. **Manifest-level authority:** Always inspect `license` and `source_url` in [`manifests/<jur>.jsonl`](manifests/) before redistribution:
   - **No `NC`, `ND`, or UK TNA Open Justice Licence rows** are included in `benchmarks/public/`.
   - **`nz-local-nzsc-2023-92c4f16e`** carries `"NZ Crown Copyright / Open Justice"` — a New Zealand Supreme Court judgment from `courtsofnz.govt.nz` (not the UK TNA Open Justice Licence).
   - **`CC BY-SA 4.0` (30 docs):** 22 `za` SCA judgments (`dsfsi/zasca-sum`), 4 `ph`, 3 `my`, and 1 `mw` scholarship articles carry share-alike terms.
   - **Canadian court notices:** A2AJ-sourced Canadian federal/ONCA judgments retain upstream court reproduction notices (unofficial reproductions; downstream users remain responsible for publication bans, statutory anonymity rules, and privacy obligations).
   - **Missing URLs:** All 5,092 public rows carry license metadata; three US district court records (`us-court-ilnd-360networks`, `us-court-txsd-omni`, `us-court-txsd-westport`) lack `source_url`.

2. **Upstream Dataset Attribution:** Open Australian Legal Corpus (OALC, `CC BY 4.0`), NSW Caselaw Open Licence / `corto-ai/nsw-caselaw`, A2AJ Canadian Legal Data, Free Law Project / CourtListener, Indian High Court Judgments on AWS Open Data (`CC BY 4.0`), EUR-Lex (Decision 2011/833/EU), Council of Europe ECtHR HUDOC, OpenLaw NZ, MakiniAI / Kenya Law Corpus, IHRDA African Human Rights Case Law Analyser, DSFSI ZASCA-Sum (`CC BY-SA 4.0`), SciELO South Africa, LawPhil, HKLII, Singapore eLitigation, and DOAJ / OJS open-access legal journals.

## Layout

- `manifests/<jur>.jsonl`: 23 per-jurisdiction manifests (`5,092` rows total).
- `gold/version3/<jur>.jsonl`: 23 per-jurisdiction annotation files (`2,248` docs total; each JSONL row holds `doc`, `authorities`, and `mentions`).
- `text/<id>.txt`: Plain-text benchmark documents (`5,092` files).
- [`qc_flags.jsonl`](qc_flags.jsonl): Automated QC flags for reading-order inversions, mid-sentence footnotes, font/OCR issues, and near-duplicates.
- [`synth/`](synth/) & [`generate_synth.py`](generate_synth.py): Synthetic messy drafts covering 6 citation style guides with injected author errors.
- [`admit_doc.py`](admit_doc.py): Programmatic corpus admission gate.

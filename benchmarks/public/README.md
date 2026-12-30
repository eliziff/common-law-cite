# Public Multi-Jurisdictional Citation Benchmark

Redistributable multi-jurisdictional citation benchmark covering **4,485 openly licensed, born-digital legal documents** across **23 jurisdictions** (judgments plus non-judgments spanning briefs/factums, law reform and regulatory reports, Advocate General opinions, and open-access legal scholarship), with **2,005 annotated gold documents** (`83`–`88` per jurisdiction).

Extracted plain text lives in [`text/`](text/) and per-document manifests live in [`manifests/<jur>.jsonl`](manifests/). Each manifest row records `id`, `corpus_path`, `bucket`, `jurisdiction`, `subjurisdiction`, `court_level`, `court`/`reporter`, `era`, `text_reader`, `source_url`, and upstream `license`.

## Quick start (score any extractor)

Build the scorer once from the repository root:

```sh
cargo build --release -p common-law-cite-cli --bin gold-packets
```

### 1. Score `common-law-cite` on all 23 jurisdictions (`2,005` docs)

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

## Results (`common-law-cite`, 2,005 docs, `97.7 MB`, `--scoped`)

<details>
<summary>Citation-type recall & precision decomposition</summary>

#### Primary recall by citation subtype (`1,007` sub-tagged docs)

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

</details>

<details>
<summary>Per-jurisdiction scores (83–88 docs each)</summary>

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

## Provenance & Licensure by Jurisdiction

| Code | Styles | Public Docs (J / NJ) | Annotated | Primary Provenance | Governing Licensure / Statutory Basis |
|---|---|---:|---:|---|---|
| `au` | `aglc` | 240 (192 / 48) | 88 | NSW Caselaw, Federal Court & High Court via OALC & `corto-ai/nsw-caselaw`; QUT *LTHJ*, *IJCJSD*, *AJLR* | `CC BY 4.0` (OALC, LTHJ, IJCJSD, DOAJ); NSW Caselaw Open Licence; Commonwealth Crown Copyright (`hcourt.gov.au`) |
| `bd` | `commonwealth` | 88 (65 / 23) | 88 | Supreme Court of Bangladesh (`supremecourt.gov.bd`); open-access law journals | Public domain (Bangladesh Copyright Act 2000 s 72(1)(q) / 2023 Act); `CC BY 4.0` |
| `ca` | `mcgill` | 256 (192 / 64) | 88 | SCC, FCA, FC, CMAC, TCC & ONCA (via A2AJ & Decisia PDFs); factums; ULCC, CIAJ, CFCJ; *Dalhousie LJ*, *CJLJ*, *CJLS*, Érudit | Court reproduction notices (unofficial reproductions; see notes below); Reproduction of Federal Law Order (`SI/97-5`); `CC BY 4.0` |
| `carib` | `commonwealth` | 255 (192 / 63) | 88 | ECSC, CCJ, Jamaica CA, Trinidad & Tobago Judiciary, Barbados ERT; UWI, *VUWLR*, Cambridge OA | Official court public records / Open Judgments; `CC BY` & OA journals |
| `hk` | `oscola` | 235 (192 / 43) | 86 | HK Judiciary & HKLII, Board of Review (`info.gov.hk`), MMT (`mmt.gov.hk`); DOJ, IRD DIPNs, SFC; OA journals | HK Judiciary / HKLII public domain decisions; `DATA.GOV.HK` Terms; `CC BY 4.0` |
| `ie` | `oscola` | 255 (192 / 63) | 87 | Courts Service (`courts.ie`), WRC, An Bord Pleanála, FSPO; Law Reform Commission; Irish OA repositories | Public domain judgments; Irish PSI Open Data (`CC BY 4.0`); LRC Open Data |
| `in` | `commonwealth` | 252 (192 / 60) | 88 | Indian High Courts & Supreme Court via AWS Open Data; *NUJS*, *Christ*, *Panjab*, *NLIU* law reviews | `CC BY 4.0` (AWS Open Data) & Indian Copyright Act 1957 s 52(1)(q); GODL-India; `CC BY` / OA |
| `int` | `commonwealth` | 245 (46 / 199) | 88 | CJEU, General Court & AG opinions (`eur-lex.europa.eu`), ECtHR HUDOC, UNDT/UNAT, ITLOS; OA journals | EU Open Data (Decision 2011/833/EU); CoE ECtHR HUDOC; UN & ITLOS public documents; `CC BY` |
| `ke` | `commonwealth` | 255 (191 / 64) | 87 | IHRDA Case Law Analyser, Judiciary of Kenya, Kenya Law (`new.kenyalaw.org` & MakiniAI), PPARB, EACJ, AfCHPR; *AHRLJ*, *Kabarak LR* | `CC BY 4.0` (Kenya Law / MakiniAI, SciELO AHRLJ, Kabarak OJS); public domain / OA |
| `lk` | `commonwealth` | 88 (78 / 10) | 88 | Supreme Court of Sri Lanka (`supremecourt.lk`); Law Commission; Cambridge & OA journals | Public domain (Intellectual Property Act No. 36 of 2003 s 8(b)); `CC BY 4.0` |
| `mw` | `commonwealth` | 83 (51 / 32) | 83 | Judiciary of Malawi (`judiciary.mw`), RAT eLibrary; *PELJ* & OA journals | Public domain (Copyright Act 2016 s 28(a)); `CC BY 4.0` (1 `CC-BY-SA` article) |
| `my` | `commonwealth` | 239 (192 / 47) | 88 | Malaysian Judiciary (`efs.kehakiman.gov.my`), LHDN, Industrial Court, MyCC; SUHAKAM; *UUMJLS* | Official statutory public domain; `CC BY 4.0` & 3 `CC BY-SA 4.0` OA articles |
| `ng` | `oscola` | 256 (192 / 64) | 88 | NICN, Tax Appeal Tribunal, Supreme Court of Nigeria, Edo State & FCT High Courts, ECOWAS Court; PLAC & NIALS; AJOL & OA | Official court public domain decisions; PLAC & NIALS OA; `CC BY 4.0` / DOAJ |
| `nir` | `oscola` | 88 (74 / 14) | 88 | Judiciary of Northern Ireland (`judiciaryni.uk`); Cambridge & UK OA journals | Open Government Licence v3.0; `CC BY 4.0` |
| `nz` | `nzlsg` | 256 (192 / 64) | 88 | NZ Courts via OpenLaw NZ (`justice.govt.nz`, `courtsofnz.govt.nz`), Employment Court, Commerce Commission, LCRO, HPDT, ERA; *VUWLR* | NZ Open Court Judgments (OpenLaw NZ); `CC BY 4.0`; NZ Crown Copyright |
| `ph` | `bluebook`, `commonwealth` | 255 (192 / 63) | 88 | Supreme Court of the Philippines (`lawphil.net`, `sc.judiciary.gov.ph`), PhCC; *Ateneo LJ*, *PLJ*, *UST LR* | Republic Act No. 8293 s 176 public domain; `CC BY 4.0`, 4 `CC BY-SA 4.0` & OA |
| `sct` | `oscola` | 88 (78 / 10) | 88 | Scottish Courts and Tribunals Service (`scotcourts.gov.uk`); OA scholarship | Open Government Licence v3.0; `CC BY 4.0` |
| `sg` | `oscola` | 254 (192 / 62) | 86 | Singapore Judiciary (`elitigation.sg`, `gov.sg`), PDPC; AGC, MAS, CCCS, IRAS; DR-NTU & DOAJ | Public domain Judiciary decisions; Singapore Open Data Licence; OA |
| `tz` | `commonwealth` | 87 (63 / 24) | 87 | Judiciary of Tanzania (`emaktaba.judiciary.go.tz`); *AHRLJ* & OA journals | Public domain (Copyright and Neighbouring Rights Act, Cap. 218 s 7(a)); `CC BY 4.0` |
| `uk` | `oscola` | 121 (60 / 61) | 86 | UKSC (`supremecourt.uk`), `judiciary.uk`, GOV.UK tribunals (EAT, UT-AAC, UT-TCC, ET, FTT-PC); *Denning LJ*, *LEAD*, *OJLS*, *UCLJLJ*, *NILQ* | Open Government Licence v3.0; `CC BY` / DOAJ journals |
| `us` | `bluebook` | 247 (192 / 55) | 86 | Federal appellate & district opinions via CourtListener / Free Law Project, `govinfo.gov`, `supremecourt.gov`, SEC; briefs; *Texas LR*, *BTLJ* | Public domain under 17 U.S.C. § 105; `CC BY 4.0` law review OA |
| `vu` | `commonwealth` | 89 (82 / 7) | 88 | Judiciary of Vanuatu (`courts.gov.vu`); Cambridge & OA scholarship | Public domain (Copyright and Related Rights Act, Cap. 277 s 7(b)); `CC BY 4.0` |
| `za` | `saflii`, `oscola` | 253 (192 / 61) | 85 | Constitutional Court, SARS tax judgments, SCA via DSFSI `zasca-sum`, CER, CSOS, Competition Tribunal; *De Jure*, *PELJ* | Public domain (Copyright Act 98 of 1978 s 12(8)); 22 `CC BY-SA 4.0` (`dsfsi/zasca-sum`); `CC BY 4.0` |

## Licensure, Attribution & Reuse Notes

1. **Manifest-level authority:** Always inspect `license` and `source_url` in [`manifests/<jur>.jsonl`](manifests/) before redistribution:
   - **No `NC`, `ND`, or UK TNA Open Justice Licence rows** are included in `benchmarks/public/`.
   - **`nz-local-nzsc-2023-92c4f16e`** carries `"NZ Crown Copyright / Open Justice"` — a New Zealand Supreme Court judgment from `courtsofnz.govt.nz` (not the UK TNA Open Justice Licence).
   - **`CC BY-SA 4.0` (30 docs):** 22 `za` SCA judgments (`dsfsi/zasca-sum`), 4 `ph`, 3 `my`, and 1 `mw` scholarship articles carry share-alike terms.
   - **Canadian court notices:** A2AJ-sourced Canadian federal/ONCA judgments retain upstream court reproduction notices (unofficial reproductions; downstream users remain responsible for publication bans, statutory anonymity rules, and privacy obligations).
   - **Missing URLs:** All 4,485 public rows carry license metadata; three US district court records (`us-court-ilnd-360networks`, `us-court-txsd-omni`, `us-court-txsd-westport`) lack `source_url`.

2. **Upstream Dataset Attribution:** Open Australian Legal Corpus (OALC, `CC BY 4.0`), NSW Caselaw Open Licence / `corto-ai/nsw-caselaw`, A2AJ Canadian Legal Data, Free Law Project / CourtListener, Indian High Court Judgments on AWS Open Data (`CC BY 4.0`), EUR-Lex (Decision 2011/833/EU), Council of Europe ECtHR HUDOC, OpenLaw NZ, MakiniAI / Kenya Law Corpus, IHRDA African Human Rights Case Law Analyser, DSFSI ZASCA-Sum (`CC BY-SA 4.0`), SciELO South Africa, LawPhil, HKLII, Singapore eLitigation, and DOAJ / OJS open-access legal journals.

## Layout

- `manifests/<jur>.jsonl`: 23 per-jurisdiction manifests (`4,485` rows total).
- `gold/version3/<jur>.jsonl`: 23 per-jurisdiction annotation files (`2,005` docs total; each JSONL row holds `doc`, `authorities`, and `mentions`).
- `text/<id>.txt`: Plain-text benchmark documents (`4,485` files).
- [`qc_flags.jsonl`](qc_flags.jsonl): Automated QC flags for reading-order inversions, mid-sentence footnotes, font/OCR issues, and near-duplicates.
- [`synth/`](synth/) & [`generate_synth.py`](generate_synth.py): Synthetic messy drafts covering 6 citation style guides with injected author errors.
- [`admit_doc.py`](admit_doc.py): Programmatic corpus admission gate.

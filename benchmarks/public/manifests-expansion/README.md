# Expansion Candidate Manifests (Additional Common-Law & Mixed Jurisdictions)

Candidate manifests for **7 additional common-law and mixed jurisdictions** (`128` diverse documents each = **896 total**: `96` judgments + `32` non-judgments per jurisdiction), kept intentionally **outside** `benchmarks/public/manifests/` and outside the active `version3` gold run.

All rows point to verified, directly reachable URLs from official judiciary/law-reform portals or OpenAlex articles strictly filtered to `primary_location.license:cc-by` (`CC BY 4.0`). No `CC BY-NC`, `CC BY-ND`, `CC BY-SA`, TNA Open Justice Licence, or anti-scraping LII wrappers (BAILII, CanLII, AustLII, PacLII, `tanzlii.org`/`ulii.org` `ai-train=no`) are included.

## Viable Jurisdictions (`128` docs each)

| Code | Jurisdiction | Legal System & Citation Conventions | Rows (J / NJ) | Courts / Divisions | Era Span | License Basis |
|---|---|---|---:|---:|---|---|
| `sct` | Scotland | Mixed Roman-Scots + common law (`CSIH`, `CSOH`, `HCJAC`, `SAC`, `SC`, `SLT`, `SCLR`, `asp`, Institutional Writers) | 128 (96 / 32) | 13 | 1973–2026 | Open Government Licence v3.0 (`scotcourts.gov.uk`) + `CC BY 4.0` |
| `nir` | Northern Ireland | Devolved UK common law (`NICA`, `NIKB`, `NIQB`, `NICh`, `NIFam`, `NICC`, `NI`, `nia`, NI Orders) | 128 (96 / 32) | 11 | 1998–2026 | Open Government Licence v3.0 (`judiciaryni.uk`) + `CC BY 4.0` |
| `lk` | Sri Lanka | Mixed Roman-Dutch + common law (`Sri L.R.`, `N.L.R.`, `SC Appeal`, `SC FR`, `SC CHC`, `SC Writ`) | 128 (96 / 32) | 6 | 1979–2026 | Public domain (Intellectual Property Act No. 36 of 2003, s. 8(b)) + `CC BY 4.0` |
| `tz` | Tanzania | East African common law (`TZCA`, `TZHC`, `TLR`, `EA`, Commercial/Land/Labour divisions) | 128 (96 / 32) | 5 | 1992–2026 | Public domain (Copyright and Neighbouring Rights Act, Cap. 218, s. 7(a)) + `CC BY 4.0` |
| `mw` | Malawi | Southern African common law (`MSCA`, `MWHC`, `MLR`, `ALR Mal.`, Constitutional/Commercial divisions) | 128 (96 / 32) | 4 | 2001–2026 | Public domain (Copyright Act, 2016, s. 28(a)) + `CC BY 4.0` |
| `vu` | Vanuatu | Pacific common law + Anglo-French Condominium heritage (`VUCA`, `VUSC`, `VUMC`, Island Court) | 128 (96 / 32) | 5 | 1985–2026 | Public domain (Copyright and Related Rights Act, Cap. 277, s. 7(b)) + `CC BY 4.0` |
| `bd` | Bangladesh | South Asian common law (`DLR (AD/HCD)`, `BSCR`, `BLD`, `BLC`, `SCOB`, pre-1971 `PLD`/`AIR`) | 128 (96 / 32) | 2 | 1953–2026 | Public domain (Copyright Act, 2000, s. 72(1)(q) / 2023 Act) + `CC BY 4.0` |

## Deferred or Excluded Candidates

- **Live access / bot-gate / infrastructure blocks (deferred):** Pakistan (`supremecourt.gov.pk` 403, `data.lhc.gov.pk` timeout, `caselaw.shc.gov.pk` login-walled), Namibia (`judiciary.na` Cloudflare), Sri Lanka Court of Appeal (`courtofappeal.lk` Cloudflare), Zimbabwe (`jsc.org.zw` broken TLS chain), Turks & Caicos (`tcilii.org` 403), Tonga (`ago.gov.to` disconnect / `legislation.gov.to` DNS), Israel (`supreme.court.gov.il` English search requires SharePoint JS), Rwanda (`amategeko.gov.rw` SPA & predominantly Kinyarwanda), Mauritius (MauPass login on archives).
- **License / statutory basis exclusions:** Ghana, Zambia, Fiji, and Brunei lack upfront blanket statutory public-domain exclusions for judgments; PNG, Samoa, Solomon Islands, and Botswana judgments are primarily bulk-hosted on PacLII/LII portals with scraping/redistribution restrictions; Jersey (`jerseylaw.je` judgments) and Barbados (`barbadoslawcourts.gov.bb`) assert All Rights Reserved.

## Ingestion Pipeline Boundaries

All entries carry `"status": "candidate_unfetched"`. When promoting any jurisdiction into the benchmark:

1. **`legal-pdf-parser`**: extract born-digital PDFs into clean reading-order LF UTF-8 text (reject scanned/image-only PDFs at extraction time, especially on `bd`, `lk`, `mw`).
2. **`legal-structure`**: extract native HTML/XML scholarship and decisions with separated footnotes (zero mid-sentence footnote interleaving or glued superscripts).
3. **`admit_doc.py` -> `common-law-cite`**: enforce clean-text admission gates (`1,000–150,000` chars, zero U+FFFD/PUA/mojibake, `<3` dot-leader runs, `<2` glued superscripts, avg line >= 35, `>= 20` citation signals) before benchmarking or gold annotation.

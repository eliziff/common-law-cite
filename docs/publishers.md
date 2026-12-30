# Public Source Links

`common-law-cite` generates public URLs for full citations only when a citation maps deterministically to a publisher's URL structure. Ambiguous citations, portals backed by opaque record IDs, and ranges outside a publisher's online archive return `null` rather than guessing.

## Case law

| Jurisdiction | Portal | Supported citations | Example |
|---|---|---|---|
| Australia (`au`) | [AustLII](https://www.austlii.edu.au/) | Neutral citations across 41 federal, state, and territory courts (`HCA`, `FCA`, `NSWCA`, `VSCA`, …) | `[2020] HCA 1` → `austlii.edu.au/cgi-bin/viewdoc/au/cases/cth/HCA/2020/1.html` |
| Canada (`ca`) | [CanLII](https://www.canlii.org/) | Neutral and CanLII citations across 424 federal, provincial, territorial, and tribunal databases (EN and FR; supports `#parN` anchors) | `2016 SCC 27` → `canlii.org/en/ca/scc/doc/2016/2016scc27/2016scc27.html` |
| European Union (`int`) | [EUR-Lex](https://eur-lex.europa.eu/) | CJEU, General Court, and Civil Service Tribunal ECLIs (`ECLI:EU:C/T/F:YYYY:N`) | `ECLI:EU:C:2020:559` → `eur-lex.europa.eu/legal-content/EN/TXT/?uri=ecli:ECLI:EU:C:2020:559` |
| Hong Kong (`hk`) | [HKLII](https://www.hklii.hk/) | Neutral citations (`HKCFA`, `HKCA`, `HKCFI`, `HKDC`, `HKFC`, `HKLT`) | `[2020] HKCFA 1` → `hklii.hk/en/cases/hkcfa/2020/1` |
| Ireland (`ie`) | [BAILII](https://www.bailii.org/) | Neutral citations (`IESC`, `IECA`, `IEHC`) | `[2020] IESC 1` → `bailii.org/ie/cases/IESC/2020/2020_IESC_1.html` |
| Jamaica (`jm`) | [CommonLII](https://www.commonlii.org/) | Bare `JMCA` and `JMSC` neutral citations | `[2008] JMSC 69` → `commonlii.org/jm/cases/JMSC/2008/69.html` |
| Kenya (`ke`) | [Kenya Law](https://kenyalaw.org/) | Neutral citations (`KESC`, `KECA`, `KEHC`, `KEELRC`, `KEELC`, `KEMC`) | `[2023] KESC 1` → `kenyalaw.org/akn/ke/judgment/kesc/2023/1` |
| Malawi (`mw`) | [MalawiLII](https://malawilii.org/) | Neutral citations (`MWSC`, `MWHC`, `MWHCComm`, `MWIRC`) | `[2023] MWSC 1` → `malawilii.org/akn/mw/judgment/mwsc/2023/1` |
| New Zealand (`nz`) | [NZLII](https://www.nzlii.org/) | Neutral citations (`NZSC`, `NZCA`, `NZHC`, `NZEmpC`, `NZEnvC`, `NZDC`, `NZFC`, `NZLVT`) | `[2020] NZSC 1` → `nzlii.org/nz/cases/NZSC/2020/1.html` |
| Nigeria (`ng`) | [NigeriaLII](https://nigerialii.org/) | Neutral citations (`NGSC`, `NGCA`) | `[2023] NGSC 1` → `nigerialii.org/akn/ng/judgment/ngsc/2023/1` |
| Singapore (`sg`) | [eLitigation](https://www.elitigation.sg/) | Neutral citations (`SGCA`, `SGHC`, `SGHC(A)`, `SGHC(I)`, `SGDC`, `SGMC`, `SGFC`) | `[2026] SGDC 407` → `elitigation.sg/gd/s/2026_SGDC_407` |
| South Africa (`za`) | [SAFLII](https://www.saflii.org/) | Neutral citations across 11 courts (`ZACC`, `ZASCA`, `ZAGPJHC`, `ZAWCHC`, …) | `[2020] ZACC 1` → `saflii.org/za/cases/ZACC/2020/1.html` |
| Tanzania (`tz`) | [TanzLII](https://tanzlii.org/) | Neutral citations (`TZCA`, `TZHC`, `TZHCComD`, `TZHCLD`, `TZHCLandD`) | `[2023] TZHCComD 83` → `tanzlii.org/akn/tz/judgment/tzhccomd/2023/83` |
| United Kingdom (`uk`, `sct`, `nir`) | [Find Case Law](https://caselaw.nationalarchives.gov.uk/), [BAILII](https://www.bailii.org/) | Neutral citations across UK apex, England & Wales (`UKSC`, `UKPC`, `EWCA`, `EWHC` divisions, `EWFC`, `EWCC`, `EWCR`, `UKUT`, `UKFTT`, `UKIPTrib`, `UKAIT`), Scotland (`CSIH`, `CSOH`, `HCJAC`, `SAC (Civ)`, `SAC (Crim)`, `UT`), and Northern Ireland (`NICA`, `NIQB`, `NIKB`, `NICh`, `NIFam`, `NICC`) | `[2026] EWCC 39` → `caselaw.nationalarchives.gov.uk/ewcc/2026/39`<br>`[2009] UKAIT 00001` → `bailii.org/uk/cases/UKIAT/2009/00001.html`<br>`[2023] UT 02` → `bailii.org/scot/cases/ScotUT/2023/2023ut02.html` |
| United States (`us`) | [CourtListener](https://www.courtlistener.com/) | US reporter citations from `reporters-db` | `410 U.S. 113` → `courtlistener.com/c/U.S./410/113/` |
| Vanuatu (`vu`) | [PacLII](https://www.paclii.org/) | Neutral citations (`VUCA`, `VUSC`, `VUMC`) | `[2020] VUCA 1` → `paclii.org/vu/cases/VUCA/2020/1.html` |

## Legislation

| Jurisdiction | Portal | Supported citations | Notes |
|---|---|---|---|
| Canada (`ca`) | [CanLII](https://www.canlii.org/), [Justice Laws](https://laws-lois.justice.gc.ca/) | Federal and provincial statutes and regulations (EN and FR, incl. `RSC 1985`, annual `SC`, `SOR`/`SI`/`CRC`, provincial consolidations, and Constitution Acts; supports `#secN` / `#s-N` anchors) | CanLII preferred when both apply; Justice Laws used as fallback |
| European Union (`int`) | [EUR-Lex](https://eur-lex.europa.eu/) | Regulations, Directives, and Decisions (modern `YYYY/N`, older `N/YYYY` and `YY/N`, and Council/Commission/Implementing/Delegated prefixes) | Emits official ELI `/eli/{reg\|dir\|dec}/{year}/{num}/oj` |
| Hong Kong (`hk`) | [Hong Kong e-Legislation](https://www.elegislation.gov.hk/) | Ordinances and subsidiary legislation (`Cap. 32`, `Cap. 32A`, `Cap. 622`) | Requires `jurisdictionPriority: ["hk"]` so `Cap.` in other Commonwealth jurisdictions is not mislinked |
| Ireland (`ie`) | [Irish Statute Book](https://www.irishstatutebook.ie/) | Statutory Instruments (`S.I. No. 1/2020`, `S.I. No. 123 of 2019`) and Acts (`No. 37 of 2015`, 1922+) | Acts (`No. N of YYYY`) require `jurisdictionPriority: ["ie"]` |
| New Zealand (`nz`) | [New Zealand Legislation](https://www.legislation.govt.nz/) | Legislative Instruments (`LI 2016/225`, 2014+), Secondary Legislation (`SL 2022/15`, 2021+), Statutory Regulations (`SR 2004/427`, 1936+), and Public Acts (`2000 No 24`, 1841+) | `LI` and `SL` link unconditionally; `SR YYYY/N` and `YYYY No N` require `jurisdictionPriority: ["nz"]` |
| United Kingdom (`uk`, `sct`, `nir`) | [legislation.gov.uk](https://www.legislation.gov.uk/) | UK Public General Acts (`ukpga`, 1963+ and regnal years), Scottish (`asp`), Welsh (`anaw`, `asc`), and Northern Ireland (`nia`, incl. `(Northern Ireland) YYYY (c. N)`) Acts; Statutory Instruments and Rules (`uksi`, `ssi`, `nisr`, `nisi`) | Bare `YYYY No N` links to `uksi` when scoped to `uk`/`uk-sc`/`uk-ni` |
| United States (`us`) | [Cornell LII](https://www.law.cornell.edu/), [eCFR](https://www.ecfr.gov/), [Congress.gov](https://www.congress.gov/), [GovInfo](https://www.govinfo.gov/) | U.S. Code (`U.S.C.`/`U.S.C.A.`/`U.S.C.S.`), Code of Federal Regulations (`C.F.R.`), Public Laws (104th Congress / 1995+), Statutes at Large (Vol. 65 / 1951+), Federal Register (Vol. 59 / 1994+) | `Stat.` and `Fed. Reg.` use GPO's official `govinfo.gov/link/` service |

## Measured coverage (`1,637` public benchmark docs)

Scoped by document jurisdiction (`jurisdictionPriority`) across the 1,637-document public benchmark:

- **Neutral and CanLII case citations:** **93.2%** (`5,468 / 5,867`) link deterministically across all 23 jurisdictions, including Tanzania (`99.8%`), Vanuatu (`99.6%`), New Zealand (`99.5%`), Ireland (`99.5%`), Australia (`99.3%`), Canada (`98.9%`), Kenya (`96.3%`), Hong Kong (`96.2%`), Northern Ireland (`95.3%`), UK (`94.9%`), Scotland (`93.2%`), Malawi (`92.6%`), Singapore (`92.5%`), and South Africa (`88.1%`).
- **United States locatable primary citations:** **94.6%** (`2,622 / 2,773`) — **97.4%** of US reporter citations (`2,094 / 2,149` on `courtlistener.com`) and **85.3%** of formal legislation (`526 / 617`, including `96.6%` of `C.F.R.` citations on `ecfr.gov` and `87.7%` of code citations on `law.cornell.edu`).
- **Formal legislation (supported portals):** Hong Kong **95.6%** (`525 / 549` on `elegislation.gov.hk`), Ireland **82.6%** (`76 / 92` on `irishstatutebook.ie`), Canada **61.5%** (`318 / 517` on CanLII / Justice Laws), Scotland **53.6%**, Northern Ireland **34.8%**, plus **779** full EU ELI/ECLI links on `eur-lex.europa.eu`.

## When `jurisdictionPriority` is needed

Several short statute and regulation forms are shared across jurisdictions. With neutral defaults (`jurisdictionPriority: []`), `url()` abstains on these forms rather than guessing a country:

- **`Cap. N` / `Cap. NA`** — links to Hong Kong e-Legislation when `jurisdictionPriority` starts with `"hk"`.
- **`YYYY No N`** — links to `legislation.govt.nz` (Public Acts) when scoped to `"nz"`, and to `legislation.gov.uk` (`uksi`) when scoped to `"uk"`, `"uk-sc"`, or `"uk-ni"`.
- **`SR YYYY/N`** — links to `legislation.govt.nz` when scoped to `"nz"`, and to `legislation.gov.uk` (`nisr`) otherwise (explicit `S.R. (N.I.) YYYY/N` always links to `nisr`).
- **`No. N of YYYY`** — links to the Irish Statute Book when scoped to `"ie"`.

## Portals without deterministic citation URLs

Some courts and archives do not expose stable URLs keyed by neutral citation, so `url()` intentionally returns `null`:

- **Bangladesh (`bd`)** — Supreme Court of Bangladesh URLs use opaque numeric record IDs.
- **Caribbean Court of Justice (`carib`)** — `ccj.org` paths include upload-month segments rather than neutral citation numbers.
- **India (`in`)** — official Supreme Court and High Court portals use internal case IDs, and `liiofindia.org` sequential file numbers do not match official `INSC` neutral citation numbers.
- **Malaysia (`my`)** — `efs.kehakiman.gov.my` uses UUIDs, and CommonLII's `MYFC` archive ends in 2012.
- **Philippines (`ph`)** — decisions are cited by G.R. numbers and published under date/docket paths rather than a single neutral-citation URL scheme.
- **Sri Lanka (`lk`)** — `supremecourt.lk` organizes decisions by appeal number rather than neutral citation, and CommonLII's `LKSC` archive ends in 2012.
- **England & Wales Magistrates' Courts (`EWMC`) and Scottish High Court of Justiciary first-instance (`HCJ`)** — not published under neutral-citation URL paths on Find Case Law or BAILII (Scottish criminal appeals `HCJAC` are linked).
- **Pre-archive legislative ranges** — U.S. Public Laws before the 104th Congress (1995), Statutes at Large before Vol. 65 (1951), Federal Register before Vol. 59 (1994), and UK Public General Acts before 1963 without a regnal year.

Note also that some Canadian CanLII database codes (such as `ONLTB` or `ABAER`) are recorded in the court registry as neutral-style identifiers, so a citation written like `2021 ONLTB 5` is accepted and keyed even when that tribunal does not issue official neutral citations.

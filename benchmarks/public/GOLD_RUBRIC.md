# Citation Gold Annotation Rubric (`DocGold`)

Canonical schema and annotation rules for the public legal citation benchmark, built and scored directly via `gold-packets` (`crates/legal-citations-cli/src/bin/gold_packets/`).

---

## 1. Constrained JSON Extraction Schema

`gold-packets annotate` feeds 1-based non-empty numbered lines (`N | ...`, automatically virtually wrapped around ~500 chars for flattened single-line files while keeping original document offsets) to either `claude` (`--output-format json --json-schema`) or `codex` (`exec --output-schema`). Constrained decoding enforces:

```json
{
  "mentions": [
    {
      "line": 42,
      "role": "src",
      "auth": 1,
      "type": "case",
      "name": "R v Jordan",
      "cite": "2016 SCC 27",
      "pin": "at para 46",
      "short": "[Jordan]",
      "hist": [],
      "quoted": false
    }
  ]
}
```

- **`line`**: starting 1-based display line number.
- **`role`**:
  - `"src"`: full or parallel citation to any cited source.
  - `"ref"`: cross-reference (`Id.`, `Ibid.`, `supra`, short reporter cite, bare case/statute name reference, or dangling pinpoint).
  - `"toa"`: entry inside a Table or List of Authorities (graded for detection/parsing, never used as a body resolution anchor).
- **`auth`**: integer ID shared by every mention of the same source across `src`, `ref`, and `toa`. Give every identifiable source an integer ID even if cited once; use `null` only when a reference cannot be tied to any source. Separate decisions in a procedural-history chain get distinct integer IDs.
- **`type`**: `"case"`, `"leg"`, `"sec"`, `"rec"` on the first `src` row of each `auth`, otherwise `null`.
- **`name`**: exact style of cause or source title as written (`R v Jordan`, `Criminal Code`, `Canadian Charter of Rights and Freedoms`, `Jordan`, `Affidavit of Jane Doe`), or `null`.
- **`cite`**: exact citation body **including court/date parentheticals** (`2016 SCC 27`, `[2016] 1 SCR 631`, `2004 CanLII 12345 (ON CA)`, `410 U.S. 113, 153 (1973)`, `RSC 1985, c C-46`, `Id.`, `supra note 4`), or `null` (leave `null` for statutes, treaties, or record documents cited by title alone without a reporter/volume code). Exclude leading signals (`See`, `Cf.`) and prose explanatory parentheticals (`(holding that ...)`).
- **`pin`**: exact pinpoint phrase as written (`at para 46`, `153`, `s 718`, `section 7`, `ss 7, 11(b)`, `§ 546(e)`), or `null`. Keep contiguous pinpoint lists in one `pin`; when a pinpoint appears before a court/date parenthetical (`410 U.S. 113, 153 (1973)`), keep the full citation in `cite` and repeat the pinpoint (`153`) in `pin`.
- **`short`**: exact explicit short-form definition attached to the citation (`"[Jordan]"`, `"(\"the Code\")"`), or `null`.
- **`hist`**: array of `{ "of": <principal_auth | null>, "cue": "<exact cue>" }` (multiple entries allowed when a citation has multiple history tails).
- **`quoted`**: `true` only when the citation sits inside text quoted from another source.

---

## 2. Scope Rules

- **Mark EVERY cited source**: reported cases, neutral/database citations, unreported/docket proceedings, statutes, regulations, rules of court, treaties, bills, practice directions, administrative/tribunal rulings, books/articles/reports/URLs, affidavits, exhibits, transcripts, pleadings, orders, contracts, deeds, letters, and expert reports.
- **Mark EVERY cross-reference & dangling pinpoint** tied to a cited source (`Id.`, `Ibid.`, `supra`, bare `Jordan`, `the Act` / `the Agreement` when citing provisions, `§ 546(e)`, `s 12`). Do not mark party/person/event defined terms that are not cited sources.
- **Exclude document metadata & self-references**: do not mark the document's own neutral citation, court header, caption, docket number, running page title, or internal cross-references to the current document itself (`see Part II above`, `at para 12 above`).
- **Split parallel, compound, and procedural-history citations** onto separate mention objects.

---

## 3. Grounding, Repair & Stored `DocGold`

`place_mentions` grounds each span onto unmodified document character offsets using 3 tiers (exact -> whitespace/quote normalized -> LangExtract-style word/bigram fuzzy alignment across `line-2..=line+3`), snapping `[...]`/`(...)` around short forms and keeping all valid mentions if any single row needs surgical repair (`REPAIR_TEMPLATE`).

Subcommands:
- `gold-packets annotate --runner claude|codex --manifest ... --out ...`
- `gold-packets place --manifest ... --doc ... [--input ...] [--cue-check]`
- `gold-packets score --gold ... --manifest ...`
- `gold-packets status --manifest-dir ... --gold-dir ... --target 256`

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
      "quoted": false,
      "internal": false
    }
  ]
}
```

- **`line`**: starting 1-based display line number.
- **`role`**:
  - `"src"`: full or parallel citation to any cited source.
  - `"ref"`: cross-reference (`Id.`, `Ibid.`, `supra`, short reporter cite, bare case/statute name reference, or dangling pinpoint).
  - `"toa"`: entry inside a Table or List of Authorities.
- **`auth`**: integer ID shared by every mention of the same source across `src`, `ref`, and `toa`. Give every identifiable source an integer ID even if cited once; use `null` only when a reference cannot be tied to any source. Separate decisions in a procedural-history chain get distinct integer IDs.
- **`type`**: `"case"`, `"leg"`, `"sec"`, `"rec"` on the first `src` row of each `auth`, otherwise `null`.
- **`name`**: exact style of cause or source title as written (`R v Jordan`, `Criminal Code`, `Canadian Charter of Rights and Freedoms`, `Jordan`, `Affidavit of Jane Doe`), or `null`.
- **`cite`**: exact citation body **including court/date parentheticals** (`2016 SCC 27`, `[2016] 1 SCR 631`, `2004 CanLII 12345 (ON CA)`, `410 U.S. 113, 153 (1973)`, `RSC 1985, c C-46`, `Id.`, `supra note 4`), or `null` (leave `null` for statutes, treaties, or record documents cited by title alone without a reporter/volume code). Exclude judicial attribution from both the citation and the pinpoint. If it separates pinpoints, tag each separately. Exclude leading signals (`See`, `Cf.`) and prose explanatory parentheticals (`(holding that ...)`).
- **`pin`**: exact pinpoint phrase as written (`at para 46`, `153`, `s 718`, `section 7`, `ss 7, 11(b)`, `§ 546(e)`), or `null`. Keep contiguous pinpoint lists in one `pin`; when a pinpoint appears before a court/date parenthetical (`410 U.S. 113, 153 (1973)`), keep the full citation in `cite` and repeat the pinpoint (`153`) in `pin`.
- **`short`**: exact explicit short-form definition attached to the citation (`"[Jordan]"`, `"(\"the Code\")"`), or `null`.
- **`hist`**: array of `{ "of": <principal_auth | null>, "cue": "<exact cue>" }` (multiple entries allowed when a citation has multiple history tails).
- **`quoted`**: `true` only when the citation sits inside text quoted from another source.
- **`internal`** is required on every mention. See the grading rules below.

---

## 2. Scope Rules

- **Mark EVERY cited source**: reported cases, neutral/database citations, unreported/docket proceedings, statutes, regulations, rules of court, treaties, bills, practice directions, administrative/tribunal rulings, books/articles/reports/URLs, affidavits, exhibits, transcripts, pleadings, orders, contracts, deeds, letters, and expert reports.
- **Mark EVERY cross-reference & dangling pinpoint** tied to a cited source (`Id.`, `Ibid.`, `supra`, bare `Jordan`, `the Act` / `the Agreement` when citing provisions, `§ 546(e)`, `s 12`). Do not mark party/person/event defined terms that are not cited sources.
- **Exclude document metadata & self-references**: do not mark the document's own neutral citation, court header, caption, docket number, running page title, or internal cross-references to the current document itself (`see Part II above`, `at para 12 above`).
- **Split parallel, compound, and procedural-history citations** onto separate mention objects.

---

### Scope for grading

Use `internal: true` for the record of this dispute and informal references
to its procedural history, such as an affidavit, a contract in dispute or
"the decision under appeal". Keep these annotations for future training.

Use `internal: false` for formal citations, including docketed orders in
this litigation, and for external authorities even when abbreviated.
Exclude introductory articles from legislative names. Use `Act` in
"the Act", `Rule` in "the Rule" and `AD Act` in "the AD Act". Preserve
an article that forms part of an official long title such as "An Act to amend".
The same decision can have a formal citation and an informal internal
reference. Both retain the same authority ID.

When parentheses enclose the entire chapter citation, put only the contents in `cite`.
In `Companies Ordinance (Cap. 622)`, mark `Cap. 622`.
Keep any edition inside the parentheses.
Preserve parentheses embedded in a longer citation.

Only external mentions count toward detection and resolution. Gold determines
which passages are internal. A prediction cannot exempt itself by setting
`internal: true`. Unrelated predictions still count as false positives.

Mark `quoted` on the individual mention, including citations within a block
quotation. Quotation marks around a title or short-form definition alone do
not make the mention quoted. A source cited inside a quotation can be the
target of a reference outside it. The grader splits the results by the gold
flag after matching the whole document.

## 3. Grounding, Repair & Stored `DocGold`

Placement looks for the supplied text around the numbered line. It accepts layout
differences in spacing, quotes and dashes and retains the actual source characters.
A page repeated in the volume or reporter needs a separate, complete occurrence.
Tied page candidates of equal priority go to repair. Short forms include enclosing
brackets. A definition and its later use have different offsets. A shared
citation can point to several authorities, with one row per authority. A failed
row leaves the other placed rows intact.

Subcommands:
- `gold-packets annotate --runner claude|codex --manifest ... --out ...`
- `gold-packets place --manifest ... --doc ... [--input ...]`
- `gold-packets score --gold ... --manifest ...`
- `gold-packets status --manifest-dir ... --gold-dir ... --target 256`

Score each of `name`, `cite`, `pin` and `short` independently at its exact character
offsets in the SHA-256-verified document. A complete mention requires one
prediction with all and only the annotated fields correct. Each prediction
counts once. History cues are separate. Never join fields across intervening prose.

In `cite`, a single pair of wrapping parentheses around a chapter or
enactment number is optional. The complete contents must match at the same
source offsets, including the rule and edition. The same applies to a note
reference or a back-reference such as `(supra)`. A terminal period on `Ibid.`
does not change the match. Preserve subdivisions, court and date
parentheticals, and the delimiters of short-form definitions.

Compare the complete printed pinpoint phrase at its original offsets,
including labels such as the "s" in "s 682(1)(d)" and all members of a list.

Resolution is scored separately. For each identified reference with a source,
match the reference core to the annotated field sharing the most characters.
Compare the target's authority ID with the reference's ID. A table entry with
the same ID counts as correct. Ambiguous or unmapped targets are unverified.
Verified accuracy uses right and wrong links. Coverage uses all eligible
references, including missed and unanswered ones. Links without a matched
reference are reported separately.

With Eyecite installed and the debug build of `gold-packets` available, run
`python tools/eyecite-gold.py` to compare extraction on US gold. Native scoring
reads the parser response directly. The Eyecite adapter supplies character
ranges from its tokens and metadata to the same field matcher. Eyecite
does not supply the explicit short-form definition field in this comparison.

## 4. Comparing annotators

Run each annotator on the same document IDs with separate output files. Use
the same repair limit and recall audit setting. Each live run creates a private
directory under `benchmarks/local-data/gold-responses/` and prints its path.
It saves the run settings, source hashes, prompts and original responses for extraction,
repairs and audits, including provider output before parsing. Codex reports
token usage for each call. A document with unplaced mentions stays out of the
completion file. Its placed rows are saved as `<id>.partial.json` in the run directory.

`gold-packets compare reference.jsonl candidate.jsonl` requires the same documents
and source hashes. It compares every ordered mention, including exact spans,
roles, authority types, quotation flags, short forms and history links. It ignores
model tags and review labels and renumbers authority IDs by first appearance.
An adjacent pinpoint-only reference can be attached to the source instead
when both rows identify the same authority, all field offsets agree, and
quotation and history information is preserved. Each original row counts
once. This also applies when reviewing inline annotations. Any other discrepancy
fails the document and makes the command exit nonzero.

To measure the audit's contribution without another model call, use
`annotate --replay-dir <run-directory>` with the original manifest, document IDs
and repair limit. Omit `--audit-recall` and choose a fresh output file. The
annotator skips IDs already in the output. A missing response or a mismatch with a saved source hash fails the replay.

Agreement with another model measures reproducibility. Check disagreements against
the source, including whether both models missed a citation, before accepting gold.

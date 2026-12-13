# Local citation guides

Run from the common-law-cite checkout. The first command fetches missing files. The second checks the cache offline and rebuilds its index.

```sh
python benchmarks/guides/collect.py --download
python benchmarks/guides/collect.py
```

Open `benchmarks/local-data/citation-guides/INDEX.md`. To fetch or verify one entry, append its ID from [sources.tsv](sources.tsv), for example `nz-third`. A full run writes the index. Use Python 3.9+, Beautiful Soup 4, curl and the sibling legal-pdf-parser release binary or supply `--legalpdf PATH`.

The cache is private. Each original has a JSON receipt with its source URL, retrieval time, byte count and SHA-256. Existing originals are checked against their receipts before reuse. Give a new edition a new ID. The New Zealand third edition uses the publisher's contents page and local relative paths for the chapters, appendices and assets. Search the text copies with `rg -i -g '*.txt' 'statutory instruments' benchmarks/local-data/citation-guides`. Check the original for layout, punctuation and examples in tables.

## What the collection covers

The prefix of each ID is the benchmark group. Caribbean and international are regional groups. The issuer distinguishes courts from journals and other publishers. A court direction may govern submissions alone. A guide's examples show its conventions. Court usage must be checked in the judgments independently. An entry can be a chapter, a short practice direction or a manual.

- `text` has a searchable copy. Text extraction can lose or reorder material. The historical UN manual in particular has a noisy embedded text layer.
- `original` preserves the PDF alone. The UiTM faculty manual and South African Law Reform Commission guide yielded no useful text with legalpdf.
- `directory` links to further resources. This includes the McGill publisher page and the older New Zealand contents page. Neither counts as a manual.

## Gaps in the collection

The following sources could not be saved from their public endpoints. The local alternatives cover different ground.

| Missing source | Available locally |
|---|---|
| [Full Canadian COAL guide](https://www.canlii.org/w/canlii/2024CanLIIDocs830.pdf) | COAL Diamond Guide, Manitoba Bar presentation, court directions and OJEN guide |
| [Philippine Supreme Court Stylebook](https://elibrary.judiciary.gov.ph/assets/pdf/journals/Supreme_Court_Stylebook_1st_ed.pdf) and [Manual of Judicial Writing](https://elibrary.judiciary.gov.ph/thebookshelf/showdocs/13/63376) | Philippine Law Journal, UST Law Review and Office of the Ombudsman |
| [Australian High Court direction](https://www.hcourt.gov.au/sites/default/files/assets/registry/practice-directions/Practice_Direction_No_2_of_2024__Joint_Book_of_Authorities_20_December_2024.pdf) and [Federal Court practice note](https://www.fedcourt.gov.au/law-and-practice/practice-documents/practice-notes/gpn-auth) | AGLC4 |
| [New York Official Reports Style Manual](https://www.nycourts.gov/Reporter/files/2022-SM.pdf) and [Cornell Basic Legal Citation](https://www.law.cornell.edu/citation/basic_legal_citation.pdf) | The Indigo Book, Ohio Supreme Court Writing Manual and Federal Judicial Center manual |

The full commercial McGill Guide and Bluebook are outside this public collection.

## Checking observed usage

The local `EXAMPLES.md` records selected passages with source IDs and zero-based, half-open character ranges. These are exploratory examples. No score is calculated from them. To replicate an individual extraction, use the document's manifest jurisdiction, character offsets and the full text. For example, send this request through the CLI from PowerShell.

```powershell
.\target\debug\legal-citations.exe --% extract --request "{\"jurisdictionPriority\":[\"my\"],\"offsetUnit\":\"char\"}" benchmarks/public/text/my-hc-johor-2019-f1719815-2b4.txt
```

For each observed form, keep the document and exact passage available for inspection. A missing entry in a guide cannot make a judicial citation incorrect. Neither these guides nor their examples feed the gold grader.

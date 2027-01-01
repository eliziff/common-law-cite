# Changelog

All notable changes to the `legal-grammar`, `common-law-cite` and
`common-law-cite-cli` crates, the `common-law-cite` Python package and the
`common-law-cite` npm package, which are released together with one version.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and the project uses [Semantic Versioning](https://semver.org/). The JSON
citation schema (`schemaVersion`) and identity keys (`keyVersion`) are
versioned separately and noted here when they change.

## [Unreleased]

## [0.1.0] - 2026-12-30

- Initial release of `common-law-cite` (`common-law-cite`, `common-law-cite-citator`, `common-law-cite-model`,
  `common-law-cite-data`, `common-law-cite-cli`, `common-law-cite-py`, `common-law-cite-wasm`, `legal-grammar`, and
  `legal-text`) covering 23 common-law, mixed, and international jurisdictions with neutral default jurisdiction priority
  (`[]`).
- Added built-in citator, evidence-gated alias discovery, and work-extents harvesting (`common-law-cite-citator`,
  `common-law-cite citator build|noteup|metrics|parallels|cocited|top|stats|aliases|extents`, and Python
  `common_law_cite.Citator`, `discover_aliases`, and `harvest_extents`): streams folders, JSONL, or custom iterators
  into a compact `.cites` binary index, discovers parallel-citation aliases with hygiene, one-per-series slot,
  jurisdiction/province, Supreme Court, year-proximity, conflict, and kept-apart gates, and harvests `N`/`V`/`S`
  extents packs compatible with `register_extents`.
- Refreshed `registry/aliases.json` with the gated alias discoverer (`87,150` identities, `145,282` targets; zero
  `reporter:unknown:*` typos, zero cross-page same-series collisions, and zero SCC/provincial Quicklaw leaks).
- Added `Options::eyecite_compat` (`eyeciteCompat` in JSON) and the `common_law_cite.eyecite` Python compatibility
  module (`get_citations`, `resolve_citations`, `annotate_citations`, `clean_text`, `Resource`, `Metadata`, and
  eyecite citation classes).
- Added 653 language-neutral conformance cases (0 pending) verified identically across Rust, CLI, Python, and
  WebAssembly/JS, plus a 4,485-document public benchmark (`benchmarks/public/`, 2,005 annotated across 23 jurisdictions:
  83–88 per jurisdiction) with core-locator precision, citation-subtype recall, and `--dump-diagnostics` export in
  `gold-packets score`.
- Tightened citation formatting across all 6 existing guides (`mcgill`, `coal`, `oscola`, `aglc`, `nzlsg`, `bluebook`)
  and added 4 jurisdiction style guides (`sal` Singapore Academy of Law, `salj` South African Law Journal, `ili` Indian
  Law Institute, `pulp` Pretoria University Law Press), preserving court/date parentheticals in guide order, fixing
  COAL (`at p`/`at s`, party periods, `(Westlaw)`/`(Lexis)`, short-form replacement for `ibid`/`supra`), AGLC
  (`[No 2]`, comma before `[para]`, space after `(Vic)`), NZLSG (`, above n N,`, `At [N]`), OSCOLA/Bluebook
  separators and en-dash defaults, short-form formatting (`Form::Short` / `Form::Reference`), and multi-guide journal
  article formatting (`article_in` and JSON API `article` support).
- Replaced regex-heavy extraction and linking with a SIMD-accelerated (AVX2 / scalar) token-level parser,
  zero-allocation identity/clustering, and reusable `Scratch` buffers (`extract_into`), sustaining **21–25 MB/s**
  (`430–510 docs/s`) single-threaded and **94–167 MB/s** (`1,930–3,440 docs/s`, `0.58–1.04s` wall clock) across all
  cores on 2,005 documents (`97.7 MB`) across Intel laptop and AMD desktop Windows/Linux targets, with zero
  single-jurisdiction scoping overhead.
- Improved recall, precision, linking, and authority clustering across all 23 jurisdictions:
  - Secondary sources & books: extracted OSCOLA/AGLC imprints, edition-backed treatises, Bluebook/Commonwealth
    publisher-less books, APA/Harvard author-year books and chapters, institutional reports, academic theses/working
    papers, international treaty/body symbols, and bare trailing book page pinpoints in `Safe` tier (`94.1%` full
    journal recall, `77.7%` full book recall, `74.9%` cited secondary recall).
  - Primary cases, legislation & precision: added leading-year and `Constitution of <Country>` statutes, canonical
    multilateral treaties/charters, `Part XX.1`/`D3` and slash-list provision locators, expanded Commonwealth/ZA/PH/US/
    SCOTUS/ECtHR dockets, pre-1999 Australian Federal Court neutrals, unparenthesized `<Court>, <Date>` unreported cases,
    glued/hyphenated/Roman-volume/PLD/AIR/slash-page reporters, parallel ECLI separation, and single-blank-line PDF
    wraps (`96.2%` full case recall with all 23 jurisdictions ≥ `90.6%`, `96.5%` formal legislation, `82.1%` all
    legislation mentions, `94.5%` locatable-core usable precision / `99.0%` overlap; `97.7%` / `99.6%` on US docs).
  - Resolution & footnotes: stopped unresolved references, front-matter citation lists (`Cases Cited:`, `Catchwords:`),
    and container books from hijacking short-form links; added NFD diacritic folding, dotted court-tag matching,
    bare-provision root affinity with abbreviation-aware sentence splits, note-gap guards, `Ibid n. N` / `, note N` /
    `cited above` pointers, conjoined/same-sentence bare provisions, and Commonwealth year-volume short reporters
    (`50,796` right links vs `527` wrong at `99.0%` accuracy with every jurisdiction ≥ `98.2%`, `99.4%` on US docs, and
    `37.0%` unlinked overall / `23.7%` on US docs).
  - Authority clustering & parallel grouping: switched clustering and parallel grouping to `key::in_doubt`, added US
    CFR Part-level clustering, canonical US Federal Act ↔ `U.S.C.` bridges, canonical treaty UNTS/ILM clustering,
    regnal-year → calendar-year statute bridging, title-conflict guards on yearless `Cap.` statute merges, multi-order
    docket decision separation, and 20 additional Commonwealth reporters (`94.7%` clustering overall).
- Expanded Commonwealth, South Asian, UK/Northern Ireland, Scottish, New Zealand, Pacific, African, and public-source
  URL coverage (`legislation.govt.nz` Acts & secondary legislation, `govinfo.gov` Statutes at Large & Federal Register,
  EUR-Lex ELI prefixed/legacy EU directives & regulations, `legislation.gov.uk` dotted `S.I.`/`S.S.I.`, Northern Ireland
  Acts & bare UK `YYYY No N`, `bailii.org` zero-padded `UKAIT`/`ScotUT` & `ScotSAC`, `kenyalaw.org`, PeachJam hosts,
  and `commonlii.org` Jamaica).
- The engine is three crates where it was one: `common-law-cite-model` holds the citation types and the calls a crate
  reading citations makes (legal-structure compiles against it alone), `common-law-cite-data` the grammar and registry
  as compiled, linked only by programs and tests (`use common_law_cite_data as _;`), so a data edit recompiles no
  engine crate; `common-law-cite` defines the model's calls. Its output is unchanged.
- A journal citation may put a comma after its parenthesized year and a series ordinal after the journal's name
  (`(2036), 12 Alta L Rev (2d) 33`); an author list keeps the period of a closing "et al."; and a title's own question
  or exclamation mark before its publication ends no sentence, so its author and title stay with the imprint.
- After reading one decision the engine holds 100 MB where it held 123 MB (native, 64-bit), its citations and its speed
  unchanged (328 journal articles: the same citations, 10.5 s where it took 10.7 s). Four name styles
  (`style.case-single-party`, `style.statute-title`, `style.quoted-work`, `style.quoted-title`) are compiled as a
  `StartGrammar`, read on their forward automaton alone for where a match or a group of it starts: as a `Regex` each also
  carried a reverse automaton 2.5 times the forward one that was too large for the regex crate's lazy table and so
  never read (`legal-grammar` now names `regex-automata`, which `regex` is built on). The reporter-inventory patterns,
  asked only whether a line holds a match, are each a `MatchGrammar`, its forward automaton and that one's lazy table
  alone (9.3 MB to 4.0 MB for a decision's; 27,288 answers on 376,572 lines the same). A compiled table's words are read
  from their byte planes where they lie, not copied into words when a table is first used (6 MB). A linear entry's
  automata are built once, however many readers compile it (ten entries had two).
- A grammar reads the scripts legal text here is not written in (Armenian, Arabic to Cherokee, the Indic and South-East
  Asian scripts, Ethiopic, the historic and supplementary ones) a script at a time and not by their tables: each of
  their characters is a letter (`\p{L}`), of no other property and no word character (`grammar_word::OTHER_SCRIPTS`,
  `within_scripts`). Every use of a word class or a Unicode property compiled those tables again, and they were most of
  what the grammars took to build and to hold. A text with none of those characters reads exactly as it did; of 20,140
  journal articles 37 hold one, and their 8,932 citations are unchanged.
- The registry is the one place a court, reporter or law is named. The US extractors are built with eyecite's
  construction from the registry's pinned reporters-db tables when the crate builds, so a sync updates them with nothing
  else to regenerate; `legal-grammar` no longer carries a copy of them (`data/us-extractors.json`, 2.9 MB) or of
  reporters-db's names (its `us_*` defs and the entries only they fed), and loses its `us` feature. The bracketed and
  multi-word neutral courts and the treaty series are written into the grammar from registry rows (a court's
  `bracketed` and `multiword` names, a series' `treaty`, `treaty_year` and `treaty_number` forms). Reporters-db laws of
  every kind are series (dockets, filings and municipal registers were dropped before), and EWMC, UNTS, LNTS, CTS,
  UST, UKTS, ATS, TIAS, NZTS and ETS are registry rows. On 21,111 documents extraction is unchanged but for 14 treaty
  citations now read ("CTS 1942 No. 20", "E.T.S. No. 108", "U.K.T.S. 1910 No. 23").
- A first reading costs a fraction of what it did: the literals that screen each grammar entry, US extractor and named
  shape are worked out when the crate builds, not at every start. Native release: first `extract` 0.24–0.26 s where it
  took 1.6–4.2 s, `warm` about 1.0 s where it took 3.4–4.4 s. WebAssembly in Node: first `extract` 0.39–0.41 s where it
  took 0.53–0.54 s.
- The alias table binds 85,411 decisions' 143,445 citations (from 80,903 and 130,248). False aliases are cut by
  new gates and a review: an identity no longer holds a Supreme Court citation beside a province's Quicklaw number
  (the decision appealed from), nor neutral citations, CanLII identifiers and database numbers more than a year
  apart; keys misread from their citation (a database number equal to its year, a five-digit volume, a C.L.L.C.
  paragraph read as its series "210") bind nothing; `registry/alias-apart.tsv` keeps apart the pairs a review found
  are two decisions. Each key is shown by the form its sources write most. On A2AJ's held-out second citations it
  binds as before (99.94%).
- Identity keys are now **v4**. A report's page in Roman numerals (a volume's
  front matter, "[1987] 1 S.C.R. ix") gives no key, and the Victorian Reports
  from 2000 and the Exchequer Court Reports to 1922 are keyed by volume
  without their year, as they are numbered.
- One scan (`named`) reads every report and journal citation by a name the
  registry knows, its rows written in reporters-db's format (shapes in its
  template language, `registry/regexes.json` for the variables Commonwealth
  forms add), reporters-db's own rows among them. An upstream data update
  arrives as rows; the US extractors no longer search for reports, and only add
  their editions to the reports whose spelling they know. The in-text grammar
  still reads a citation by a name no row knows. `jurisdictions` now limits the
  scan to the listed jurisdictions' rows, and a jurisdiction left out is no
  longer preferred. `reporterNames` switches the registry's own rows; off, the
  scan reads only reporters-db's. New options `authorities` and `forms` return
  only the listed kinds and forms of citation.
- New option `aliasKeys` (on by default): off, each citation is keyed as written, by its own reporter, volume and
  page, not by its decision's identity. A pinpoint's page is checked against the extent of the report it is written
  in ("69 C.R. (3d) 97 at 105" against the C.R. report, not "[1989] 1 SCR 1296"), its paragraph against the decision.
- More reports get an identity:
  - A court the parenthetical names in doubt ("477 P. 2d 62 (Okl.)") leaves a
    report's or a law's key alone; the court is part of the identity only of a
    neutral citation or a docket.
  - A written court that none of the reporter's candidates could report ("(C.A.)",
    read only as US courts, after "79 B.C.L.R. (2d) 360") no longer rules the
    reporter out.
- The registry reads more Commonwealth forms:
  - the Law Reports' series cited after "L.R." ("L.R. 1 Ex. 265");
  - the Appeal Cases written "A.C." ("(1877-78) 3 A.C. 193");
  - "Can. S.C.R." for the Supreme Court Reports;
  - a name closed by its period that runs into its page ("[1974] 1 W.W.R.481");
  - a year followed by a period for its comma ("(1957). 21 W.W.R. 134").
- New split tier `safest`, the tier that links the fewest references wrongly (the safe tier, and a supra whose name
  is found past the note it writes linked only where the document's supras drift by that distance); `Linking::safer`
  is gone. Each tier's mechanisms are now set by what it promises, measured on the reference gold with each
  document's body text: a mechanism joins a tier when it buys enough right links per wrong one (safest 20, safe 10,
  moderate 3, aggressive 1.5) and costs nothing on the held-out documents. `safe` no longer reads a name from the
  text before a note's marker (`bodyNames`); `moderate` and `aggressive` link a work's short form written alone
  (`bareMentions`).
- An ibid written with a name of its own is the work that name names, not the citation before it ("Delgamuukw, ibid
  at para 165, Tsilhqot’in, ibid at paras 83–84"; "…; Tham, “Anti-Assignment Clauses”, ibid at 290"; "See also
  Ktunaxa ibid"), and links nothing where no work bears it.
- References follow a decision through its subsequent history:
  - a short form bracketed after the history names the decision ("2023 SCC 14, rev'g 2021 BCCA 222 [Hansman]" is
    the Supreme Court's), unless it names the history's court ("[Hak QCCA]");
  - a reference naming a court of that chain in parentheses is that court's decision ("Hansman at para 13 (BCCA)",
    then "Ibid at para 3 (SCC)").
- New linking mechanism `bareLocators` (every tier): a locator a note writes outside every citation ("s. 503",
  "ss 31, 31.1 and 213", "(see s 33(5))", "section 12 of the Charter") is a reference, to the work it names, else to
  the work an implied ibid or the text before the note's marker finds, among the works its locator fits. New grammar
  entry `ref.provision.bare`.
- New linking mechanism `impliedIbid` (`moderate`, `aggressive`): a reference naming no work continues the work its
  note cites just before it, or, opening its note, the work the note before ends on.
- A note part opening with a Bluebook "Id." ("Id. at 9", "See id.") is an ibid part: it continues the note before,
  not the last citation the finder read ("Id." after a note whose source the finder does not read as a citation).
- New linking mechanism `webAddresses` (every tier): a web address a note part cites beside another of its citations
  is where that work is read, not a second work, so an ibid after the note continues the work.
- New linking mechanism `noteBestFit` (`moderate`, `aggressive`): a numbered supra whose name no work of its note
  bears whole ("Lekcey & Mendelsohn, supra note 3", "Hyrniak, supra note 7") names the work of that note holding the
  most of its words, a word one slip off counting, where no work elsewhere holds them all.
- New linking mechanism `principalStatute` (`moderate`, `aggressive`): a bare locator standing alone in its clause
  that no other mechanism links ("s. 503") is the statute's the document cites at least three times and twice as
  often as any other before it, where the locator fits it.
- `Extent` gains `sections`, a statute's first and last numbered sections; a section pinpoint outside them does not
  fit (annual statute series excepted, whose chapters a key does not tell apart).
- A pinpoint refuses a numbered supra only when the reference's name is a work of that note: "Johnson, supra note 243"
  written for note 242 is still read by its name.
- Three duplicate entries from McGill's abbreviation list (ILR, LR Eq, LR Ex) are
  removed; the registry's own entries for them stand.
- The alias evidence and the pinned US reporter extractors compile at build time
  into compact tables read in place from the binary (`legal_grammar::table`,
  `legal_grammar::us_extractors`), and a registered works pack is kept as one
  row of numbers per extent: none is parsed into heap copies at run time.
  `aliases::resolve` returns an owned target; `US_EXTRACTORS_JSON`,
  `us_extractors_json`, `register_extents` and `extents_from_pack` are gone
  (the `registerExtents` API method is unchanged). Output is unchanged.
- Supra registry matching returns opaque source identifiers (`target`) rather
  than requiring a `link`; optional URLs enrich an association afterward.
  Registry records also retain inherited source names. JSON schema version 3
  marks this registry contract change; existing identity-key algorithms remain
  version 3. JSON schema version is now 5 (see `common_law_cite::api::SCHEMA_VERSION`).
- URL-free authorities resolve through numbered notes, safe unique sources and
  supra/ibid chains. Source ambiguity and conflicting note numbers abstain.
- McGill convention metadata labels Canadian publication, legislation and
  unreported-decision grammar without adding style modes. Recognition adds
  publisher/year book frames, chapter pages, complete Alberta regulation
  prefixes, French and revised Ontario legislation, and date/file/court case
  forms. New Series reporters, complete legislative body names and French
  Renvoi headings retain their source text. Mixed U.S./Canadian cases guard
  against family collisions.
- Reference-only occurrences now use the shared discovery path, retaining the
  written short name while exposing the marker and pinpoint separately. The
  CLI conformance runner explicitly exchanges UTF-8 on every platform, and the
  npm runner loads absolute package paths on Windows.

- Extraction now returns split footnote source parts alongside citation spans;
  separate resolution reuses those parts and offers safe or aggressive supra
  linking. Supplied source parts without citation keys keep document-local
  identities rather than acquiring bibliographic keys.
- The ALR source splitter and short-form registry now share one Rust resolution
  pass, including explicit names, inferred forms, numbered notes and ibid.
- Pinned U.S. extractor captures and edition candidates now travel through the
  shared pipeline, including source post-citation metadata and markup references.
  Code identities retain the source's additional hierarchy fields.
- The Canadian legislation-index spelling rules are shared through
  `legislationLookup`; external TSV retrieval remains in the application.
- All 26,546 direct ALR/A2AJ reporter-alias records are preserved with their
  evidence. Reviewed parallels supply a canonical authority key and URL;
  disputed, incomplete and invalid records cannot supply a guessed identity.
- Reporter-series grammar accepts French ordinals and New Series spellings.
- Identity keys are now **v3**. Reporter keys include the registry reporter id
  and edition, preventing collisions between jurisdictions. Historical DLR,
  CCC and WWR numbering regimes preserve essential years; CTC and CNLR require
  their report year. Ambiguous numbering produces no identity.
- `jurisdictionPriority` ranks ambiguous court and reporter abbreviations.
  Written court evidence takes precedence, alternatives remain in
  `interpretations`, and unresolved ties produce no identity. Keys, reporter
  ranking and URLs use the same selected reporter.

- Core engine and bindings: citation finding, classification, metadata (pinpoints,
  parentheticals, history, parties, courts), parallel groups, resolution of
  short forms, `supra`/`above n`/`(n N)`, `ibid`/`Id.` and references, identity
  keys, citation formatting, public-source URLs, annotation, cleaning, JSON API,
  CLI (`batch` and single-call), Python (`abi3`) package, and WebAssembly/npm package.

[Unreleased]: https://github.com/eliziff/common-law-cite/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/eliziff/common-law-cite/releases/tag/v0.1.0

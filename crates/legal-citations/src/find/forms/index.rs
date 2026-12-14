//! Index the literals required by each grammar alternative and the positions
//! used by windowed readers. An alternative survives if every group has a hit.
use super::{CitationForm, FORMS};
use std::sync::LazyLock;

/// A literal can open multiple grammars and supply positions to several window scanners.
#[derive(Default)]
struct Owners {
    mask: u32,
    requirements: Vec<(usize, u8)>,
}

struct TriggerDfa {
    ac: aho_corasick::AhoCorasick,
    owners: Vec<Owners>,
    /// Group bits still required per branch before scanning, and each form's branches.
    missing: Vec<u8>,
    branches: Vec<std::ops::Range<usize>>,
}

impl TriggerDfa {
    fn new(specs: &[(usize, &[&'static str])], forms: &[CitationForm]) -> Self {
        let mut patterns = std::collections::BTreeMap::<&'static str, Owners>::new();
        for &(bucket, words) in specs {
            for &word in words {
                patterns.entry(word).or_default().mask |= 1u32 << bucket;
            }
        }
        let mut missing = Vec::new();
        let mut branches = Vec::with_capacity(forms.len());
        for form in forms {
            let first = missing.len();
            for (branch, group, word) in crate::grammar_literals::entry(form.id).requirements() {
                let at = first + branch;
                if at == missing.len() { missing.push(0); }
                let bit = 1 << group;
                missing[at] |= bit;
                patterns.entry(word).or_default().requirements.push((at, bit));
            }
            branches.push(first..missing.len());
        }
        let ac = aho_corasick::AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build(patterns.keys().copied())
            .expect("form triggers");
        Self { ac, owners: patterns.into_values().collect(), missing, branches }
    }
}

pub(super) const TRIG_US_RULE: usize = 0;
pub(super) const TRIG_DATABASE: usize = 1;
pub(super) const TRIG_INTL: usize = 2;
pub(super) const TRIG_SUBSIDIARY: usize = 3;
pub(super) const TRIG_US_CODE: usize = 4;
pub(super) const TRIG_UNREP_WORD: usize = 5;
pub(super) const TRIG_CHICAGO_NO: usize = 6;
pub(super) const TRIG_BB_JOUR: usize = 7;
pub(super) const TRIG_RSC_YEARLESS: usize = 8;
pub(super) const TRIG_PUB: usize = 9;
pub(super) const TRIG_ACT_NO: usize = 10;
pub(super) const TRIG_ED_YR: usize = 11;
pub(super) const TRIG_BOOK: usize = 12;
pub(super) const TRIG_JOURNAL: usize = 13;
pub(super) const TRIG_QUOTE: usize = 14;
pub(super) const TRIG_US_LEGISLATIVE: usize = 15;
pub(super) const TRIG_TREATY: usize = 16;
pub(super) const TRIG_INSTRUMENT: usize = 17;
pub(super) const TRIG_DOCKET: usize = 18;
pub(super) const TRIG_COMMONWEALTH_DOCKET: usize = 19;
pub(super) const TRIG_AUTHOR_YEAR: usize = 20;
pub(super) const TRIG_LAW_REFORM: usize = 21;
pub(super) const TRIG_PARL_PAPER: usize = 22;
pub(super) const TRIG_ENCYCLOPEDIA: usize = 23;
pub(super) const TRIG_DICTIONARY: usize = 24;
pub(super) const TRIG_MY_STATUTE: usize = 25;
pub(super) const TRIG_CIVIL_COURT: usize = 26;
pub(super) const TRIG_CA_SEC: usize = 27;
pub(super) const TRIG_CA_RULES: usize = 28;
const WINDOW_COUNT: usize = 29;

pub(super) static TREATY_LITERALS: LazyLock<Option<Vec<&'static str>>> =
    LazyLock::new(|| crate::grammar_literals::entry("cite.treaty").linear());

static FORM_TRIGGERS: LazyLock<TriggerDfa> = LazyLock::new(|| {
    let mut specs: Vec<(usize, &[&str])> = vec![
        (TRIG_US_RULE, &["R.", "Rule", "MCR", "SDCL", "HRCP", "M.R.C.P.", "N.D.R.Civ.P.", "Pa.R.C.P."]),
        (TRIG_DATABASE, &[
            "Carswell", "WLNR", "WL ", "WL\t", "LEXIS", "SCC", "JE ", "EYB",
            "REJB", "AZ-", "MANU/", "ECLI:", "eKLR", "G.R.",
        ]),
        (TRIG_INTL, &[
            "PCIJ", "ICJ", "Inter-Am", "ECHR", "EHRR", "Eur", "IT-", "ICTR-",
            "ICC-", "SCSL-", "STL-", "ICSID", "GATT", "WTO", "OEA/Ser", "USA-",
            "CDA-", "MEX-", "ECC-", "BISD", "PCA", "IMT",
        ]),
        (TRIG_SUBSIDIARY, &[
            "P.U.(", "PU(", "P.U(", "PU.(", "G.N.", "GN ", "G.N ", "S.R.O.",
            "SRO", "L.N.", "LN ", "LFN", "UNGA", "G.A.", "GA ", "C.F.R.", "CFR",
        ]),
        (TRIG_US_CODE, &["§", " r.", "\tr.", "Code", "Statutes", "Laws"]),
        (TRIG_UNREP_WORD, &["unreported", "Unreported", "UNREPORTED"]),
        (TRIG_CHICAGO_NO, &[", no ", ", no. ", ", No ", ", No. "]),
        (TRIG_BB_JOUR, &[
            "LAW REVIEW", "LAW JOURNAL", "YEARBOOK OF", "HUM. RTS.",
            "L. REV.", "LAW REV.", "LEGAL STUDIES",
        ]),
        (TRIG_RSC_YEARLESS, &["R.S.C.", "RSC", "R.S.O.", "R.S.B.C.", "R.S.A.", "R.S.Q."]),
        (TRIG_PUB, &[
            "University Press", "Clarendon Press", "LexisNexis", "Butterworths",
            "Sweet & Maxwell", "Hart Publishing", "Carswell", "Routledge",
        ]),
        (TRIG_ACT_NO, &["Act", "Law", "Bill", "Decree", "Ordinance", "Proclamation"]),
        (TRIG_INSTRUMENT, &[
            "Acts", "Act", "Codes", "Code", "Regulations", "Regulation", "Rules",
            "Bill", "Ordinance", "Measure", "Order", "Convention", "Treaty", "Law",
            "Charter", "Covenant", "Protocol", "Sanhita", "Adhiniyam",
        ]),
        (TRIG_ED_YR, &[
            " ed, ", " ed., ", " ed. ", " ed (", " ed)", " ed.)",
            "Press ", "Publishing ", "Publishers ", "Maxwell ", "Butterworths ", "LexisNexis",
        ]),
        (TRIG_BOOK, &[
            "(", " ed.", " ed,", " ed ", " Ed.", " Ed,", " Ed ",
            "\ted.", "\ted,", "\ted ", "\tEd.", "\tEd,", "\tEd ",
        ]),
        (TRIG_JOURNAL, &["(", "\"", "\u{201d}", "\u{00bb}", ". 19", ". 20"]),
        (TRIG_QUOTE, &["\"", "\u{201d}", "'", "\u{2019}"]),
        (TRIG_US_LEGISLATIVE, &["Cong", "Gen Assem", "Leg", "Committee Print"]),
        (TRIG_DOCKET, &[
            "-cv-", "-cr-", "-mc-", "-bk-", "-mj-",
            "VID ", "NSD ", "QUD ", "WAD ", "SAD ", "ACD ", "TAD ", "NTD ",
            "C-", "c-",
        ]),
        (TRIG_COMMONWEALTH_DOCKET, &[
            "Suit No", "suit No", "Case No", "case No", "Appeal No", "Petition No",
            "Application No", "LPELR", "NWLR", "CA/", "SC/", "CARILAW", "JustisOne",
        ]),
        (TRIG_AUTHOR_YEAR, &["(19", "(20", ", 19", ", 20"]),
        (TRIG_LAW_REFORM, &[
            "Report", "Paper", "Bulletin", "Procedures", "Agreement", "Strategy", "Assessment",
            "Directive", "AUC", "AER", "SOC", "RRA", "Request for Regulatory Appeal", "Budget",
        ]),
        (TRIG_PARL_PAPER, &[
            "Hansard", "Debates", "Evidence", "Minutes of Proceedings",
            "Votes and Proceedings", "Journals", "Bill ", "BILL ",
        ]),
        (TRIG_ENCYCLOPEDIA, &["Canadian Encyclopedic Digest", "CED", "Halsbury"]),
        (TRIG_DICTIONARY, &["Dictionary", "Dictionnaire", "Lexicon"]),
        (TRIG_MY_STATUTE, &["Enactment", "Rules of Court", "Akta"]),
        (TRIG_CIVIL_COURT, &[
            "Cass ", "Ass pl", "Ch mixte", "Cons const", "CE,", "CE ", "CA ",
            "Trib ", "T confl", "Tconfl", "Court,", "BGH", "BVerfG", "],",
        ]),
        (TRIG_CA_SEC, &["Notice ", "Instrument ", "Policy ", "NI ", "NP ", "MI ", "CP "]),
        (TRIG_CA_RULES, &["Rules", "Règles", "Regles", "CPR "]),
    ];
    if let Some(words) = TREATY_LITERALS.as_deref() {
        specs.push((TRIG_TREATY, words));
    }
    TriggerDfa::new(&specs, &FORMS)
});

type TriggerHits = [Vec<(usize, usize)>; WINDOW_COUNT];

pub(super) fn scan(value: &str, moderate: bool) -> (TriggerHits, impl Iterator<Item = &'static CitationForm>) {
    let mut buckets = TriggerHits::default();
    const MODERATE_ONLY_MASK: u32 =
        (1 << TRIG_DOCKET) | (1 << TRIG_COMMONWEALTH_DOCKET) | (1 << TRIG_AUTHOR_YEAR);
    let enabled = if moderate { u32::MAX } else { !MODERATE_ONLY_MASK };
    let bytes = value.as_bytes();
    let st = &*FORM_TRIGGERS;
    let mut missing = st.missing.clone();
    // A repeated literal can add window positions, but satisfies its groups only once.
    let mut seen = vec![false; st.owners.len()];
    for m in st.ac.find_overlapping_iter(value) {
        let pattern = m.pattern().as_usize();
        let owners = &st.owners[pattern];
        if !seen[pattern] {
            for &(branch, bit) in &owners.requirements { missing[branch] &= !bit; }
            seen[pattern] = true;
        }
        let mut mask = owners.mask & enabled;
        let (s, e) = (m.start(), m.end());
        if (mask & (1 << TRIG_US_CODE)) != 0 {
            let matched = &bytes[s..e];
            if matches!(matched, b"Code" | b"Statutes" | b"Laws") {
                let look = &bytes[e..(e + 24).min(bytes.len())];
                if !look.windows(3).any(|w| matches!(w, b"sec" | b"Sec" | b"Ann")) {
                    mask &= !(1 << TRIG_US_CODE);
                }
            }
        }
        while mask != 0 {
            let b = mask.trailing_zeros() as usize;
            buckets[b].push((s, e));
            mask &= mask - 1;
        }
    }
    let candidates = FORMS.iter().zip(&st.branches).filter_map(move |(form, branches)| {
        (branches.is_empty() || missing[branches.clone()].contains(&0)).then_some(form)
    });
    (buckets, candidates)
}

pub(super) fn warm() {
    LazyLock::force(&FORM_TRIGGERS);
}

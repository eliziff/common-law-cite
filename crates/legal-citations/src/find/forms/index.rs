//! Index the literals required by each grammar alternative and the positions
//! used by windowed readers. An alternative survives if every group has a hit.
use super::{CitationForm, FORMS};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

/// A literal can open multiple grammars and supply positions to several window scanners.
#[derive(Default)]
struct Owners {
    mask: u64,
    requirements: Vec<(usize, u8)>,
}

struct TriggerDfa {
    ac: aho_corasick::AhoCorasick,
    owners: Vec<Owners>,
    /// Single-byte requirement literals checked via SIMD `memchr` instead of
    /// firing match callbacks on every punctuation byte in the document.
    short_reqs: Vec<(u8, Vec<(usize, u8)>)>,
    /// Group bits still required per branch before scanning, and each active form's branches.
    missing: Vec<u8>,
    active_forms: Vec<&'static CitationForm>,
    branches: Vec<std::ops::Range<usize>>,
}

/// Direct-handled forms already gated by a shared `specs` window bucket or fast `memchr` scan
/// that do not need their grammar `requirements()` mixed into `FORM_TRIGGERS`.
fn gated_by_window_bucket(id: &str) -> bool {
    matches!(
        id,
        "cite.us.code-section"
            | "cite.foreign.us-legislative"
            | "cite.us.court-rule"
            | "cite.us.named-court-rule"
            | "cite.subsidiary.commonwealth"
            | "cite.parliamentary.paper"
            | "cite.secondary.encyclopedia"
            | "cite.secondary.dictionary"
            | "cite.my.statute"
            | "cite.foreign.civil-court"
            | "cite.ca.securities"
            | "cite.ca.court-rules"
            | "cite.secondary.law-reform"
            | "cite.statute.numbered"
            | "cite.foreign.titled-statute"
            | "cite.statute.titled"
            | "cite.statute.title-year"
            | "cite.treaty.titled"
            | "cite.treaty"
            | "cite.book.imprint"
            | "cite.journal.article"
            | "cite.case.unreported"
            | "cite.url"
            | "cite.secondary.periodical"
            | "cite.secondary.dated"
            | "cite.secondary.news"
            | "cite.uk.employment-tribunal"
            | "cite.uk.regnal-statute"
            | "cite.foreign.uk-instrument"
            | "cite.neutral.colon"
            | "cite.secondary.manuscript"
            | "cite.foreign.us-code"
            | "cite.ca.court-file"
            | "cite.foreign.us-constitution"
            | "cite.us.state-codes"
            | "cite.parliamentary.commonwealth"
            | "cite.secondary.paper"
            | "cite.foreign.eu"
            | "cite.in.numbered-proceeding"
            | "cite.secondary.correspondence"
            | "cite.int.echr-app"
            | "cite.uk.nominate"
            | "cite.intl.resolution"
            | "cite.commonwealth.subseries"
            | "cite.foreign.eu-case-extra"
            | "cite.statute.cap"
            | "cite.int.echr"
            | "cite.treaty.spelled"
            | "cite.international.communication"
            | "cite.za.reports-compact"
    )
}

impl TriggerDfa {
    fn new(specs: &[(usize, &[&'static str])], forms: Vec<&'static CitationForm>) -> Self {
        let mut patterns = std::collections::BTreeMap::<&'static str, Owners>::new();
        for &(bucket, words) in specs {
            for &word in words {
                patterns.entry(word).or_default().mask |= 1u64 << bucket;
            }
        }
        let mut short_map = std::collections::BTreeMap::<&'static str, Vec<(usize, u8)>>::new();
        let mut missing = Vec::new();
        let mut branches = Vec::with_capacity(forms.len());
        for &form in &forms {
            let first = missing.len();
            if !gated_by_window_bucket(form.id) {
                for (branch, group, word) in crate::grammar_literals::entry(form.id).requirements() {
                    let at = first + branch;
                    if at == missing.len() { missing.push(0); }
                    let bit = 1 << group;
                    missing[at] |= bit;
                    if word.len() == 1 && !patterns.contains_key(word) {
                        short_map.entry(word).or_default().push((at, bit));
                    } else {
                        patterns.entry(word).or_default().requirements.push((at, bit));
                    }
                }
            }
            branches.push(first..missing.len());
        }
        let ac = aho_corasick::AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::DFA))
            .build(patterns.keys().copied())
            .expect("form triggers");
        Self {
            ac,
            owners: patterns.into_values().collect(),
            short_reqs: short_map
                .into_iter()
                .map(|(word, reqs)| (word.as_bytes()[0], reqs))
                .collect(),
            missing,
            active_forms: forms,
            branches,
        }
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
pub(super) const TRIG_US_LEGISLATIVE: usize = 14;
pub(super) const TRIG_TREATY: usize = 15;
pub(super) const TRIG_INSTRUMENT: usize = 16;
pub(super) const TRIG_DOCKET: usize = 17;
pub(super) const TRIG_COMMONWEALTH_DOCKET: usize = 18;
pub(super) const TRIG_AUTHOR_YEAR: usize = 19;
pub(super) const TRIG_LAW_REFORM: usize = 20;
pub(super) const TRIG_PARL_PAPER: usize = 21;
pub(super) const TRIG_ENCYCLOPEDIA: usize = 22;
pub(super) const TRIG_DICTIONARY: usize = 23;
pub(super) const TRIG_MY_STATUTE: usize = 24;
pub(super) const TRIG_CIVIL_COURT: usize = 25;
pub(super) const TRIG_CA_SEC: usize = 26;
pub(super) const TRIG_CA_RULES: usize = 27;
pub(super) const TRIG_EDITION: usize = 28;
pub(super) const TRIG_VOL: usize = 29;
pub(super) const TRIG_UKEAT: usize = 30;
pub(super) const TRIG_BPR: usize = 31;
pub(super) const TRIG_URL: usize = 32;
pub(super) const TRIG_FED_DOCKET: usize = 33;
pub(super) const TRIG_REGNAL: usize = 34;
pub(super) const TRIG_PAPER: usize = 35;
pub(super) const TRIG_EU: usize = 36;
pub(super) const TRIG_FOREIGN_US_CODE: usize = 37;
pub(super) const TRIG_IN_PROCEEDING: usize = 38;
pub(super) const TRIG_CORRESPONDENCE: usize = 39;
pub(super) const TRIG_MANUSCRIPT: usize = 40;
pub(super) const TRIG_PARL_CW: usize = 41;
pub(super) const TRIG_CA_COURT_FILE: usize = 42;
pub(super) const TRIG_US_STATE_CODES: usize = 43;
pub(super) const TRIG_US_CONST: usize = 44;
pub(super) const TRIG_UK_ET: usize = 45;
pub(super) const TRIG_UK_INSTR: usize = 46;
pub(super) const TRIG_ECHR: usize = 47;
pub(super) const TRIG_UK_NOMINATE: usize = 48;
pub(super) const TRIG_INTL_RES: usize = 49;
pub(super) const TRIG_CW_SUBSERIES: usize = 50;
pub(super) const TRIG_EU_CASE_EXTRA: usize = 51;
pub(super) const TRIG_STATUTE_CAP: usize = 52;
pub(super) const TRIG_TREATY_SPELLED: usize = 53;
pub(super) const TRIG_INTL_COMM: usize = 54;
pub(super) const TRIG_ZA_REPORTS: usize = 55;
const WINDOW_COUNT: usize = 56;

pub(super) static TREATY_LITERALS: LazyLock<Option<Vec<&'static str>>> =
    LazyLock::new(|| crate::grammar_literals::entry("cite.treaty").linear());

fn build_trigger_dfa(jurisdictions: Option<&[String]>) -> TriggerDfa {
    let active_forms: Vec<&'static CitationForm> = FORMS
        .iter()
        .filter(|form| {
            form.source.jurisdictions.is_empty()
                || form.source.jurisdictions.iter().any(|code| crate::listed(jurisdictions, Some(code)))
        })
        .collect();
    let has_form = |id: &str| active_forms.iter().any(|f| f.id == id);
    let mut specs: Vec<(usize, &[&str])> = Vec::with_capacity(WINDOW_COUNT);
    if has_form("cite.us.court-rule") || has_form("cite.us.named-court-rule") {
        specs.push((TRIG_US_RULE, &["R.", "Rule", "MCR", "SDCL", "HRCP", "M.R.C.P.", "N.D.R.Civ.P.", "Pa.R.C.P."]));
    }
    specs.push((TRIG_DATABASE, &[
        "Carswell", "WLNR", "WL ", "WL\t", "LEXIS", "SCC", "Indlaw", "JE ", "J.E.", "EYB",
        "REJB", "B.E.", "BE ", "AZ-", "EXP-", "MANU/", "LEX/", "ECLI:", "CE:ECHR", "eKLR",
        "G.R.", "GR ", "GR.", "CA-G.R.", "G . R.",
    ]));
    specs.push((TRIG_INTL, &[
        "PCIJ", "ICJ", "Inter-Am", "ECHR", "EHRR", "Eur", "IT-", "ICTR-",
        "ICC-", "SCSL-", "STL-", "ICSID", "GATT", "WTO", "OEA/Ser", "USA-",
        "CDA-", "MEX-", "ECC-", "BISD", "PCA", "IMT",
    ]));
    specs.push((TRIG_SUBSIDIARY, &[
        "P.U.(", "PU(", "P.U(", "PU.(", "G.N.", "G. N.", "GN ", "GN.", "G.N ", "GN", "GNR", "GG ",
        "S.R.O.", "S.R.O ", "SRO", "S.O.", "L.N.", "LN ", "C.F.R.", "CFR",
        "Legal Notice", "Statutory instrument", "Statutory Instrument",
        "ALBERTA REGULATION", "Appendix ",
    ]));
    if has_form("cite.us.code-section") {
        specs.push((TRIG_US_CODE, &["§", " r.", "\tr.", "Code", "Statutes", "Laws"]));
    }
    specs.push((TRIG_UNREP_WORD, &["unreported", "Unreported", "UNREPORTED"]));
    specs.push((TRIG_CHICAGO_NO, &[", no ", ", no. ", ", No ", ", No. "]));
    specs.push((TRIG_BB_JOUR, &[
        "LAW REVIEW", "LAW JOURNAL", "YEARBOOK OF", "HUM. RTS.",
        "L. REV.", "LAW REV.", "LEGAL STUDIES",
    ]));
    specs.push((TRIG_RSC_YEARLESS, &["R.S.C.", "RSC", "R.S.O.", "R.S.B.C.", "R.S.A.", "R.S.Q."]));
    specs.push((TRIG_PUB, &[
        "University Press", "Clarendon Press", "LexisNexis", "Butterworths",
        "Sweet & Maxwell", "Hart Publishing", "Carswell", "Routledge",
    ]));
    specs.push((TRIG_ACT_NO, &[
        "Act", "act", "ACT", "Law", "law", "LAW", "Laws", "Bill", "BILL", "Decree", "DECREE",
        "Ordinance", "ORDINANCE", "Proclamation", "Proclamation Notice",
        "Regulation", "Regulations", "Order", "order", "ORDER", "Rules", "RULES", "Resolution", "resolution",
        "Convention", "Enactment", "Protocol", "Recommendation", "Circular", "Policy", "Decision", "Practice Direction",
        "Code", "CODE", "Legal Notice", "legal Notice", "Public Notice", "Gazette Notice", "Notification",
        "Statutory Instrument", "Edict", "Notices", "Journal of Laws", "Ley ",
        " van 19", " van 20", "President", "P.O.", "P. O.", "Government Notice",
        "Notice", "Conventions", "projet de loi", "Loi ", "Amendment", "Amendments",
        "Noti\u{fb01}cation", "Legislative Decree", "Legge", "legge", "Revenue Ruling", "Rev. Rul.",
    ]));
    specs.push((TRIG_INSTRUMENT, &[
        "Acts", "Act", "Codes", "Code", "Regulations", "Regulation", "Rules",
        "Bill", "Ordinance", "Measure", "Order", "Convention", "Treaty", "Law",
        "Charter", "Covenant", "Protocol", "Statute", "Constitution", "Declaration", "Sanhita", "Adhiniyam",
    ]));
    specs.push((TRIG_ED_YR, &[
        " ed, ", " ed., ", " ed. ", " ed (", " ed)", " ed.)",
        "Press ", "Publishing ", "Publishers ", "Maxwell ", "Butterworths ", "LexisNexis",
    ]));
    specs.push((TRIG_BOOK, &[
        " ed.", " ed,", " ed ", " Ed.", " Ed,", " Ed ",
        "\ted.", "\ted,", "\ted ", "\tEd.", "\tEd,", "\tEd ",
    ]));
    specs.push((TRIG_JOURNAL, &[". 19", ". 20"]));
    specs.push((TRIG_US_LEGISLATIVE, &["Cong", "Gen Assem", "Leg", "Committee Print"]));
    specs.push((TRIG_LAW_REFORM, &[
        "Report", "Paper", "Bulletin", "Procedures", "Agreement", "Strategy", "Assessment",
        "Directive", "AUC", "AER", "SOC", "RRA", "Request for Regulatory Appeal", "Budget",
    ]));
    specs.push((TRIG_PARL_PAPER, &[
        "Hansard", "Debates", "Evidence", "Minutes of Proceedings",
        "Votes and Proceedings", "Journals", "Bill ", "BILL ",
    ]));
    specs.push((TRIG_ENCYCLOPEDIA, &["Canadian Encyclopedic Digest", "CED", "Halsbury"]));
    specs.push((TRIG_DICTIONARY, &["Dictionary", "Dictionnaire", "Lexicon"]));
    if has_form("cite.my.statute") {
        specs.push((TRIG_MY_STATUTE, &["Enactment", "Rules of Court", "Akta", "Bil.", "Bilangan", "MAS "]));
    }
    specs.push((TRIG_CIVIL_COURT, &[
        "Cass ", "Ass pl", "Ch mixte", "Cons const", "CE,", "CE ", "CA ",
        "Trib ", "T confl", "Tconfl", "Court,", "BGH", "BVerfG", "],",
    ]));
    if has_form("cite.ca.securities") {
        specs.push((TRIG_CA_SEC, &["Notice ", "Instrument ", "Policy ", "NI ", "NP ", "MI ", "CP "]));
    }
    if has_form("cite.ca.court-rules") {
        specs.push((TRIG_CA_RULES, &["Rules", "Règles", "Regles", "CPR "]));
    }
    specs.push((TRIG_EDITION, &["Edition", "edition", "Release "]));
    specs.push((TRIG_VOL, &["Vol.", "Vol "]));
    specs.push((TRIG_UKEAT, &["UKEAT/", "UKEATS/", "EAT/", "EAT ", "TC/", "SCCA "]));
    specs.push((TRIG_BPR, &[" BPR "]));
    specs.push((TRIG_URL, &[
        "http", "HTTP", "Http", "www.", "WWW.", "Www.",
        "perma.cc/", "PERMA.CC/", "doi:", "DOI:", "Doi:", "doi.org/", "DOI.ORG/",
    ]));
    specs.push((TRIG_FED_DOCKET, &[
        "-cv-", "-cr-", "-mc-", "-bk-", "-mj-", "-civ-",
        "-CV-", "-CR-", "-MC-", "-BK-", "-MJ-", "-CIV-",
        "- CV-", "- CR-", "- cv-", "- cr-",
    ]));
    specs.push((TRIG_REGNAL, &[
        "Hen", "Edw", "Rich", "Eliz", "Jac", "Car", "Chas", "Will", "Anne", "Geo", "Vict",
    ]));
    specs.push((TRIG_PAPER, &[
        "Working Paper", "Working paper", "Research Paper", "Research paper", "Discussion Paper", "Discussion paper",
        "Occasional Paper", "Occasional paper", "Issues Brief", "Issues brief", "Policy Brief", "Policy brief", "Staff Study",
        "delivered at", "delivered to", "delivered for", "delivered before", "presented at", "presented to", "presented for", "presented before",
        "given at", "given to", "given for", "given before", "prepared at", "prepared to", "prepared for", "prepared before",
    ]));
    specs.push((TRIG_EU, &["Regulation", "regulation", "Directive", "directive", "Decision", "Common Position", "OJ", " L", " C", "\u{00a0}L", "\u{00a0}C"]));
    if has_form("cite.foreign.us-code") {
        specs.push((TRIG_FOREIGN_US_CODE, &["§", "Stat", "Pub L", "PubL", "Fed Reg", "USC", "CFR", "Acts ", "Laws "]));
    }
    if has_form("cite.in.numbered-proceeding") {
        specs.push((TRIG_IN_PROCEEDING, &[
            "/19", "/20", "of 19", "of 20", "Of 19", "Of 20", "OF 19", "OF 20",
            "of  ", "Of  ", "OF  ", "of\t", "of\n", "of\r",
            "Suit No", "suit No", "Suit no", "Charge No", "Case No", "Case no", "case No",
            "Spl.", "of20", "No. 202",
        ]));
    }
    specs.push((TRIG_CORRESPONDENCE, &[
        "interview", "Interview", "letter", "Letter", "email", "Email", "e-mail", "E-mail",
        "memorandum", "Memorandum", "correspondence", "Correspondence",
        "personal communication", "Personal communication",
    ]));
    specs.push((TRIG_MANUSCRIPT, &["forthcoming", "Forthcoming", "unpublished", "Unpublished"]));
    specs.push((TRIG_PARL_CW, &["HC ", "HL ", "Parliamentary Debates", "NZPD", "(Cm ", "(Cmnd ", "(Cmd ", "(Cd "]));
    if has_form("cite.ca.court-file") {
        specs.push((TRIG_CA_COURT_FILE, &[
            "Court File", "Court file", "Action No", "Action Number", "Appeal No", "Appeal Number",
            "File No", "File Number", "file No", "Bankruptcy Estate", "AUC ", "AER ", "EUB ",
            "NEB ", "CER ", "OEB ", "BCUC ", "CRTC ", "SOQUIJ ", "CV-", "CT-", "T-", "A-",
            "IMM-", "Order F", "Order P", "Justice ", "Decision No",
        ]));
    }
    if has_form("cite.us.state-codes") {
        specs.push((TRIG_US_STATE_CODES, &[
            "ILCS", "NRS", "ORS", "RCW", "KRS", "MCL", "WAC", "OAR", "OAC", "CPLR",
            "K.S.A.", "N.J.S.A.", "N.J.A.C.", "T.C.A.", "G. L.", "G.L.", "M.G.L.", "LCivR",
            "AS ", "AS\t", "AS\n", "AAC", "VAC", "L.P.R.A.", "La.",
            "S.B.", "H.B.", "H.R.", "S. Res.", "SB ", "AB ", "Gen. Ord", "Standing Order", "Admin Ord", "Misc. Ord",
            "Title ", "Public Law", "Local Law", "Secretary", "A.R.S.", "U.S.C.", "of Title",
        ]));
    }
    if has_form("cite.foreign.us-constitution") {
        specs.push((TRIG_US_CONST, &["Const"]));
    }
    if has_form("cite.uk.employment-tribunal") {
        specs.push((TRIG_UK_ET, &["/19", "/20"]));
    }
    if has_form("cite.foreign.uk-instrument") {
        specs.push((TRIG_UK_INSTR, &["ASP ", "asp ", "NAWM ", "anaw ", "asc ", "nia ", " No"]));
    }
    specs.push((TRIG_ECHR, &["Series ", "ECHR ", "ECtHR", "I-ACtHR", "Application No", "Applications No", "Applications no", "Application no"]));
    if has_form("cite.uk.nominate") {
        specs.push((TRIG_UK_NOMINATE, &[
            "Sim", "Ad", "De G", "Mod", "Co.", "Co ", "L.T", "L. T", "LT", "L T", "Lib",
            "M.", "M&", "B.", "B&", "C.B", "C. B", "CB", "Ves", "Beav", "Bing", "Taunt",
            "Burr", "Cowp", "Doug", "Salk", "Ld", "How", "L.J", "L. J", "LJ", "Jur",
            "Cro", "L.R", "L. R", "LR",
        ]));
    }
    if has_form("cite.intl.resolution") {
        specs.push((TRIG_INTL_RES, &[
            "Res", "res", "RES", "ICC-ASP/", "FCCC/CP/",
            "A/P", "A/S", "A/D", "A/R", "C/P", "C/S", "C/D", "C/R",
            "WT/L/", "UNHCR/AI/", "BGBl", "GURI", "BOE",
            "Official Journal", "Extraordinary Gazette", "CAB/LEG/", "UN Doc", "CM/Inf",
            "(INL)", "UNTS", "ETS ", "I.L.M.", "OAU/LEG/",
        ]));
    }
    if has_form("cite.commonwealth.subseries") {
        specs.push((TRIG_CW_SUBSERIES, &[
            "MLJ", "LRC", "T.L.R", "TLR", "CLJ", "All ER", "Lloyd", "Tur", "P.I.Q.R", "PIQR",
            "Admin LR", "STC", "Crown Office", "EHRR", "A.C.", "Ch", "ch ", "QB", "KB", "AC",
            "MLR", "PIR", "WLR", "K.B.", "Q.B.", "KLR", "FCR", "ILR", "LNS", "IR", "ILRM",
            "AER", "NZLR", "SCR", "SC", "NZEnvC", "SGCA", "SGHC", "UKPC", "EWCA", "WRN", "WIR",
            "PD", "R ", "R(", "P.", "Aust Torts", "ATPR", "ZAGPJHC", "ZAFSHC", "UKHL", "[BC",
            "LGERA", "TC", "BCSC", "BCCA", "ONCA", "ONSC", "ABCA", "ABQB", "FC", "HCA", "E.R.",
            "F ", "M ", "Bell App", "CP Rep", "IESC", "IEHC", "F.C.A.", "C.L.R.", "ATR", "A3d",
            "CCR", "Sri LR", "BLR", "C.W.R.", "C. W. R.", "A.C.R.", "DLR", "TLRN", "BCLC",
            "HKCLRT", "ICR.", "Bench Division", "CCJ", "AIR", "HCTZ", "SCCA", "Cranch", "Rose", "WP ",
        ]));
    }
    if has_form("cite.foreign.eu-case-extra") {
        specs.push((TRIG_EU_CASE_EXTRA, &[
            "Case", "case", "Joined", "Joint", "C-", "C\u{2010}", "C\u{2011}", "C\u{2013}",
            "T-", "T\u{2010}", "T\u{2011}", "T\u{2013}", "F-", "F\u{2010}", "F\u{2011}", "F\u{2013}",
            "E-", "Opinion ", "ECR", "E.C.R",
            "C0", "C1", "C2", "C3", "C4", "C5", "C6", "C7", "C8", "C9",
        ]));
    }
    if has_form("cite.statute.cap") {
        specs.push((TRIG_STATUTE_CAP, &[
            "Cap", "CAP", "cap", "Chap", "chap", "CHAP", "Revised Statutes",
            " c.", " c ", ",c", "R.E.", "R.E ", "N.R.", "Gazette Notice", "Public Notice", "[B",
        ]));
    }
    if has_form("cite.treaty.spelled") {
        specs.push((TRIG_TREATY_SPELLED, &["Treaty Series", "U.N.T.S.", "UNTS", "Parry", "NZTS", "CTS", "ATS", "UKTS"]));
    }
    if has_form("cite.international.communication") {
        specs.push((TRIG_INTL_COMM, &[
            "Communication", "communication", "ACHPR", "Comm.", "Comm ", "WT/", "UNDT", "UNRWA",
            "Case File", "Dossier", "SADC", "Order No", "ICC Case", "Decision N",
            "ITLOS", "Report", "Case IV/M.", "Case C ", "NJ ",
        ]));
    }
    if has_form("cite.za.reports-compact") {
        specs.push((TRIG_ZA_REPORTS, &[
            "SA", "SALR", "SACR", "BCLR", "BLLR", "ILJ", "JOL", "ZA", "PSES", "ELRC",
            "AD", "TPD", "CPD", "NPD", "OPD", "EDL", "WLD", "SWA", "TH", "TS",
            "PH", "ITC", "SATC", "CAC", "IR", "CR", "OR", "LM", "EA", "KLR", "FLR", "ZLR", "LCC",
        ]));
    }
    if let Some(words) = TREATY_LITERALS.as_deref() {
        specs.push((TRIG_TREATY, words));
    }
    TriggerDfa::new(&specs, active_forms)
}

static FORM_TRIGGERS_DEFAULT: LazyLock<Arc<TriggerDfa>> =
    LazyLock::new(|| Arc::new(build_trigger_dfa(None)));

static FORM_TRIGGERS_BY_JUR: LazyLock<RwLock<HashMap<Vec<String>, Arc<TriggerDfa>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

fn trigger_dfa(jurisdictions: Option<&[String]>) -> Arc<TriggerDfa> {
    let Some(jurs) = jurisdictions else {
        return Arc::clone(&FORM_TRIGGERS_DEFAULT);
    };
    if let Ok(map) = FORM_TRIGGERS_BY_JUR.read() {
        if let Some(found) = map.get(jurs) {
            return Arc::clone(found);
        }
    }
    let key = jurs.to_vec();
    let built = Arc::new(build_trigger_dfa(Some(&key)));
    if let Ok(mut map) = FORM_TRIGGERS_BY_JUR.write() {
        return Arc::clone(map.entry(key).or_insert(built));
    }
    built
}

static MODERATE_TRIGGERS: LazyLock<(aho_corasick::AhoCorasick, Vec<u32>)> = LazyLock::new(|| {
    let specs: &[(usize, &[&str])] = &[
        (TRIG_DOCKET, &[
            "-cv-", "-cr-", "-mc-", "-bk-", "-mj-", "-civ-",
            "-CV-", "-CR-", "-MC-", "-BK-", "-MJ-", "-CIV-",
            "- CV-", "- CR-", "- cv-", "- cr-",
            "VID ", "NSD ", "QUD ", "WAD ", "SAD ", "ACD ", "TAD ", "NTD ",
            "C-", "c-",
        ]),
        (TRIG_COMMONWEALTH_DOCKET, &[
            "Suit No", "suit No", "Case No", "case No", "Appeal No", "Petition No",
            "Application No", "LPELR", "NWLR", "CA/", "SC/", "CARILAW", "JustisOne",
        ]),
        (TRIG_AUTHOR_YEAR, &["(19", "(20", ", 19", ", 20"]),
    ];
    let mut patterns = std::collections::BTreeMap::<&'static str, u32>::new();
    for &(bucket, words) in specs {
        for &word in words {
            *patterns.entry(word).or_default() |= 1u32 << bucket;
        }
    }
    let ac = aho_corasick::AhoCorasick::new(patterns.keys().copied()).expect("moderate triggers");
    (ac, patterns.into_values().collect())
});

type TriggerHits = [Vec<(usize, usize)>; WINDOW_COUNT];

pub(super) fn scan(
    value: &str,
    moderate: bool,
    jurisdictions: Option<&[String]>,
) -> (TriggerHits, Vec<&'static CitationForm>) {
    let mut buckets: TriggerHits = std::array::from_fn(|_| Vec::new());
    let bytes = value.as_bytes();
    let st = trigger_dfa(jurisdictions);
    let mut missing = st.missing.clone();
    for &(b, ref reqs) in &st.short_reqs {
        let present = memchr::memchr(b, bytes).is_some();
        if present {
            for &(branch, bit) in reqs {
                missing[branch] &= !bit;
            }
        }
    }
    // A repeated literal can add window positions, but satisfies its groups only once.
    let mut seen = vec![false; st.owners.len()];
    for m in st.ac.find_overlapping_iter(value) {
        let pattern = m.pattern().as_usize();
        let owners = &st.owners[pattern];
        if !seen[pattern] {
            for &(branch, bit) in &owners.requirements { missing[branch] &= !bit; }
            seen[pattern] = true;
        }
        let mut mask = owners.mask;
        if mask == 0 {
            continue;
        }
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
        if (mask & (1 << TRIG_REGNAL)) != 0 {
            let ok = s > 0
                && matches!(bytes[s - 1], b' ' | b'\t' | b'\r' | b'\n')
                && bytes[..s].iter().rev().find(|&&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n')).is_some_and(u8::is_ascii_digit)
                && (bytes[e..(e + 32).min(bytes.len())].iter().any(|&b| b == b'c' || b == b'C')
                    || bytes[s.saturating_sub(14)..s].contains(&b'S')
                    || (&bytes[s..e] == b"Vict" && bytes[e..(e + 12).min(bytes.len())].iter().any(u8::is_ascii_digit)));
            if !ok { mask &= !(1 << TRIG_REGNAL); }
        }
        if (mask & (1 << TRIG_EU)) != 0 {
            let ok = match bytes[s] {
                b'O' => true,
                b' ' | 0xC2 => {
                    let before = value[..s].trim_end();
                    let bb = before.as_bytes();
                    bb.len() >= 4
                        && matches!(&bb[bb.len() - 4..bb.len() - 2], b"19" | b"20")
                        && bb[bb.len() - 2].is_ascii_digit() && bb[bb.len() - 1].is_ascii_digit()
                        && value[e..].trim_start().as_bytes().first().is_some_and(u8::is_ascii_digit)
                }
                _ => bytes[e..(e + 64).min(bytes.len())].contains(&b'/'),
            };
            if !ok { mask &= !(1 << TRIG_EU); }
        }
        if (mask & (1 << TRIG_IN_PROCEEDING)) != 0 {
            let ok = match bytes[s] {
                b'/' => bytes[s.saturating_sub(24)..s].iter().any(u8::is_ascii_digit),
                b'S' | b's' | b'C' | b'c' => {
                    let bound = s == 0 || matches!(bytes[s - 1], b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[');
                    bound && bytes[e..(e + 24).min(bytes.len())].iter().any(u8::is_ascii_digit)
                }
                b'N' => bytes[e..(e + 20).min(bytes.len())].iter().filter(|b| b.is_ascii_digit()).count() >= 10,
                _ => s > 0
                    && (bytes[s - 1].is_ascii_whitespace() || bytes[s - 1].is_ascii_digit())
                    && bytes[s.saturating_sub(24)..s].iter().any(u8::is_ascii_digit),
            };
            if !ok { mask &= !(1 << TRIG_IN_PROCEEDING); }
        }
        if (mask & (1 << TRIG_CORRESPONDENCE)) != 0 {
            let tail = &bytes[e..(e + 220).min(bytes.len())];
            if !(tail.contains(&b'(') && crate::text::has_year_bytes(tail)) {
                mask &= !(1 << TRIG_CORRESPONDENCE);
            }
        }
        if (mask & (1 << TRIG_UK_ET)) != 0 {
            let ok = s >= 6 && bytes[s - 6..s].iter().all(u8::is_ascii_digit)
                && bytes.get(e..e + 2).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
            if !ok { mask &= !(1 << TRIG_UK_ET); }
        }
        if (mask & (1 << TRIG_UK_INSTR)) != 0 && &bytes[s..e] == b" No" {
            let ok = !bytes.get(e).is_some_and(u8::is_ascii_alphabetic)
                && bytes[e..(e + 24).min(bytes.len())].iter().any(u8::is_ascii_digit);
            if !ok { mask &= !(1 << TRIG_UK_INSTR); }
        }
        while mask != 0 {
            let b = mask.trailing_zeros() as usize;
            buckets[b].push((s, e));
            mask &= mask - 1;
        }
    }
    if moderate {
        let (ac, masks) = &*MODERATE_TRIGGERS;
        for m in ac.find_overlapping_iter(value) {
            let mut mask = masks[m.pattern().as_usize()];
            let (s, e) = (m.start(), m.end());
            while mask != 0 {
                let b = mask.trailing_zeros() as usize;
                buckets[b].push((s, e));
                mask &= mask - 1;
            }
        }
    }
    let candidates: Vec<&'static CitationForm> = st
        .active_forms
        .iter()
        .copied()
        .zip(&st.branches)
        .filter_map(|(form, branches)| {
            (branches.is_empty() || missing[branches.clone()].contains(&0)).then_some(form)
        })
        .collect();
    (buckets, candidates)
}

pub(super) fn warm() {
    LazyLock::force(&FORM_TRIGGERS_DEFAULT);
    LazyLock::force(&MODERATE_TRIGGERS);
}

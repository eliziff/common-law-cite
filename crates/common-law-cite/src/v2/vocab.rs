//! Single L1/L2-hot token vocabulary compiled once from `registry()` and `word_lists.json`.
//!
//! Replaces 65 separate `AhoCorasick` automata and 148 `citations.json` trigger tables with
//! zero-allocation 64-bit FNV-1a hashes over folded ASCII/UTF-8 tokens.

use crate::fx::FxMap;
use crate::registry::registry;
use crate::text::{matches_ascii_ci, word_list};
use crate::v2::lex::{tok_flags, DocScan, TokKind};
use crate::v2::link::norm::{FNV_OFFSET, FNV_PRIME};
use std::sync::LazyLock;

/// Surface membership bitflags (bits 0..15 stored compactly in `surface` as `u16`;
/// bits 16..19 are static Stage-2/3 `FirstInfo` trigger flags).
pub mod sflags {
    pub const COURT: u32 = 1 << 0;
    pub const REPORTER: u32 = 1 << 1;
    pub const JOURNAL: u32 = 1 << 2;
    pub const SERIES: u32 = 1 << 3;
    pub const DATABASE: u32 = 1 << 4;
    pub const DOCKET_WORD: u32 = 1 << 5;
    pub const DOCKET_CODE: u32 = 1 << 6;
    pub const LEG_NOUN: u32 = 1 << 7;
    pub const BOOK_CITY: u32 = 1 << 8;
    pub const BOOK_PUB: u32 = 1 << 9;
    pub const JOURNAL_CUE: u32 = 1 << 10;
    pub const TREATY_SERIES: u32 = 1 << 11;
    pub const SUBSIDIARY: u32 = 1 << 12;
    pub const NEUTRAL_DIV: u32 = 1 << 13;
    pub const NEWS_CUE: u32 = 1 << 14;
    pub const CASE_SENSITIVE_MASK: u32 = COURT | REPORTER | JOURNAL | SERIES | DATABASE | TREATY_SERIES | SUBSIDIARY;
    /// Extra `FirstInfo` trigger bits (16..19) populated once so `cap_tokens` loops reject ~85–90% in one bit-test.
    pub const CASE_CAP_TRIG: u32 = 1 << 16;
    pub const LEG_CAP_TRIG: u32 = 1 << 17;
    pub const SEC_CAP_TRIG: u32 = 1 << 18;
    pub const REF_LEG_NOUN: u32 = 1 << 19;
}

/// Fast zero-hash English/French month matcher (first-byte dispatch).
#[inline]
pub fn is_month(w: &str) -> bool {
    let Some(&c) = w.as_bytes().first() else { return false };
    match c | 0x20 {
        b'j' => matches_ascii_ci(w, &["jan", "janv", "january", "janvier", "jun", "june", "juin", "jul", "juil", "july", "juillet"]),
        b'f' => matches_ascii_ci(w, &["feb", "february", "fev", "fevr", "fevrier", "f\u{00e9}v", "f\u{00e9}vr", "f\u{00e9}vrier", "f\u{00c9}v", "f\u{00c9}vr", "f\u{00c9}vrier"]),
        b'm' => matches_ascii_ci(w, &["mar", "march", "mars", "may", "mai"]),
        b'a' => matches_ascii_ci(w, &["apr", "april", "avr", "avril", "aug", "august", "aout", "ao\u{00fb}t", "ao\u{00db}t"]),
        b's' => matches_ascii_ci(w, &["sep", "sept", "september", "septembre"]),
        b'o' => matches_ascii_ci(w, &["oct", "october", "octobre"]),
        b'n' => matches_ascii_ci(w, &["nov", "november", "novembre"]),
        b'd' => matches_ascii_ci(w, &["dec", "december", "decembre", "d\u{00e9}c", "d\u{00c9}c", "d\u{00e9}cembre", "d\u{00c9}cembre"]),
        _ => false,
    }
}

/// Fast zero-hash season matcher (for `(2004) 2(Summer) Public Law`).
#[inline]
pub fn is_season(w: &str) -> bool { matches_ascii_ci(w, &["spring", "summer", "autumn", "fall", "winter"]) }

/// Metadata for the first word of any known multi-word or single-word surface.
#[derive(Clone, Copy, Debug, Default)]
pub struct FirstInfo { pub flags: u32, pub max_words: u8, pub court_jur: u32, pub rep_jur: u32 }

/// Metadata for a complete folded surface (inlined jurisdiction masks eliminate secondary hash lookups).
#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceInfo { pub flags: u16, pub court_jur: u32, pub rep_jur: u32 }

#[inline(always)]
fn fnv_step(h: u64, b: u8) -> u64 { (h ^ b as u64).wrapping_mul(FNV_PRIME) }

/// Fold a surface string (lowercase ASCII alphanumerics only) directly into a 64-bit FNV-1a hash.
#[inline]
pub fn fold_hash(s: &str) -> u64 { fold_hash_continue(FNV_OFFSET, s) }

/// Branchless FNV-1a hash for pure-ASCII alphabetic `TokKind::Word` tokens (`b | 0x20`).
#[inline(always)]
pub fn fold_hash_word_ascii(bytes: &[u8]) -> u64 {
    bytes.iter().fold(FNV_OFFSET, |h, &b| fnv_step(h, b | 0x20))
}

#[inline]
pub fn fold_hash_continue(mut h: u64, s: &str) -> u64 {
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() { h = fnv_step(h, b.to_ascii_lowercase()); }
    }
    h
}

/// Extract the first token run from `s` (splitting alpha vs digit runs to match `DocScan`, e.g. `"A3d"` -> `"A"`).
fn first_alnum_word(s: &str) -> Option<&str> {
    let mut start = None;
    let mut is_digit = false;
    for (i, c) in s.char_indices() {
        if c.is_alphanumeric() {
            let d = c.is_ascii_digit();
            match start {
                None => { start = Some(i); is_digit = d; }
                Some(st) if d != is_digit => return Some(&s[st..i]),
                _ => {}
            }
        } else if let Some(st) = start {
            return Some(&s[st..i]);
        }
    }
    start.map(|st| &s[st..])
}

/// Count alpha and digit runs separately (matching `DocScan` token boundaries, e.g. `"Misc. 3d"` -> 3 tokens).
fn count_alnum_words(s: &str) -> u8 {
    let (mut cnt, mut state) = (0u8, 0u8);
    for &b in s.as_bytes() {
        let cur = if b.is_ascii_alphabetic() { 1 } else if b.is_ascii_digit() { 2 } else { 0 };
        if cur != 0 && cur != state { cnt = cnt.saturating_add(1); }
        state = cur;
    }
    cnt.max(1)
}

pub struct Vocab {
    pub first_word: FxMap<u64, FirstInfo>,
    pub surface: FxMap<u64, SurfaceInfo>,
    /// Bit `b` of `dotted_letter_mask[letter]` is set iff some surface with flag `1 << b` starts with `letter` (A..Z).
    pub dotted_letter_mask: [u16; 26],
    /// Fast hash set of non-sentence abbreviations (`v.`, `Ltd.`, `Inc.`, `St.`, `Civ.`, etc.) for style-floor tightening.
    pub non_sentence_abbrevs: crate::fx::FxSet<u64>,
    pub max_words_any: usize,
}

static VOCAB: LazyLock<Vocab> = LazyLock::new(Vocab::build);

#[inline]
pub fn vocab() -> &'static Vocab { &VOCAB }

impl Vocab {
    fn build() -> Self {
        let mut first_word: FxMap<u64, FirstInfo> = FxMap::with_capacity_and_hasher(4096, Default::default());
        let mut surface: FxMap<u64, SurfaceInfo> = FxMap::with_capacity_and_hasher(8192, Default::default());
        let mut dotted_letter_mask = [0u16; 26];
        let mut max_words_any = 1usize;

        let mut add = |s: &str, flag: u32, jbit: u32| {
            let Some(fw) = first_alnum_word(s) else { return };
            let wc = count_alnum_words(s).min(12);
            max_words_any = max_words_any.max(wc as usize);
            let sh = fold_hash(s);
            let eff_jbit = if jbit != 0 {
                jbit
            } else {
                let prev = (sh != FNV_OFFSET).then(|| surface.get(&sh)).flatten().map_or(0, |se| {
                    if flag & sflags::COURT != 0 { se.court_jur } else if flag & sflags::REPORTER != 0 { se.rep_jur } else { 0 }
                });
                if prev != 0 { 0 } else { u32::MAX }
            };
            let e = first_word.entry(fold_hash(fw)).or_default();
            e.flags |= flag;
            e.max_words = e.max_words.max(wc);
            if flag & sflags::COURT != 0 { e.court_jur |= eff_jbit; }
            if flag & sflags::REPORTER != 0 { e.rep_jur |= eff_jbit; }
            if sh != FNV_OFFSET {
                let se = surface.entry(sh).or_default();
                se.flags |= flag as u16;
                if flag & sflags::COURT != 0 { se.court_jur |= eff_jbit; }
                if flag & sflags::REPORTER != 0 { se.rep_jur |= eff_jbit; }
            }
            if let Some(&b0) = fw.as_bytes().first().filter(|b| b.is_ascii_alphabetic()) {
                dotted_letter_mask[(b0.to_ascii_uppercase() - b'A') as usize] |= flag as u16;
            }
        };

        let reg = registry();
        for c in reg.courts().iter() {
            let jbit = crate::v2::parse::JurMask::bit_for_jurisdiction(c.jurisdiction());
            for s in c.neutral().iter() { add(s, sflags::COURT, jbit); }
        }
        for r in reg.reporters().iter() {
            let jbit = r.jurisdiction().map_or(u32::MAX, crate::v2::parse::JurMask::bit_for_jurisdiction);
            for ed in r.editions().iter() { add(ed.abbreviation(), sflags::REPORTER, jbit); }
            for (v, _) in r.variations().iter() { add(v, sflags::REPORTER, jbit); }
        }
        for j in reg.journals().iter() {
            add(j.abbreviation(), sflags::JOURNAL, u32::MAX);
            for v in j.variations().iter() { add(v, sflags::JOURNAL, u32::MAX); }
        }
        for s in reg.series().iter() {
            let flag = sflags::SERIES | if s.kind() == crate::registry::SeriesKind::Regulations && !matches!(s.abbreviation(), "RQ" | "GOQ" | "DCMR") { sflags::SUBSIDIARY } else { 0 };
            add(s.abbreviation(), flag, u32::MAX);
            for v in s.variations().iter() { add(v, flag, u32::MAX); }
        }

        const WORD_LIST_TABLES: &[(u32, &str)] = &[
            (sflags::TREATY_SERIES, "forms_treaty_series"), (sflags::LEG_NOUN, "instrument_triggers"), (sflags::LEG_NOUN, "forms_ty_nouns"),
            (sflags::LEG_NOUN, "titled_leg_nouns"), (sflags::BOOK_CITY, "book_cities"), (sflags::BOOK_PUB, "book_publishers_core"),
            (sflags::BOOK_PUB, "book_publishers_extra"), (sflags::NEUTRAL_DIV, "neutral_divs"),
        ];
        const SURFACE_TABLES: &[(u32, &[&str])] = &[
            (sflags::COURT, &["UNAT", "UNDT"]),
            (sflags::JOURNAL, &[
                "SSRN", "JLSR", "CLJ", "OJLS", "Camb LJ", "L Q Rev", "Sup Ct L Rev", "FL Rev", "NZULR", "NZ L Rev", "Auck U L Rev", "Cant L Rev", "SACJ", "De Jure",
                "Stell LR", "JMCL", "AJIL", "BYIL", "BYBIL", "MJIL", "JICJ", "HRLR", "EHRLR", "CMLRev", "CMLR", "ELRev", "YEL", "EPL", "Pub L", "Crim LR", "Conv",
                "ILJ", "JBL", "Restitution LR", "Tort L Rev", "Torts LJ", "JCL", "J Eq", "NYU L Rev", "SAPL", "CFLQ",
            ]),
            // Additional regional & historical reporters not yet in reporters-db.
            (sflags::REPORTER, &[
                "Srisk LR", "DLD", "ComCases", "Comp LJ", "SCMR", "PCrLJ", "YLR", "PTD", "CLD", "PLC", "GBLR", "INIT", "PLJ", "LM", "PLJR", "ALLMR", "NSCQR", "APWH",
                "EGLR", "EGCS", "Vic Rp", "NSW ConvR", "ConvR", "Dougl", "Ph", "EHHR", "Irish Law Reports Monthly", "LR", "LRC", "CILR", "MLLR", "LTL", "ATPR",
                "LGERA", "NTLR", "TasR", "QSR", "QdR", "EOC", "FLC", "Aust Torts Rep", "East Cr C", "CP Rep", "TPD", "WLD", "OPD", "EDL", "SWA", "TH", "EDC", "ZLR",
                "BCLC", "BCC", "ATR", "NNLR", "QWN", "QLJ", "MJSC", "TRL", "EAC", "TLS", "AfCLR", "NSCLR", "All WLR", "FHCLR", "LLR", "ANLR", "CHN", "CLT", "BomCR",
                "Ker LT", "Crl LJ", "Ad & E", "How St Tr", "Rose", "TLRN", "Jur", "Legge", "SpC", "VLD", "ECR-SC", "GLT", "LLJ", "LLN", "MhLJ", "BLJR", "ALT", "ELT",
                "Crimes", "ALJ", "LAB IC", "AIJEL-HC", "All WR", "RD-SC", "COD", "EPOR", "MLRHU", "PILRU", "SMCU", "LJCh", "BHRC", "Bell App", "LRA", "NIR", "Qd",
                "LiveLaw", "HKC LEXIS", "ALR Online", "Sing High Ct", "Sing D Ct", "Lloyd's Reports", "Lloyd's Report", "BVerwGE", "TTK", "TKT", "WMN", "AOT", "APWA",
                "CJTK", "UK SC", "UK HL", "SC UKPC", "A3d", "F2d", "So2d",
            ]),
            (sflags::DATABASE, &[
                "CanLII", "QL", "QJ", "EYB", "SOQUIJ", "BCJ", "OJ", "SCJ", "AZ", "EXP", "MANU", "ECLI", "eKLR", "LPELR", "LLJR-SC", "CARILAW", "JustisOne", "SCC OnLine", "SCCOnline", "Indlaw",
                "LCN", "JELR", "CarswellNat", "CarswellOnt", "CarswellBC", "CarswellAlta", "CarswellQue", "CarswellMan", "CarswellSask", "CarswellNS", "CarswellNB", "CarswellNfld", "CarswellPEI",
                "CarswellYukon", "CarswellNWT", "Carswell Nat",
            ]),
            (sflags::SERIES, &[
                "USCA", "USCS", "CCQ", "ILCS", "NRS", "HRS", "ORS", "ARS", "KRS", "MGL", "RCW", "Wyo Stat", "NDCC", "WSA", "MCL", "CRS", "CGS", "KSA", "GL", "AAC", "OG",
                "Cal", "Tex", "NY", "Ga Code", "Md Code", "NC Gen Stat", "Ohio Rev Code", "Pa CS", "SC Code", "Tenn Code", "Utah Code", "Va Code", "Cap", "Chap", "LFN",
                "BP", "CA", "RA", "PD", "EO", "VLD",
            ]),
            (sflags::SUBSIDIARY, &[
                "WSI", "SRO", "SO", "SL", "LN", "GN", "GNR", "GG", "PC", "PU(A)", "PU(B)", "PUA", "PUB",
                "Alberta Regulation", "British Columbia Regulation", "Legal Notice", "Legal Notices", "Gazette Notice", "Government Notice", "Government Notices",
                "Government Gazette", "Extraordinary Gazette", "Gazette Extraordinary", "NRLN", "GSR", "LI", "BGBl", "GURI", "BOE", "DV", "JORF",
                "Staatsblad", "Moniteur belge", "OJ", "UNGA", "Journal of Laws", "Official Gazette", "Uradni list", "Sl List", "RPS", "DAO", "UN", "FCCC", "UNHCR", "ICC-ASP", "CM", "WT", "CAB",
                "Rev Rul", "Rev Proc", "FMSHRC", "Circular", "Notification", "Resolution", "Proclamation",
            ]),
            (sflags::TREATY_SERIES, &["RTNU", "UST", "Can TS", "NZTS", "OAS", "BFSP", "BISD", "ICJ", "PCIJ", "ECHR", "PITSE"]),
            (sflags::LEG_NOUN, &["Wet", "Loi", "Charte", "Batas", "Edict"]),
            (sflags::BOOK_PUB, &[
                "Publications", "Books", "University", "Company", "Limited", "Printer", "Wolters", "Oceana", "Sijthoff", "Noordhoff", "Blais", "Lafleur",
                "Th\u{00e9}mis", "Harcourt", "Hurst", "Cassell", "Oyez", "Stationery", "ed", "eds", "edn", "Edition",
            ]),
            (sflags::NEUTRAL_DIV, &["Civ", "Crim", "AD", "HCD", "SC", "HC", "CA", "PC", "HL", "OJ", "AJ", "KLR"]),
            (sflags::DOCKET_WORD, &[
                "Civil", "Civ", "Criminal", "Crim", "Crl", "Cr", "Commercial", "Misc", "Miscellaneous", "Writ", "Petition", "Appeal", "Application", "Suit", "Cause", "Case", "Cases", "Joined",
                "Joint", "Reference", "Ref", "Election", "Electoral", "Constitutional", "Const", "Judicial", "Originating", "Original", "Appellate", "Motion", "Matter", "Claim", "Action", "File",
                "Docket", "Record", "Court", "Title", "Execution", "Revision", "Review", "Session", "Sessions", "Bail", "Labour", "Labor", "Industrial", "Family", "Admiralty", "Insolvency",
                "Bankruptcy", "Contempt", "Probate", "Succession", "Matrimonial", "Land", "Revenue", "Tax", "Taxation", "Arbitration", "Communication", "Communications", "Comm", "Complaint",
                "Advisory", "Regular", "Special", "First", "Second", "Letters", "Company", "Consolidated", "Eviction", "Death", "Jail", "Privy", "High", "Supreme", "Federal", "District",
                "Employment", "Referral", "Injury", "Claims", "Divorce", "Summary", "Trial", "References", "Inquiry", "Adoption",
            ]),
            (sflags::DOCKET_CODE, &[
                "FACV", "FACC", "FAMV", "FAMC", "CACV", "CACC", "CAMP", "HCAL", "HCIA", "HCPI", "HCCW", "HCCL", "HCA", "HCCC", "HCMA", "HCMP", "HCCT", "HCSD", "DCPI", "DCCJ", "DCEO", "DCCC",
                "ESCC", "FCMC", "LDBM", "LDMR", "FHC", "NICN", "EPT", "HC", "AD", "CA", "SC", "FSC", "CV", "CR", "WP", "CWP", "SLP", "RSA", "RFA", "FAO", "LPA", "CRA", "CRR", "CS", "OS", "MA",
                "IA", "GR", "AM", "UKEAT", "UKEATS", "EAT", "SCCA", "MSCA", "CPLA", "CrlA", "CrlP", "CrlMA", "FMA", "FMAT", "CMA", "CRP", "CMP", "PIL", "OJC", "MFA", "MSA", "MAT", "ITA", "WPC",
                "WPP", "HCCP", "TC", "MCC", "COACA", "CAIS", "VID", "NSD", "QUD", "WAD", "SAD", "ACD", "TAD", "NTD", "MLG", "SYG", "BRG", "PEG", "ADG", "CAG", "HBG", "DNG", "CIV", "CRI", "FAM",
                "MHRT", "SSC", "EMPC", "LCC", "IRC", "CCT", "ENV", "COMP", "IT", "ICTR", "MICT", "SCSL", "ICC", "ICSID", "WT", "HCCS", "HCRA", "ELRC", "ELC", "SCCivApp", "SCA", "CAI", "VA",
                "EDA", "BT", "BVerfGE", "BGer", "Cass", "Corte", "Fallos", "RG", "HR", "CCCS", "CCS", "MAC", "CWJC", "CRRA", "WPPIL", "OMP", "CM", "WA", "CrlMC", "CICA", "CAC", "CC", "UD",
                "CO", "DAC", "CJA", "ITC", "DEC", "LTS", "VT", "Guaman", "LRC", "AXA", "BVI", "SLU", "GDA", "ANU", "DOM", "SVG", "SKB", "STL", "ECW", "PCA", "HRRT", "LCRO", "SSAA", "CSU",
                "CRN", "LLA", "ERA", "PSES", "NCT", "SMW",
            ]),
            // NEWS_CUE entries are automatically unioned into JOURNAL_CUE.
            (sflags::NEWS_CUE | sflags::JOURNAL_CUE, &[
                "times", "herald", "star", "post", "tribune", "guardian", "gazette", "observer", "chronicle", "standard", "telegraph", "news", "wire", "globe", "mail", "sun", "age",
                "australian", "economist", "press", "monitor", "weekly", "independent", "register", "dispatch", "express", "mirror", "bulletin", "tablet",
            ]),
            (sflags::JOURNAL_CUE, &[
                "Journal", "Review", "Rev", "Quarterly", "Yearbook", "Revue", "Studies", "Stud", "Forum", "Cahiers", "Zeitschrift", "Tijdschrift", "Jurnal", "Hukum", "Jurist", "Law", "L",
                "J", "LJ", "LR", "LQ", "LRev", "Newsletter", "Magazine", "Reporter", "Reports", "Rep", "Record", "Annual", "Cases", "Philosophy", "Philosophical", "Religion", "Criminology",
                "Economics", "Politics", "Political", "Science", "Policy", "Pol", "Digest", "Survey", "Compendium", "Monograph", "Papers", "Essays", "Notes", "Perspectives", "Hydrology",
                "Reviews", "Discourse", "Proceedings", "Annuaire", "Revista", "Anuario", "Recueil", "Advocate", "Intelligence", "Archiv", "Recht", "Monist", "History", "Affairs", "Medical",
                "Medicine", "Psychiatry",
            ]),
        ];
        // Static trigger bits in `first_word` so Stage-2/3 `cap_tokens` loops skip non-trigger words in 1 bit-test!
        const TRIG_TABLES: &[(u32, &[&str])] = &[
            (sflags::CASE_CAP_TRIG, &[
                "C", "T", "F", "Judgment", "Judgement", "Order", "Decision", "No", "Court", "Bankr", "ECHR", "L", "High", "Supreme", "Circuit", "Central", "Special", "Appeal", "AZ", "REJB", "EYB", "JE", "BE",
                "J", "B", "MANU", "LEX", "ECLI", "EU", "CE", "AIR", "A", "PLD", "BCR", "ILR", "I", "Vol", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII", "XIII", "XIV",
                "XV", "XVI", "XVII", "XVIII", "XIX", "XX", "BB", "JM", "TT", "GY", "BS", "BZ", "DM", "GD", "KN", "LC", "VC", "AG", "KY", "BM", "VG", "AI", "MS", "BC", "ICJ", "OC", "CAI",
                "Series", "ITLOS", "UNRIAA", "WT", "ARB", "G", "GR", "AM", "Mor", "Br", "ECW", "P", "PCIJ", "Inter", "Eur", "ICSID", "PCA", "DS", "Opinion", "E", "BVerfGE", "BVerwGE", "NJ",
                "Jur", "Constitutional", "Council", "HC", "DC", "FC", "BSA", "CC", "S", "CA", "SC", "LR", "IRBRD", "BGer", "Cass", "Corte", "IT", "ICTR", "ICC", "SCSL", "STL", "MICT", "DAC",
                "MAC", "MC", "DEC", "EDA", "VA", "UD", "CO", "LTS", "VT", "ITC", "CRP", "IR", "LM", "SU", "AXA", "CAC", "Guaman", "D", "MB", "Ruling", "Suit", "Case", "Cases", "HRRT",
                "LCRO", "SSAA", "CSU", "CRN", "LLA", "ERA", "PSES", "NCT", "SMW", "NT", "UT", "SpC", "IHRL", "Coroners", "Rayuan", "Putusan", "Number",
            ]),
            (sflags::LEG_CAP_TRIG, &[
                "General", "Security", "G", "S", "Resolution", "Resolutions", "Res", "UN", "U", "A", "E", "ST", "CEDAW", "CCPR", "CRC", "CAT", "CERD", "CESCR", "CMW", "CRPD", "UNHCR", "FCCC",
                "WT", "ICC", "UNGA", "CM", "OAU", "AU", "Pub", "Government", "Laws", "Hansard", "Parliamentary", "House", "OJ", "O", "COM", "SEC", "Fed", "F", "Title", "H", "Loi",
                "D\u{00e9}cret", "Decret", "Ley", "Legge", "Law", "Decree", "Direttiva", "Practice", "Policy", "Treaty", "SB", "HB", "AB", "HR", "Bill", "Bills", "CPR", "FPR", "CrPR", "CrimPR",
                "UCPR", "SCR", "HCR", "DCR", "BL", "BOR", "Basic", "Rule", "Rules", "Regulation", "Directive", "Decision", "Council", "Commission", "Akta", "Kanun", "Enakmen",
                "Ordinan", "Kaedah", "Peraturan", "Part", "Constitution", "Charte", "Bil", "Bilangan", "Arahan", "ICCPR", "TFEU", "TEU", "UDHR", "UNCLOS", "ICESCR", "TRIPS", "GATT", "ECHR",
                "Code", "Stat", "Statutes", "Cap", "Chap", "Chapitre", "Chapter", "RPS", "DAO", "Department", "Batas", "Circular", "Recommendation", "Memorandum", "Advisory", "Edict",
                "Enactment", "Notification", "Notice", "Direction", "Official", "D\u{00e1}il", "Dail", "Seanad", "Senate", "No", "Nos", "GA", "SC", "AG", "CAB", "Common", "C", "AO", "DO", "MO",
                "MC", "Journal", "Moniteur", "Staatsblad", "Bulletin", "Order", "OC",
            ]),
            (sflags::SEC_CAP_TRIG, &[
                "First", "Second", "Third", "Fourth", "Fifth", "Sixth", "Seventh", "Eighth", "Ninth", "Tenth", "Eleventh", "Twelfth", "Thirteenth", "Fourteenth", "Fifteenth", "Sixteenth",
                "Seventeenth", "Eighteenth", "Nineteenth", "Twentieth", "Revised", "Rev", "New", "Reprint", "Oxford", "Concise", "Shorter", "Black", "Stroud", "Webster", "Halsbury", "Merriam",
                "Release", "AS", "NZS", "ISO", "IEC", "ASTM", "IEEE", "ANSI", "Standard", "Cmnd", "Cmd", "Cm", "CP", "LRC", "HC", "HL", "Report", "Final", "Interim", "Annual", "Special",
                "Formal", "Advisory", "Working", "Consultation", "Discussion", "Issues", "Research", "Occasional", "NZLC", "ALRC", "NSWLRC", "VLRC", "QLRC", "SALRC", "Law", "Scot", "Wai",
                "S", "H", "Cong", "HKAS", "HKFRS", "Alert", "Canadian", "CED", "Corpus", "C", "Am", "Supreme", "Blackstone", "White", "Vol", "Vo", "Edition",
            ]),
            (sflags::REF_LEG_NOUN, &[
                "Act", "Bill", "Code", "Charter", "Constitution", "Regulation", "Regulations", "Rule", "Rules", "Ordinance", "Statute", "Treaty", "Convention", "Protocol", "Covenant",
                "Agreement", "Directive", "Law", "Loi", "Charte", "R\u{00e8}glement",
            ]),
        ];
        const NON_SENTENCE_EXTRAS: &[&str] = &[
            "v", "vs", "vrs", "c", "st", "ste", "llc", "llp", "plc", "no", "nos", "mr", "mrs", "ms", "dr", "hon", "jr", "sr", "rev", "gen",
            "mohd", "md", "capt", "col", "sgt", "div", "cf", "eg", "ie", "ed", "eds", "vol", "pp", "ss", "art", "para", "paras", "et", "al",
            "ex", "rel", "cit", "op", "loc", "re", "unrep", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
            "sav", "par", "prods", "sys", "ctr", "twp", "bd", "eng", "dev", "am", "mut", "soc", "civ", "nev", "cal", "fla", "tex", "ill", "mich",
            "ohio", "okla", "ariz", "ark", "kan", "ind", "sup", "super", "cir", "ct", "est", "mfr", "rwy",
        ];

        for &(flag, name) in WORD_LIST_TABLES { for s in word_list(name) { add(s, flag, 0); } }
        for &(flag, words) in SURFACE_TABLES { for &s in words { add(s, flag, 0); } }
        for &(bit, words) in TRIG_TABLES { for &w in words { first_word.entry(fold_hash(w)).or_default().flags |= bit; } }
        let mut non_sentence_abbrevs: crate::fx::FxSet<u64> = Default::default();
        for s in word_list("style_abbreviations") { non_sentence_abbrevs.insert(fold_hash(s.trim_end_matches('.'))); }
        for &s in NON_SENTENCE_EXTRAS { non_sentence_abbrevs.insert(fold_hash(s)); }

        Self { first_word, surface, dotted_letter_mask, non_sentence_abbrevs, max_words_any }
    }

    #[inline]
    pub fn first_flags_by_hash(&self, h: u64) -> u32 { self.first_word.get(&h).map_or(0, |inf| inf.flags) }
    #[inline]
    pub fn first_flags_for_jur(&self, h: u64, jm_bits: u32) -> u32 {
        let Some(&inf) = self.first_word.get(&h) else { return 0 };
        let mut fl = inf.flags;
        if (inf.court_jur & jm_bits) == 0 { fl &= !sflags::COURT; }
        if (inf.rep_jur & jm_bits) == 0 { fl &= !sflags::REPORTER; }
        fl
    }
    #[inline]
    pub fn can_start_dotted(&self, word: &str, wanted: u32) -> bool {
        word.as_bytes().first().is_some_and(|&b| {
            b.is_ascii_alphabetic() && ((self.dotted_letter_mask[(b.to_ascii_uppercase() - b'A') as usize] as u32) & wanted) != 0
        })
    }
    #[inline]
    pub fn is_non_sentence_abbrev(&self, word: &str) -> bool { self.non_sentence_abbrevs.contains(&fold_hash(word)) }
    #[inline]
    pub fn first_info(&self, word: &str) -> Option<FirstInfo> { self.first_word.get(&fold_hash(word)).copied() }
    #[inline]
    pub fn surface_flags(&self, s: &str) -> u32 { self.surface.get(&fold_hash(s)).map_or(0, |si| si.flags as u32) }
    #[inline]
    pub fn surface_flags_ascii(&self, bytes: &[u8]) -> u32 { self.surface.get(&fold_hash_word_ascii(bytes)).map_or(0, |si| si.flags as u32) }

    /// Match the longest known surface starting at `start_tok` whose flags intersect `wanted`.
    /// Returns `(end_tok_exclusive, matched_flags)` with zero heap allocation.
    #[inline]
    pub fn match_surface(&self, scan: &DocScan<'_>, start_tok: usize, wanted: u32) -> Option<(usize, u32)> {
        self.match_surface_jur(scan, start_tok, wanted, u32::MAX)
    }

    /// Jurisdiction-filtered variant of [`Self::match_surface`]: filters `COURT` / `REPORTER` against `jm_bits`
    /// directly inside the existing surface lookup (zero extra hashes or map probes).
    pub fn match_surface_jur(&self, scan: &DocScan<'_>, start_tok: usize, wanted: u32, jm_bits: u32) -> Option<(usize, u32)> {
        let toks = &scan.tokens;
        let first = toks.get(start_tok)?;
        let cs_only = wanted & sflags::CASE_SENSITIVE_MASK == wanted;
        if first.kind != TokKind::Word || (cs_only && !first.has(tok_flags::HAS_UPPER)) { return None; }
        // Do not start a SUBSIDIARY match mid-dotted-initialism (`P.(C)` inside `W.P.(C) No. 4 of 2025` -> `PC`!).
        if wanted & sflags::SUBSIDIARY != 0 && start_tok >= 2
            && toks[start_tok - 1].kind == TokKind::Dot && !toks[start_tok - 1].has(tok_flags::SPACE_BEFORE)
            && toks[start_tok - 2].kind == TokKind::Word && toks[start_tok - 2].len == 1 && toks[start_tok - 2].has(tok_flags::ALL_UPPER)
        { return None; }
        let first_w = first.slice(scan.text);
        let first_h = if first.has(tok_flags::HAS_NON_ASCII) { fold_hash(first_w) } else { fold_hash_word_ascii(first_w.as_bytes()) };
        // Support dotted initialisms (`S.R.O.`, `E.H.R.R.`, `U.S.C.`, `S.C.R .`) even when indexed undotted.
        let dotted = first.len == 1 && first.has(tok_flags::ALL_UPPER)
            && self.can_start_dotted(first_w, wanted)
            && toks.get(start_tok + 1).is_some_and(|t| t.kind == TokKind::Dot && !t.has(tok_flags::NEWLINE_BEFORE));
        let mask_flags = |fl: u32, c_jur: u32, r_jur: u32| -> u32 {
            let mut m = fl & wanted;
            if jm_bits != u32::MAX {
                if (c_jur & jm_bits) == 0 { m &= !sflags::COURT; }
                if (r_jur & jm_bits) == 0 { m &= !sflags::REPORTER; }
            }
            m
        };
        let max_w = match self.first_word.get(&first_h).copied().filter(|inf| mask_flags(inf.flags, inf.court_jur, inf.rep_jur) != 0) {
            Some(inf) => (inf.max_words as usize).min(10).max(if dotted { 7 } else { 0 }),
            None if dotted => 7,
            None => return None,
        };
        let (mut h, mut best, mut words_seen, mut i, mut saw_dot) = (FNV_OFFSET, None, 0usize, start_tok, dotted);
        while i < toks.len() && words_seen < max_w {
            let t = toks[i];
            if i > start_tok && t.has(tok_flags::BLANK_LINE_BEFORE) { break; }
            match t.kind {
                TokKind::Word | TokKind::Number => {
                    let s = t.slice(scan.text);
                    // Never fold corrupted non-ASCII OCR words (`nÐj` -> `nj`) into ASCII abbreviations (allow French `Règl.`).
                    if cs_only && !s.is_ascii() && !s.starts_with("R\u{00e8}gl") { break; }
                    if words_seen > 0 && t.kind == TokKind::Word && !t.has(tok_flags::HAS_UPPER) && t.len > 3
                        && !matches!(s, "and" | "for" | "the" | "des" | "del" | "van" | "sur" | "list" | "belge")
                    { break; }
                    h = if words_seen == 0 && !t.has(tok_flags::HAS_NON_ASCII) { first_h } else { fold_hash_continue(h, s) };
                    words_seen += 1;
                    i += 1;
                    if toks.get(i).is_some_and(|d| d.kind == TokKind::Dot
                        && (!d.has(tok_flags::SPACE_BEFORE) || (saw_dot && !d.has(tok_flags::NEWLINE_BEFORE))))
                    { saw_dot = true; i += 1; }
                    if let Some(&si) = self.surface.get(&h) {
                        let m = mask_flags(si.flags as u32, si.court_jur, si.rep_jur);
                        if m != 0 { best = Some((i, m)); }
                    }
                }
                TokKind::Dot if i > start_tok && !t.has(tok_flags::NEWLINE_BEFORE) => { saw_dot = true; i += 1; }
                TokKind::Amp | TokKind::Dash if i > start_tok => i += 1,
                TokKind::QuoteClose | TokKind::QuoteStraight if i > start_tok && !t.has(tok_flags::SPACE_BEFORE) => i += 1,
                // OCR backtick / acute accent used as apostrophe (`Lloyd`s Rep`, `Moore`s PC Cases`)
                TokKind::OtherPunct if i > start_tok && !t.has(tok_flags::SPACE_BEFORE) && matches!(t.slice(scan.text), "`" | "\u{00b4}") => i += 1,
                TokKind::LParen | TokKind::LBracket if t.kind == TokKind::LParen || wanted & sflags::REPORTER != 0 => {
                    let Some(close) = scan.matching_close(i).filter(|&c| c > i + 1 && c <= i + 4) else { break };
                    let h2 = toks[i + 1..close].iter()
                        .filter(|tk| matches!(tk.kind, TokKind::Word | TokKind::Number))
                        .fold(h, |acc, tk| fold_hash_continue(acc, tk.slice(scan.text)));
                    let Some(&si) = self.surface.get(&h2) else { break };
                    let m = mask_flags(si.flags as u32, si.court_jur, si.rep_jur);
                    if m == 0 { break; }
                    h = h2;
                    words_seen += 1;
                    i = close + 1;
                    best = Some((i, m));
                }
                _ => break,
            }
        }
        best
    }
}

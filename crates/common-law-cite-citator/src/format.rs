//! Compact little-endian binary `.cites` citator index format (zero `unsafe`, atomic write).

use common_law_cite::{Authority, Form, PinpointKind, SignalKind};
use rustc_hash::FxHashMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

pub const MAGIC: [u8; 8] = *b"CLCCIT01";
pub const VERSION: u32 = 1;
pub const FLAG_RESOLVED: u32 = 1 << 0;

pub const HEADER_SIZE: usize = 64;
pub const DOC_REC_SIZE: usize = 52;
pub const KEY_REC_SIZE: usize = 28;
pub const MENTION_REC_SIZE: usize = 24;
pub const PIN_REC_SIZE: usize = 12;

pub const MENTION_IN_QUOTE: u8 = 1 << 3;
pub const MENTION_AMBIGUOUS: u8 = 1 << 4;
pub const MENTION_ALIAS_BACKED: u8 = 1 << 5;

pub const PIN_IS_RANGE: u8 = 1 << 0;
pub const PIN_HAS_SUBLOCATOR: u8 = 1 << 1;
pub const PIN_INHERITED: u8 = 1 << 2;

pub const PIN_NUM_NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Header {
    pub flags: u32,
    pub engine_hash: u64,
    pub doc_count: u32,
    pub key_count: u32,
    pub equiv_count: u32,
    pub mention_count: u32,
    pub pin_count: u32,
    pub own_key_count: u32,
    pub strings_len: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DocRec {
    pub content_hash: u64,
    pub ext_id_off: u32,
    pub ext_id_len: u16,
    pub court_off: u32,
    pub court_len: u16,
    pub citation_off: u32,
    pub citation_len: u16,
    pub title_off: u32,
    pub title_len: u16,
    pub date: u32,
    pub mentions_start: u32,
    pub mentions_len: u32,
    pub own_keys_start: u32,
    pub own_keys_len: u16,
    pub court_level: u8,
    pub flags: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyRec {
    pub key_off: u32,
    pub key_len: u16,
    pub authority: u8,
    pub flags: u8,
    pub equiv_id: u32,
    pub postings_start: u32,
    pub postings_len: u32,
    pub citing_docs: u32,
    pub neg_mentions: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MentionRec {
    pub doc_id: u32,
    pub key_id: u32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub pins_start: u32,
    pub pins_len: u8,
    pub form_flags: u8,
    pub signal: u8,
    pub history_signal: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PinRec {
    pub loc_off: u32,
    pub first_num: u32,
    pub loc_len: u16,
    pub kind: u8,
    pub flags: u8,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SectionOffsets {
    pub docs: usize,
    pub keys: usize,
    pub equiv_offsets: usize,
    pub equiv_keys: usize,
    pub mentions: usize,
    pub pins: usize,
    pub postings: usize,
    pub own_keys: usize,
    pub strings: usize,
    pub total_len: usize,
}

impl SectionOffsets {
    pub(crate) fn compute(h: &Header) -> Option<Self> {
        let mut cur = HEADER_SIZE;
        let advance = |cur: &mut usize, count: usize, elem: usize| -> Option<usize> {
            let start = *cur;
            let bytes = count.checked_mul(elem)?;
            *cur = start.checked_add(bytes)?;
            Some(start)
        };
        let docs = advance(&mut cur, h.doc_count as usize, DOC_REC_SIZE)?;
        let keys = advance(&mut cur, h.key_count as usize, KEY_REC_SIZE)?;
        let equiv_offsets = advance(&mut cur, (h.equiv_count as usize).checked_add(1)?, 4)?;
        let equiv_keys = advance(&mut cur, h.key_count as usize, 4)?;
        let mentions = advance(&mut cur, h.mention_count as usize, MENTION_REC_SIZE)?;
        let pins = advance(&mut cur, h.pin_count as usize, PIN_REC_SIZE)?;
        let postings = advance(&mut cur, h.mention_count as usize, 4)?;
        let own_keys = advance(&mut cur, h.own_key_count as usize, 4)?;
        let strings = advance(&mut cur, usize::try_from(h.strings_len).ok()?, 1)?;
        Some(Self { docs, keys, equiv_offsets, equiv_keys, mentions, pins, postings, own_keys, strings, total_len: cur })
    }
}

/// String pool with optional deduplication for low-cardinality strings (keys, courts, pinpoints).
#[derive(Default)]
pub(crate) struct StringPool {
    pub buf: Vec<u8>,
    intern: FxHashMap<(u64, u32), Vec<(u32, u16)>>,
}

impl StringPool {
    pub fn push_raw(&mut self, s: &str) -> (u32, u16) {
        if s.is_empty() { return (0, 0); }
        let s = truncate_utf8(s, u16::MAX as usize);
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(s.as_bytes());
        (off, s.len() as u16)
    }

    pub fn intern(&mut self, s: &str) -> (u32, u16) {
        if s.is_empty() { return (0, 0); }
        let s = truncate_utf8(s, u16::MAX as usize);
        let bytes = s.as_bytes();
        let key = (fnv1a64(bytes), bytes.len() as u32);
        if let Some(list) = self.intern.get(&key) {
            for &(off, len) in list {
                let start = off as usize;
                if &self.buf[start..start + len as usize] == bytes {
                    return (off, len);
                }
            }
        }
        let off = self.buf.len() as u32;
        self.buf.extend_from_slice(bytes);
        let len = bytes.len() as u16;
        self.intern.entry(key).or_default().push((off, len));
        (off, len)
    }
}

pub(crate) fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max { return s; }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) { end -= 1; }
    &s[..end]
}

#[inline]
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ (bytes.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^ (h >> 33)
}

pub(crate) fn parse_date_yyyymmdd(date: &str) -> u32 {
    let s = date.trim();
    let b = s.as_bytes();
    if b.len() < 4 || !b[..4].iter().all(u8::is_ascii_digit) { return 0; }
    let Ok(y) = s[..4].parse::<u32>() else { return 0 };
    if !(1400..=2200).contains(&y) { return 0; }
    let m = if b.len() >= 7 && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) {
        s[5..7].parse::<u32>().ok().filter(|&m| (1..=12).contains(&m)).unwrap_or(0)
    } else { 0 };
    let d = if m > 0 && b.len() >= 10 && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit) {
        s[8..10].parse::<u32>().ok().filter(|&d| (1..=31).contains(&d)).unwrap_or(0)
    } else { 0 };
    y * 10_000 + m * 100 + d
}

pub(crate) fn format_date_yyyymmdd(packed: u32) -> Option<String> {
    if packed == 0 { return None; }
    let y = packed / 10_000;
    let m = (packed / 100) % 100;
    let d = packed % 100;
    Some(match (m, d) {
        (1..=12, 1..=31) => format!("{y:04}-{m:02}-{d:02}"),
        (1..=12, _) => format!("{y:04}-{m:02}"),
        _ => format!("{y:04}"),
    })
}

pub(crate) fn encode_form(form: Form) -> u8 {
    match form {
        Form::Full => 0,
        Form::Short => 1,
        Form::Supra => 2,
        Form::Ibid => 3,
        Form::Reference => 4,
        Form::Unknown => 5,
    }
}

pub(crate) fn decode_form(raw: u8) -> Form {
    match raw & 0x07 {
        0 => Form::Full,
        1 => Form::Short,
        2 => Form::Supra,
        3 => Form::Ibid,
        4 => Form::Reference,
        _ => Form::Unknown,
    }
}

pub(crate) fn encode_authority(auth: Authority) -> u8 {
    match auth {
        Authority::Case => 0,
        Authority::Statute => 1,
        Authority::Regulation => 2,
        Authority::Constitution => 3,
        Authority::CourtRule => 4,
        Authority::Treaty => 5,
        Authority::Bill => 6,
        Authority::Debate => 7,
        Authority::ParliamentaryPaper => 8,
        Authority::GovernmentDocument => 9,
        Authority::Journal => 10,
        Authority::Book => 11,
        Authority::BookChapter => 12,
        Authority::Webpage => 13,
        Authority::Unknown => 14,
    }
}

pub(crate) fn decode_authority(raw: u8) -> Authority {
    match raw {
        0 => Authority::Case,
        1 => Authority::Statute,
        2 => Authority::Regulation,
        3 => Authority::Constitution,
        4 => Authority::CourtRule,
        5 => Authority::Treaty,
        6 => Authority::Bill,
        7 => Authority::Debate,
        8 => Authority::ParliamentaryPaper,
        9 => Authority::GovernmentDocument,
        10 => Authority::Journal,
        11 => Authority::Book,
        12 => Authority::BookChapter,
        13 => Authority::Webpage,
        _ => Authority::Unknown,
    }
}

pub(crate) fn encode_pin_kind(kind: PinpointKind) -> u8 {
    match kind {
        PinpointKind::Paragraph => 0,
        PinpointKind::Page => 1,
        PinpointKind::Section => 2,
        PinpointKind::Subsection => 3,
        PinpointKind::Rule => 4,
        PinpointKind::Article => 5,
        PinpointKind::Schedule => 6,
        PinpointKind::Footnote => 7,
        PinpointKind::Clause => 8,
        PinpointKind::Part => 9,
        PinpointKind::Chapter => 10,
        PinpointKind::Division => 11,
        PinpointKind::Order => 12,
        PinpointKind::Regulation => 13,
        PinpointKind::Recital => 14,
        PinpointKind::Item => 15,
        PinpointKind::Preamble => 16,
    }
}

pub(crate) fn decode_pin_kind(raw: u8) -> PinpointKind {
    match raw {
        0 => PinpointKind::Paragraph,
        1 => PinpointKind::Page,
        2 => PinpointKind::Section,
        3 => PinpointKind::Subsection,
        4 => PinpointKind::Rule,
        5 => PinpointKind::Article,
        6 => PinpointKind::Schedule,
        7 => PinpointKind::Footnote,
        8 => PinpointKind::Clause,
        9 => PinpointKind::Part,
        10 => PinpointKind::Chapter,
        11 => PinpointKind::Division,
        12 => PinpointKind::Order,
        13 => PinpointKind::Regulation,
        14 => PinpointKind::Recital,
        15 => PinpointKind::Item,
        _ => PinpointKind::Preamble,
    }
}

#[inline]
pub(crate) fn is_negative_signal(kind: SignalKind) -> bool {
    matches!(
        kind,
        SignalKind::Contra
            | SignalKind::ButSee
            | SignalKind::ButCf
            | SignalKind::Distinguishing
            | SignalKind::NotFollowing
            | SignalKind::Overruling
            | SignalKind::Reversing
    )
}

#[inline] fn r_u16(b: &[u8], off: usize) -> u16 { u16::from_le_bytes([b[off], b[off + 1]]) }
#[inline] fn r_u32(b: &[u8], off: usize) -> u32 { u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]]) }
#[inline] fn r_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
}

pub(crate) fn read_header(data: &[u8]) -> Result<(Header, SectionOffsets), String> {
    if data.len() < HEADER_SIZE {
        return Err("citator index is truncated (smaller than header)".into());
    }
    if data[0..8] != MAGIC {
        return Err("not a common-law-cite citator index (invalid magic)".into());
    }
    let version = r_u32(data, 8);
    if version != VERSION {
        return Err(format!("unsupported citator index version {version} (expected {VERSION})"));
    }
    let h = Header {
        flags: r_u32(data, 12),
        engine_hash: r_u64(data, 16),
        doc_count: r_u32(data, 24),
        key_count: r_u32(data, 28),
        equiv_count: r_u32(data, 32),
        mention_count: r_u32(data, 36),
        pin_count: r_u32(data, 40),
        own_key_count: r_u32(data, 44),
        strings_len: r_u64(data, 48),
    };
    let offsets = SectionOffsets::compute(&h).ok_or_else(|| "citator index header counts overflow".to_owned())?;
    if data.len() != offsets.total_len {
        return Err(format!("citator index size mismatch: expected {} bytes, found {}", offsets.total_len, data.len()));
    }
    Ok((h, offsets))
}

#[inline]
pub(crate) fn read_doc(data: &[u8], off: usize) -> DocRec {
    DocRec {
        content_hash: r_u64(data, off),
        ext_id_off: r_u32(data, off + 8),
        ext_id_len: r_u16(data, off + 12),
        court_off: r_u32(data, off + 14),
        court_len: r_u16(data, off + 18),
        citation_off: r_u32(data, off + 20),
        citation_len: r_u16(data, off + 24),
        title_off: r_u32(data, off + 26),
        title_len: r_u16(data, off + 30),
        date: r_u32(data, off + 32),
        mentions_start: r_u32(data, off + 36),
        mentions_len: r_u32(data, off + 40),
        own_keys_start: r_u32(data, off + 44),
        own_keys_len: r_u16(data, off + 48),
        court_level: data[off + 50],
        flags: data[off + 51],
    }
}

#[inline]
pub(crate) fn read_key(data: &[u8], off: usize) -> KeyRec {
    KeyRec {
        key_off: r_u32(data, off),
        key_len: r_u16(data, off + 4),
        authority: data[off + 6],
        flags: data[off + 7],
        equiv_id: r_u32(data, off + 8),
        postings_start: r_u32(data, off + 12),
        postings_len: r_u32(data, off + 16),
        citing_docs: r_u32(data, off + 20),
        neg_mentions: r_u32(data, off + 24),
    }
}

#[inline]
pub(crate) fn read_mention(data: &[u8], off: usize) -> MentionRec {
    MentionRec {
        doc_id: r_u32(data, off),
        key_id: r_u32(data, off + 4),
        byte_start: r_u32(data, off + 8),
        byte_end: r_u32(data, off + 12),
        pins_start: r_u32(data, off + 16),
        pins_len: data[off + 20],
        form_flags: data[off + 21],
        signal: data[off + 22],
        history_signal: data[off + 23],
    }
}

#[inline]
pub(crate) fn read_pin(data: &[u8], off: usize) -> PinRec {
    PinRec {
        loc_off: r_u32(data, off),
        first_num: r_u32(data, off + 4),
        loc_len: r_u16(data, off + 8),
        kind: data[off + 10],
        flags: data[off + 11],
    }
}

#[inline]
pub(crate) fn read_u32_at(data: &[u8], base: usize, idx: usize) -> u32 {
    r_u32(data, base + idx * 4)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn write_index(
    path: &Path,
    header: &Header,
    docs: &[DocRec],
    keys: &[KeyRec],
    equiv_offsets: &[u32],
    equiv_keys: &[u32],
    mentions: &[MentionRec],
    pins: &[PinRec],
    postings: &[u32],
    own_keys: &[u32],
    strings: &[u8],
) -> io::Result<u64> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("cites.new");
    let _ = std::fs::remove_file(&tmp);
    let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);

    // Header (64 bytes)
    let mut hbuf = [0u8; HEADER_SIZE];
    hbuf[0..8].copy_from_slice(&MAGIC);
    hbuf[8..12].copy_from_slice(&VERSION.to_le_bytes());
    hbuf[12..16].copy_from_slice(&header.flags.to_le_bytes());
    hbuf[16..24].copy_from_slice(&header.engine_hash.to_le_bytes());
    hbuf[24..28].copy_from_slice(&header.doc_count.to_le_bytes());
    hbuf[28..32].copy_from_slice(&header.key_count.to_le_bytes());
    hbuf[32..36].copy_from_slice(&header.equiv_count.to_le_bytes());
    hbuf[36..40].copy_from_slice(&header.mention_count.to_le_bytes());
    hbuf[40..44].copy_from_slice(&header.pin_count.to_le_bytes());
    hbuf[44..48].copy_from_slice(&header.own_key_count.to_le_bytes());
    hbuf[48..56].copy_from_slice(&header.strings_len.to_le_bytes());
    w.write_all(&hbuf)?;

    let mut dbuf = [0u8; DOC_REC_SIZE];
    for d in docs {
        dbuf[0..8].copy_from_slice(&d.content_hash.to_le_bytes());
        dbuf[8..12].copy_from_slice(&d.ext_id_off.to_le_bytes());
        dbuf[12..14].copy_from_slice(&d.ext_id_len.to_le_bytes());
        dbuf[14..18].copy_from_slice(&d.court_off.to_le_bytes());
        dbuf[18..20].copy_from_slice(&d.court_len.to_le_bytes());
        dbuf[20..24].copy_from_slice(&d.citation_off.to_le_bytes());
        dbuf[24..26].copy_from_slice(&d.citation_len.to_le_bytes());
        dbuf[26..30].copy_from_slice(&d.title_off.to_le_bytes());
        dbuf[30..32].copy_from_slice(&d.title_len.to_le_bytes());
        dbuf[32..36].copy_from_slice(&d.date.to_le_bytes());
        dbuf[36..40].copy_from_slice(&d.mentions_start.to_le_bytes());
        dbuf[40..44].copy_from_slice(&d.mentions_len.to_le_bytes());
        dbuf[44..48].copy_from_slice(&d.own_keys_start.to_le_bytes());
        dbuf[48..50].copy_from_slice(&d.own_keys_len.to_le_bytes());
        dbuf[50] = d.court_level;
        dbuf[51] = d.flags;
        w.write_all(&dbuf)?;
    }

    let mut kbuf = [0u8; KEY_REC_SIZE];
    for k in keys {
        kbuf[0..4].copy_from_slice(&k.key_off.to_le_bytes());
        kbuf[4..6].copy_from_slice(&k.key_len.to_le_bytes());
        kbuf[6] = k.authority;
        kbuf[7] = k.flags;
        kbuf[8..12].copy_from_slice(&k.equiv_id.to_le_bytes());
        kbuf[12..16].copy_from_slice(&k.postings_start.to_le_bytes());
        kbuf[16..20].copy_from_slice(&k.postings_len.to_le_bytes());
        kbuf[20..24].copy_from_slice(&k.citing_docs.to_le_bytes());
        kbuf[24..28].copy_from_slice(&k.neg_mentions.to_le_bytes());
        w.write_all(&kbuf)?;
    }

    for &v in equiv_offsets { w.write_all(&v.to_le_bytes())?; }
    for &v in equiv_keys { w.write_all(&v.to_le_bytes())?; }

    let mut mbuf = [0u8; MENTION_REC_SIZE];
    for m in mentions {
        mbuf[0..4].copy_from_slice(&m.doc_id.to_le_bytes());
        mbuf[4..8].copy_from_slice(&m.key_id.to_le_bytes());
        mbuf[8..12].copy_from_slice(&m.byte_start.to_le_bytes());
        mbuf[12..16].copy_from_slice(&m.byte_end.to_le_bytes());
        mbuf[16..20].copy_from_slice(&m.pins_start.to_le_bytes());
        mbuf[20] = m.pins_len;
        mbuf[21] = m.form_flags;
        mbuf[22] = m.signal;
        mbuf[23] = m.history_signal;
        w.write_all(&mbuf)?;
    }

    let mut pbuf = [0u8; PIN_REC_SIZE];
    for p in pins {
        pbuf[0..4].copy_from_slice(&p.loc_off.to_le_bytes());
        pbuf[4..8].copy_from_slice(&p.first_num.to_le_bytes());
        pbuf[8..10].copy_from_slice(&p.loc_len.to_le_bytes());
        pbuf[10] = p.kind;
        pbuf[11] = p.flags;
        w.write_all(&pbuf)?;
    }

    for &v in postings { w.write_all(&v.to_le_bytes())?; }
    for &v in own_keys { w.write_all(&v.to_le_bytes())?; }
    w.write_all(strings)?;
    w.flush()?;
    drop(w);

    let bytes = std::fs::metadata(&tmp)?.len();
    if path.exists() { let _ = std::fs::remove_file(path); }
    std::fs::rename(&tmp, path)?;
    Ok(bytes)
}

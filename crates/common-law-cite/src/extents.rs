//! Host-registered work extents, keyed by prefix (before last `:`) and number.

use crate::Extent;
use legal_grammar::table::{Blob, Rows, Strings};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// A missing page or paragraph count.
const NONE: u32 = u32::MAX;
/// While registering: a page or paragraph count too large for a row.
const OVERFLOW: u32 = u32::MAX - 1;

struct Table {
    /// The sorted prefixes, as spans of one arena.
    prefixes: Vec<[u32; 2]>,
    arena: String,
    /// `[prefix, number, last page, paragraphs]` by prefix then number.
    rows: Vec<[u32; 4]>,
    /// Extents whose numbers do not fit a row.
    other: HashMap<String, (Option<u64>, Option<u64>)>,
    /// Statutes' first and last numbered sections, by key.
    sections: HashMap<String, [u64; 2]>,
}

#[derive(Clone, Copy)]
struct StaticTable {
    strings: Strings,
    prefixes: Rows,
    rows: Rows,
    sections: Rows,
    other: Rows,
}

#[derive(Clone)]
enum Store { Dynamic(Arc<Table>), Static(StaticTable) }

static REGISTERED: RwLock<Option<Store>> = RwLock::new(None);
static HAS_REGISTERED: AtomicBool = AtomicBool::new(false);

#[inline]
pub(crate) fn any_registered() -> bool { HAS_REGISTERED.load(Ordering::Relaxed) }

fn split_key(key: &str) -> Option<(&str, u32)> {
    let (prefix, number) = key.rsplit_once(':')?;
    // Only a number written as a key writes it: digits without a leading zero.
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) || (number.len() > 1 && number.starts_with('0')) { return None; }
    Some((prefix, number.parse::<u32>().ok()?))
}

fn opt_u32(value: u32) -> Option<u64> { (value != NONE).then_some(u64::from(value)) }

fn read_u64(rows: Rows, row: usize, col: usize) -> u64 { (u64::from(rows.get(row, col)) << 32) | u64::from(rows.get(row, col + 1)) }

impl Table {
    fn get(&self, key: &str) -> Option<(Option<u64>, Option<u64>)> {
        let row = split_key(key).and_then(|(prefix, number)| {
            let id = self.prefixes.binary_search_by(|&[start, end]| self.arena[start as usize..end as usize].cmp(prefix)).ok()? as u32;
            self.rows.binary_search_by(|row| (row[0], row[1]).cmp(&(id, number))).ok()});
        match row {
            Some(row) => Some((opt_u32(self.rows[row][2]), opt_u32(self.rows[row][3]))),
            None => self.other.get(key).copied(),
        }
    }
}

impl StaticTable {
    fn get(self, key: &str) -> Option<(Option<u64>, Option<u64>)> {
        if let Some((prefix, number)) = split_key(key) {
            if let Some(id) = self.prefixes.find(self.strings, 0, prefix).map(|id| id as u32) {
                let (mut low, mut high) = (0, self.rows.len());
                while low < high {
                    let mid = low + (high - low) / 2;
                    match (self.rows.get(mid, 0), self.rows.get(mid, 1)).cmp(&(id, number)) {
                        std::cmp::Ordering::Less => low = mid + 1,
                        std::cmp::Ordering::Greater => high = mid,
                        std::cmp::Ordering::Equal => return Some((opt_u32(self.rows.get(mid, 2)), opt_u32(self.rows.get(mid, 3)))),
                    }
                }
            }
        }
        let row = self.other.find(self.strings, 0, key)?;
        let lp = (self.other.get(row, 1) != 0).then(|| read_u64(self.other, row, 2));
        let p = (self.other.get(row, 4) != 0).then(|| read_u64(self.other, row, 5));
        Some((lp, p))
    }

    fn section(self, key: &str) -> Option<[u64; 2]> {
        let row = self.sections.find(self.strings, 0, key)?;
        Some([read_u64(self.sections, row, 1), read_u64(self.sections, row, 3)])
    }
}

/// Registers a pre-compiled `legal_grammar::table` extents blob in place with zero heap allocation.
pub fn register_blob(bytes: &'static [u8]) {
    let blob = Blob::new(bytes);
    let store = StaticTable { strings: blob.strings(0), prefixes: blob.rows(2, 1), rows: blob.rows(3, 4), sections: blob.rows(4, 5), other: blob.rows(5, 7) };
    *REGISTERED.write().expect("extents lock") = Some(Store::Static(store));
    HAS_REGISTERED.store(true, Ordering::Release);
}

/// Registers TSV work extents (`N` neutral, `V` reporter volume, `S` statute section range),
/// replacing any previous store. Later lines override earlier entries for the same key.
pub fn register(pack: &str) {
    let number = |value: Option<&str>| value.and_then(|value| value.parse::<u64>().ok());
    let (mut sections, mut prefixes, mut overflow, mut other) = (HashMap::new(), HashMap::new(), Vec::new(), HashMap::new());
    // Overflowing page/paragraph counts store OVERFLOW and index into `overflow`.
    let mut rows: Vec<[u32; 4]> = Vec::with_capacity(pack.bytes().filter(|&b| b == b',' || b == b'\n').count() + 1);
    for line in pack.split('\n') {
        let mut fields = line.split('\t');
        let (Some(tag), Some(a), Some(b)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if tag == "S" {
            if let Some((low, high)) = b.split_once(':').and_then(|(l, h)| Some((number(Some(l))?, number(Some(h))?))) {
                sections.insert(format!("{}:{a}", crate::key::KEY_VERSION), [low, high]);
            }
            continue;
        }
        let (prefix, list) = match tag {
            "N" => { let Some(list) = fields.next() else { continue }; (format!("{}:neutral:{b}:{a}", crate::key::KEY_VERSION), list) }
            "V" => (format!("{}:{a}", crate::key::KEY_VERSION), b),
            _ => continue,
        };
        let count = prefixes.len() as u32;
        let id = *prefixes.entry(prefix.clone()).or_insert(count);
        let mut at = 0u64;
        for entry in list.split(',') {
            let mut parts = entry.split(':');
            at += number(parts.next()).unwrap_or(0);
            let (last_page, paragraphs) = if tag == "N" {
                // As JavaScript's Number reads it: an empty count is 0.
                (None, parts.next().and_then(|c| if c.is_empty() { Some(0) } else { number(Some(c)) }))
            } else {
                let (span, paras) = (parts.next().filter(|s| !s.is_empty()), parts.next().filter(|c| !c.is_empty()));
                (span.map(|s| at + number(Some(s)).unwrap_or(0)), number(paras))
            };
            let Ok(number) = u32::try_from(at) else { other.insert(format!("{prefix}:{at}"), (last_page, paragraphs)); continue };
            let fits = |v: Option<u64>| v.map_or(Some(NONE), |v| u32::try_from(v).ok().filter(|&v| v < OVERFLOW));
            rows.push(match (fits(last_page), fits(paragraphs)) {
                (Some(lp), Some(p)) => [id, number, lp, p],
                _ => { overflow.push((last_page, paragraphs)); [id, number, OVERFLOW, overflow.len() as u32 - 1] }
            });
        }
    }
    let mut sorted: Vec<(String, u32)> = prefixes.into_iter().collect(); sorted.sort_unstable();
    let (mut ids, mut spans, mut arena) = (vec![0u32; sorted.len()], Vec::with_capacity(sorted.len()), String::new());
    for (id, (prefix, first)) in sorted.iter().enumerate() {
        ids[*first as usize] = id as u32;
        let start = arena.len() as u32; arena.push_str(prefix); spans.push([start, arena.len() as u32]);
    }
    for row in &mut rows { row[0] = ids[row[0] as usize]; }
    // The last extent for a key wins: the sort is stable.
    rows.sort_by_key(|row| (row[0], row[1]));
    let mut kept = 0;
    for index in 0..rows.len() {
        let row = rows[index];
        if rows.get(index + 1).is_some_and(|next| (next[0], next[1]) == (row[0], row[1])) { continue; }
        if row[2] == OVERFLOW { other.insert(format!("{}:{}", sorted[row[0] as usize].0, row[1]), overflow[row[3] as usize]); }
        else { rows[kept] = row; kept += 1; }
    }
    rows.truncate(kept); rows.shrink_to_fit();
    *REGISTERED.write().expect("extents lock") = Some(Store::Dynamic(Arc::new(Table { prefixes: spans, arena, rows, other, sections })));
    HAS_REGISTERED.store(true, Ordering::Release);
}

pub fn registered(key: &str) -> Option<Extent> {
    let store = REGISTERED.read().expect("extents lock").clone()?;
    let (sections, found) = match store {
        Store::Dynamic(table) => (table.sections.get(key).copied(), table.get(key)),
        Store::Static(table) => (table.section(key), table.get(key)),
    };
    let (last_page, paragraphs) = found.or(sections.map(|_| (None, None)))?;
    Some(Extent { key: key.to_owned(), last_page, paragraphs, sections })
}

/// Returns `false` if any pinpoint exceeds a registered work extent's page/paragraph/section bounds.
pub fn pinpoints_within_extent(ext: &Extent, pins: &[crate::model::Pinpoint]) -> bool {
    use crate::model::PinpointKind;
    !pins.iter().any(|pin| {
        let num = pin.last.as_deref().and_then(crate::NormalizedPin::leading_u32)
            .or_else(|| crate::NormalizedPin::leading_u32(&pin.first))
            .map(u64::from);
        num.is_some_and(|n| match pin.kind {
            PinpointKind::Page => ext.last_page.is_some_and(|m| n > m),
            PinpointKind::Paragraph => ext.paragraphs.is_some_and(|m| n > m),
            PinpointKind::Section | PinpointKind::Subsection => ext.sections.is_some_and(|[lo, hi]| n < lo || n > hi),
            _ => false,
        })
    })
}

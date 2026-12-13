//! The grammar's literal screens, worked out by the build script (build_registry.rs) into a
//! [`legal_grammar::table`] blob read in place with zero decompression or heap allocation.

use legal_grammar::table::{Blob, Rows, Strings, Words};
use std::sync::LazyLock;

const NONE: u32 = u32::MAX;

struct Literals {
    strings: Strings,
    entries: Rows,
    pool: Words,
    requirements: Rows,
}

static LITERALS: LazyLock<Literals> = LazyLock::new(|| {
    let blob = Blob::new(legal_grammar::data("grammar-literals.bin"));
    Literals {
        strings: blob.strings(0),
        entries: blob.rows(2, 10),
        requirements: blob.rows(5, 3),
        pool: blob.words(4),
    }
});

#[derive(Clone, Copy)]
pub(crate) struct Entry {
    row: usize,
    table: &'static Literals,
}

impl Entry {
    fn run(self, start_col: usize) -> Option<Vec<&'static str>> {
        let start = self.table.entries.get(self.row, start_col);
        if start == NONE { return None; }
        let len = self.table.entries.get(self.row, start_col + 1);
        Some(self.table.pool.run(start, len).map(|id| self.table.strings.get(id)).collect())
    }

    /// Alternative index, required group within that alternative, and one spelling.
    pub(crate) fn requirements(self) -> impl Iterator<Item = (usize, u32, &'static str)> {
        let start = self.table.entries.get(self.row, 8) as usize;
        let len = self.table.entries.get(self.row, 9) as usize;
        let rows = self.table.requirements;
        (start..start + len).map(move |at| (rows.get(at, 0) as usize, rows.get(at, 1),
            self.table.strings.get(rows.get(at, 2))))
    }

    pub(crate) fn linear(self) -> Option<Vec<&'static str>> { self.run(1) }
    pub(crate) fn backtracking(self) -> Option<Vec<&'static str>> { self.run(3) }
    pub(crate) fn ascii(self) -> Option<Vec<&'static str>> { self.run(5) }
    pub(crate) fn leading(self) -> Option<&'static str> {
        let id = self.table.entries.get(self.row, 7);
        (id != NONE).then(|| self.table.strings.get(id))
    }
}

/// A grammar entry's screens.
pub(crate) fn entry(id: &str) -> Entry {
    let table = &LITERALS;
    let row = table.entries.find(table.strings, 0, id).unwrap_or_else(|| panic!("unknown grammar entry: {id}"));
    Entry { row, table }
}

pub(crate) fn warm() {
    LazyLock::force(&LITERALS);
}

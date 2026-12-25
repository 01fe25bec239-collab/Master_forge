//! How many pages the rows of one request can add to the catalog at most,
//! counted before the request stages a byte.
//!
//! A table is one tree of pages, and each of its indexes is one more. The count
//! follows the way in which SQLite makes room in a tree. The page that takes a
//! new entry can be full. Then SQLite spreads the entries of up to three
//! neighbours over one page more, and the page above them gets one entry more.
//! A full root moves down, which adds a level. So one entry adds at most one page
//! for each level and one for the new level. This holds for entries shorter than
//! a ninth of a page. All rows here are, except those of the chain.
//!
//! The bound takes every page it does not know for full. It is far above the
//! usual growth, and never below the real one.
use super::*;
use catalog::sql;
use rusqlite::Connection;

/// No tree of SQLite is deeper.
const DEEPEST: u64 = 20;

/// The new pages for one entry in a tree with this many levels.
const fn one(levels: u64) -> u64 {
    levels + 1
}
/// The new pages for one row at the end of its table. What a page does not hold
/// goes to pages of its own.
const fn long(levels: u64, bytes: u64, page: u64) -> u64 {
    one(levels) + bytes.div_ceil(page - 4)
}
/// The new pages for many entries. Each of three ways to count holds, so the
/// smallest one is taken.
///
/// 1. By entry. Each adds [`one`] at most.
/// 2. By space. SQLite leaves no page that it touched below a third.
/// 3. By level. This needs entries above the leaves that are shorter than a 36th
///    of a page, which is so in every table counted here.
///    - On the leaves an entry adds one page at most.
///    - Above them SQLite spreads up to three neighbours over the least pages that
///      hold them. If these are two or more, the first is full up to one entry,
///      and then neighbours share evenly. So each is at least a third full. If it
///      is one page, all that went into it was as light, and there is one page
///      less.
///    - A page that only loses entries, because a page below it was balanced, is
///      balanced itself as soon as it falls below a third.
///    - So each page above the leaves is the root, or a third full, or stands for
///      one which was there before. A third of a page holds twelve such entries.
///      Each points to a page of its own on the level below.
///    - A level therefore gains at most a twelfth of all pages on the level below.
///      With `new` for the gain of all levels above the leaves and one page for a
///      new root: `new <= (pages + count + new) / 12 + 1`, which is
///      `new <= (pages + count + 12) / 11`.
fn many(tree: Tree, count: u64) -> u64 {
    // After a new root, the next one needs several times as many entries.
    let levels = match count {
        0 => return 0,
        1 => tree.levels,
        _ => tree.levels + 1 + u64::from(count.ilog2() / 2),
    };
    // SQLite leaves no page that it touched below a third, whatever the tree was.
    let spread = tree.pages * 4 + count.div_ceil(2) + 2 * levels;
    let above = (tree.pages + count + 12).div_ceil(11);
    (count * one(levels)).min(spread).min(count + above)
}
/// The new pages for a tree which is emptied and filled again with as many
/// entries. None of them takes more than twice its space.
fn refilled(tree: Tree, page: u64) -> u64 {
    let mut level = match tree.held * 2 {
        held if held <= page => 1,
        held => (held * 3).div_ceil(page) + 1,
    };
    let mut pages = level;
    while level > 1 {
        level = level / 3 + 1;
        pages += level;
    }
    pages.saturating_sub(tree.pages)
}

/// The longest row of the chain that the least closing space holds. A request of
/// any length may close work only up to this one.
pub(crate) const CLOSING_ROW: u64 = 1024;
/// The least closing space holds the new pages of one stop: its row in the chain
/// and its delivery, which is inserted and then changed. The ledger of a small
/// scope is written again into its own pages.
pub(super) const LEAST_CLOSING: u64 = {
    const PAGE: u64 = 4096;
    (1 + long(DEEPEST, CLOSING_ROW, PAGE) + 2 * one(DEEPEST)) * PAGE
};

#[derive(Clone, Copy)]
struct Tree {
    pages: u64,
    levels: u64,
    /// The bytes in use on these pages.
    held: u64,
}

/// The pages which a request can add at most, as counted so far.
pub(crate) struct Growth<'a> {
    db: &'a Connection,
    page: u64,
    pages: u64,
}
impl<'a> Growth<'a> {
    pub(super) fn new(db: &'a Connection) -> Result<Self> {
        let page = |r: &rusqlite::Row<'_>| r.get::<_, i64>(0).map(|n| n as u64);
        Ok(Self {
            db,
            page: db.query_row("PRAGMA page_size", [], page).map_err(sql)?,
            // SQLite leaves out the one page at the first GiB of a file.
            pages: 1,
        })
    }
    /// The table and all of its indexes.
    fn trees(&self, table: &str) -> Result<Vec<Tree>> {
        let mut query = self
            .db
            .prepare(
                "SELECT count(*), max(length(path)-length(replace(path,'/',''))),
            sum(pgsize-unused) FROM sqlite_schema m CROSS JOIN dbstat s ON s.name=m.name
            WHERE m.tbl_name=? AND m.rootpage>0 GROUP BY m.name",
            )
            .map_err(sql)?;
        let trees = query
            .query_map([table], |r| {
                let value = |i| r.get::<_, i64>(i).map(|n| n as u64);
                Ok(Tree {
                    pages: value(0)?,
                    levels: value(1)?,
                    held: value(2)?,
                })
            })
            .map_err(sql)?;
        trees.collect::<rusqlite::Result<_>>().map_err(sql)
    }
    /// This many short rows, each with an entry in every index of its table.
    pub(crate) fn rows(&mut self, table: &str, count: u64) -> Result<()> {
        #[cfg(test)]
        tests::growth::counted(table, count);
        for tree in self.trees(table)? {
            self.pages += many(tree, count);
        }
        Ok(())
    }
    /// One row of any length at the end of a table without an index.
    pub(crate) fn long_row(&mut self, table: &str, bytes: u64) -> Result<()> {
        #[cfg(test)]
        tests::growth::counted(table, bytes);
        for tree in self.trees(table)? {
            self.pages += long(tree.levels, bytes, self.page);
        }
        Ok(())
    }
    /// A table which is written again with the same number of rows.
    pub(crate) fn refilled(&mut self, table: &str) -> Result<()> {
        #[cfg(test)]
        tests::growth::counted(table, 0);
        for tree in self.trees(table)? {
            self.pages += refilled(tree, self.page);
        }
        Ok(())
    }
    /// The rows which register and pin this many objects.
    pub(super) fn objects(&mut self, count: u64) -> Result<()> {
        for table in ["object", "identity_decision", "pin"] {
            self.rows(table, count)?;
        }
        Ok(())
    }
    pub(super) fn bytes(&self) -> u64 {
        self.pages.saturating_mul(self.page)
    }
}

/// The three formulas against numbers worked out by hand. The other tests compare
/// them with real tables, which do not reach every part of them.
#[cfg(test)]
#[test]
fn the_formulas_give_the_numbers_worked_out_by_hand() {
    let tree = |pages, levels, held| Tree {
        pages,
        levels,
        held,
    };
    // One entry: a page for each of three levels and one for a new root.
    assert_eq!(many(tree(500, 3, 0), 1), 4);
    assert_eq!(many(tree(500, 3, 0), 0), 0);
    // By entry. Four more can bring a second new level: 4 * (3 + 1 + 1 + 1).
    assert_eq!(many(tree(500, 3, 0), 4), 24);
    // By space, from one page: 1 * 4 + 1000 / 2 + 2 * (1 + 1 + 4).
    assert_eq!(many(tree(1, 1, 0), 1000), 516);
    // By level: 200 leaves, and (500 + 200 + 12) / 11 above them.
    assert_eq!(many(tree(500, 3, 0), 200), 200 + 65);
    // Written again. 100 pages of content are 200 at twice the space, and 601 if
    // each is a third full. Above them 201, 68, 23, 8, 3, 2 and 1.
    assert_eq!(refilled(tree(0, 3, 100 * 4096), 4096), 907);
    assert_eq!(refilled(tree(107, 3, 100 * 4096), 4096), 800);
    assert_eq!(refilled(tree(1, 1, 2048), 4096), 0);
    // 5,000 bytes need two pages beside the one for each level and a new root.
    assert_eq!(long(3, 5_000, 4096), 6);
    assert_eq!(LEAST_CLOSING, 65 * 4096);
}

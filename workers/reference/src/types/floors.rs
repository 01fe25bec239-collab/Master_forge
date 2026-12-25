//! Which narrow floats have to be kept in f32. A state, the carry of a scan and a
//! running sum have this floor (3385, 3548). The registry writes the floor in the
//! type, and most operations and every region port take only equal types, so a
//! floor holds for all values that are tied together in this way. A program does
//! not write it. This pass finds it by the same ties, to count the bytes that the
//! registry counts.
use super::{Full, Table};
use std::collections::HashMap;

/// A value and all that are tied to it, also those of another shape. A tuple opens
/// its parts when one is asked for, since two parts of one type are still different
/// values.
struct Term {
    /// Itself, or a term that stands for it.
    up: usize,
    ty: usize,
    parts: Option<Vec<usize>>,
    /// One of them has no possible size in f32.
    wide: bool,
    kept: bool,
}
#[derive(Default)]
pub(super) struct Floors {
    /// Off as long as no type of the program is so large that a floor counts.
    pub on: bool,
    terms: Vec<Term>,
    /// A type that is kept in f32 has no possible size.
    pub beyond: bool,
    /// New terms and parts, for the fuel.
    pub work: usize,
}
/// Stands for every value without narrow floats.
const NONE: usize = 0;

impl Floors {
    pub fn new(on: bool) -> Self {
        let mut floors = Self {
            on,
            ..Self::default()
        };
        floors.push(NONE, None, false);
        floors
    }
    fn push(&mut self, ty: usize, parts: Option<Vec<usize>>, wide: bool) -> usize {
        let up = self.terms.len();
        self.work += 1 + parts.as_ref().map_or(0, Vec::len);
        self.terms.push(Term {
            up,
            ty,
            parts,
            wide,
            kept: false,
        });
        up
    }
    fn find(&mut self, mut at: usize) -> usize {
        while self.terms[at].up != at {
            let up = self.terms[at].up;
            self.terms[at].up = self.terms[up].up;
            at = up
        }
        at
    }
    /// A new value of this type.
    pub fn value(&mut self, table: &Table, ty: usize) -> usize {
        if !self.on || !table.rows[ty].narrow {
            return NONE;
        }
        self.push(ty, None, table.rows[ty].wide)
    }
    pub fn tuple(&mut self, table: &Table, ty: usize, parts: &[usize]) -> usize {
        let at = self.value(table, ty);
        if at != NONE {
            self.work += parts.len();
            self.terms[at].parts = Some(parts.to_vec())
        }
        at
    }
    pub fn part(&mut self, table: &Table, at: usize, part: usize) -> usize {
        let at = self.find(at);
        if at == NONE {
            return NONE;
        }
        let Term { ty, kept, .. } = self.terms[at];
        let Full::Tuple(types) = &table.rows[ty].full else {
            return NONE;
        };
        if self.terms[at].parts.is_none() {
            let parts: Vec<_> = types.iter().map(|&ty| self.value(table, ty)).collect();
            if kept {
                parts.iter().for_each(|&part| self.keep(part))
            }
            self.work += parts.len();
            self.terms[at].parts = Some(parts)
        }
        let parts = self.terms[at].parts.as_ref();
        parts.and_then(|v| v.get(part)).copied().unwrap_or(NONE)
    }
    /// All floats in this value have the floor.
    pub fn keep(&mut self, at: usize) {
        let at = self.find(at);
        if at == NONE || std::mem::replace(&mut self.terms[at].kept, true) {
            return;
        }
        self.beyond |= self.terms[at].wide;
        for part in self.terms[at].parts.clone().unwrap_or_default() {
            self.keep(part)
        }
    }
    /// These two have one type, also in the registry.
    pub fn tie(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a == b || a == NONE || b == NONE {
            return;
        }
        self.terms[b].up = a;
        self.terms[a].wide |= self.terms[b].wide;
        let kept = [a, b].map(|at| self.terms[at].kept);
        if let Some(parts) = self.terms[b].parts.take() {
            let others = self.terms[a].parts.clone().unwrap_or_default();
            for (&x, y) in parts.iter().zip(others) {
                self.tie(x, y)
            }
            self.terms[a].parts = Some(parts)
        }
        if kept[0] != kept[1] {
            self.terms[a].kept = false;
            self.keep(a)
        }
    }
    /// The same value for another use of its region. The copies in the map belong
    /// to one use. Each use can be a region of its own in the registry.
    pub fn again(&mut self, copies: &mut HashMap<usize, usize>, at: usize) -> usize {
        let at = self.find(at);
        if at == NONE {
            return NONE;
        }
        if let Some(&copy) = copies.get(&at) {
            return copy;
        }
        let Term { ty, wide, kept, .. } = self.terms[at];
        let parts = self.terms[at].parts.clone();
        let parts = parts.map(|v| v.into_iter().map(|at| self.again(copies, at)).collect());
        let copy = self.push(ty, parts, wide);
        self.terms[copy].kept = kept;
        copies.insert(at, copy);
        copy
    }
}

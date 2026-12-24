use crate::Error;
use crate::lengths::Answer;
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DType {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
    F8E4M3,
    F8E5M2,
    F16,
    BF16,
    F32,
    F64,
}

impl DType {
    pub fn bits(self) -> u8 {
        use DType::*;
        match self {
            Bool => 1,
            U8 | I8 | F8E4M3 | F8E5M2 => 8,
            U16 | I16 | F16 | BF16 => 16,
            U32 | I32 | F32 => 32,
            U64 | I64 | F64 => 64,
        }
    }
    pub fn floating(self) -> bool {
        use DType::*;
        matches!(self, F8E4M3 | F8E5M2 | F16 | BF16 | F32 | F64)
    }
    /// The two 8-bit formats, and half and bfloat16, are incomparable.
    pub fn with_floor(self, floor: Self) -> Result<Self, Error> {
        if !self.floating() || !floor.floating() {
            return Err(Error::Invalid("apply precision floors to floats only"));
        }
        Ok(match self.bits().cmp(&floor.bits()) {
            std::cmp::Ordering::Equal if self != floor => Self::F32,
            std::cmp::Ordering::Less => floor,
            _ => self,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FloatBits {
    format: DType,
    word: u64,
}
impl FloatBits {
    pub fn new(format: DType, word: u64) -> Result<Self, Error> {
        if !format.floating() || word.checked_shr(format.bits().into()).unwrap_or(0) != 0 {
            return Err(Error::Invalid(
                "use exactly the declared float format's bits",
            ));
        }
        Ok(Self { format, word })
    }
    pub fn bits(self) -> u64 {
        self.word
    }
    pub fn format(self) -> DType {
        self.format
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Dim {
    Var(String),
    Lit(u32),
    Add(Box<Dim>, Box<Dim>),
    Scale(i64, Box<Dim>),
    FloorDiv(Box<Dim>, NonZeroU64),
    Mod(Box<Dim>, NonZeroU64),
    /// Both factors have a declared inclusive finite range.
    Product(BoundedDim, BoundedDim),
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BoundedDim {
    pub name: String,
    pub min: u32,
    pub max: u32,
}
impl Dim {
    fn divisor(n: i64) -> Result<NonZeroU64, Error> {
        u64::try_from(n)
            .ok()
            .and_then(NonZeroU64::new)
            .ok_or(Error::Invalid(
                "dimension divisor must be a positive integer literal",
            ))
    }
    pub fn floor_div(self, n: i64) -> Result<Self, Error> {
        Ok(Self::FloorDiv(Box::new(self), Self::divisor(n)?))
    }
    pub fn modulo(self, n: i64) -> Result<Self, Error> {
        Ok(Self::Mod(Box::new(self), Self::divisor(n)?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Precision {
    pub requested: DType,
    pub floor: Option<DType>,
    pub unit: Option<String>,
}
impl Precision {
    pub fn selected(&self) -> Result<DType, Error> {
        match self.floor {
            None => Ok(self.requested),
            Some(f) => self.requested.with_floor(f),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Tensor(Precision, Vec<Dim>),
    Scalar(Precision),
    Key(String, u16),
    Token(String),
    State(Box<Type>),
    Tuple(Vec<Type>),
    Term(String),
    Set(Box<Type>),
    Opaque(String, [u8; 32]),
    Dist(Box<Type>),
}
impl Type {
    pub fn f32(dims: impl Into<Vec<Dim>>) -> Self {
        Self::Tensor(
            Precision {
                requested: DType::F32,
                floor: None,
                unit: None,
            },
            dims.into(),
        )
    }
}

impl Dim {
    /// Evaluate a concrete specialization. Missing variables remain unresolved.
    /// Intermediate affine expressions may be signed, final extents may not.
    pub fn extent(
        &self,
        bindings: &std::collections::BTreeMap<String, u32>,
    ) -> Result<Option<u64>, Error> {
        self.depth_check(1)?;
        self.normalized_value(bindings)?
            .map(|v| {
                u64::try_from(v)
                    .map_err(|_| Error::Invalid("dimension extent must be nonnegative and fit u64"))
            })
            .transpose()
    }
    // Preserve signed intermediates even when an unbound variable cancels.
    // Only the outer extent must be nonnegative.
    fn normalized_value(
        &self,
        bindings: &std::collections::BTreeMap<String, u32>,
    ) -> Result<Option<i128>, Error> {
        if let Some(value) = self.value(bindings)? {
            return Ok(Some(value));
        }
        let mut form = Affine::default();
        Ok((form.add(self, 1, bindings)? && form.coefficients.is_empty()).then_some(form.constant))
    }

    fn value(&self, b: &std::collections::BTreeMap<String, u32>) -> Result<Option<i128>, Error> {
        let bounded = |v: &BoundedDim| -> Result<Option<i128>, Error> {
            match b.get(&v.name) {
                Some(x) if !(v.min..=v.max).contains(x) => {
                    Err(Error::Invalid("dimension lies outside its declared range"))
                }
                x => Ok(x.copied().map(i128::from)),
            }
        };
        Ok(match self {
            Self::Lit(n) => Some(i128::from(*n)),
            Self::Var(s) => b.get(s).copied().map(i128::from),
            Self::Scale(n, d) => d
                .value(b)?
                .map(|v| v.checked_mul(i128::from(*n)).ok_or(Error::Limit))
                .transpose()?,
            Self::Add(x, y) => x
                .value(b)?
                .zip(y.value(b)?)
                .map(|(x, y)| x.checked_add(y).ok_or(Error::Limit))
                .transpose()?,
            Self::Product(x, y) => bounded(x)?.zip(bounded(y)?).map(|(x, y)| x * y),
            Self::FloorDiv(v, d) => v.value(b)?.map(|x| x.div_euclid(i128::from(d.get()))),
            Self::Mod(v, d) => v.value(b)?.map(|x| x.rem_euclid(i128::from(d.get()))),
        })
    }
}

/// Bound user-built type trees before any clone, hash, validation or accounting.
/// The segment grammar itself only admits flat tensors.
pub const MAX_TYPE_DEPTH: usize = 64;
impl Dim {
    pub(crate) fn depth_check(&self, depth: usize) -> Result<(), Error> {
        let mut todo = vec![(self, depth)];
        while let Some((d, n)) = todo.pop() {
            if n > MAX_TYPE_DEPTH {
                return Err(Error::Limit);
            }
            match d {
                Self::Add(a, b) => todo.extend([(&**a, n + 1), (&**b, n + 1)]),
                Self::Scale(_, x) | Self::Mod(x, _) | Self::FloorDiv(x, _) => todo.push((x, n + 1)),
                _ => (),
            }
        }
        Ok(())
    }
}
impl Type {
    pub(crate) fn depth_check(&self) -> Result<(), Error> {
        let mut todo = vec![(self, 1)];
        while let Some((ty, n)) = todo.pop() {
            if n > MAX_TYPE_DEPTH {
                return Err(Error::Limit);
            }
            match ty {
                Self::Tuple(v) => todo.extend(v.iter().map(|t| (t, n + 1))),
                Self::State(x) | Self::Set(x) | Self::Dist(x) => todo.push((x, n + 1)),
                Self::Tensor(_, dims) => {
                    for d in dims {
                        d.depth_check(n + 1)?
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
    pub(crate) fn compatible(&self, other: &Self) -> bool {
        self.compatible_by(other, &|a, b| Answer::plain(a.equivalent(b))) == Answer::Yes(())
    }
    /// Whether they agree as they are written. If not, the facts about their lengths may
    /// still say so.
    pub(crate) fn written(&self, other: &Self) -> Answer {
        self.compatible_by(other, &|a, b| {
            if a.equivalent(b) {
                Answer::Yes(())
            } else {
                Answer::Unknown
            }
        })
    }
    /// The same with another rule for the sizes.
    pub(crate) fn compatible_by(
        &self,
        other: &Self,
        size: &impl Fn(&Dim, &Dim) -> Answer,
    ) -> Answer {
        match (self, other) {
            (Self::Tensor(a, x), Self::Tensor(b, y)) if a == b && x.len() == y.len() => {
                Answer::all(x.iter().zip(y).map(|(l, r)| size(l, r)))
            }
            (Self::Tuple(x), Self::Tuple(y)) if x.len() == y.len() => {
                Answer::all(x.iter().zip(y).map(|(l, r)| l.compatible_by(r, size)))
            }
            (Self::State(x), Self::State(y))
            | (Self::Set(x), Self::Set(y))
            | (Self::Dist(x), Self::Dist(y)) => x.compatible_by(y, size),
            _ => Answer::plain(self == other),
        }
    }
}

impl Type {
    // On a depth refusal do not let recursive drop walk the rejected tree.
    pub(crate) fn discard(self) {
        let mut types = vec![self];
        let mut dims = vec![];
        while let Some(t) = types.pop() {
            match t {
                Type::Tuple(v) => types.extend(v),
                Type::Tensor(_, v) => dims.extend(v),
                Type::State(v) | Type::Set(v) | Type::Dist(v) => types.push(*v),
                _ => (),
            }
        }
        while let Some(d) = dims.pop() {
            match d {
                Dim::Add(a, b) => dims.extend([*a, *b]),
                Dim::Mod(a, _) | Dim::FloorDiv(a, _) | Dim::Scale(_, a) => dims.push(*a),
                _ => (),
            }
        }
    }
}

// Signed affine comparison only. Overflow or a genuinely nonlinear term
// leaves the equality undecided, never equal by cancellation of errors.
#[derive(Default, PartialEq)]
struct Affine<'a> {
    constant: i128,
    coefficients: std::collections::BTreeMap<&'a str, i128>,
}
impl<'a> Affine<'a> {
    fn add(
        &mut self,
        d: &'a Dim,
        scale: i128,
        bindings: &std::collections::BTreeMap<String, u32>,
    ) -> Result<bool, Error> {
        match d {
            Dim::Var(name) if !bindings.contains_key(name) => {
                let entry = self.coefficients.entry(name).or_default();
                *entry = entry.checked_add(scale).ok_or(Error::Limit)?;
                if *entry == 0 {
                    self.coefficients.remove(name.as_str());
                }
            }
            Dim::Add(x, y) => {
                return Ok(self.add(x, scale, bindings)? && self.add(y, scale, bindings)?);
            }
            Dim::Scale(n, x) => {
                return self.add(
                    x,
                    scale.checked_mul(i128::from(*n)).ok_or(Error::Limit)?,
                    bindings,
                );
            }
            Dim::FloorDiv(x, k) if k.get() == 1 => return self.add(x, scale, bindings),
            Dim::Mod(_, k) if k.get() == 1 => (),
            _ => {
                let value = match d {
                    Dim::FloorDiv(x, k) => x
                        .normalized_value(bindings)?
                        .map(|v| v.div_euclid(i128::from(k.get()))),
                    Dim::Mod(x, k) => x
                        .normalized_value(bindings)?
                        .map(|v| v.rem_euclid(i128::from(k.get()))),
                    _ => d.value(bindings)?,
                };
                let Some(value) = value else {
                    return Ok(false);
                };
                self.constant = self
                    .constant
                    .checked_add(value.checked_mul(scale).ok_or(Error::Limit)?)
                    .ok_or(Error::Limit)?;
            }
        }
        Ok(true)
    }
}
impl Dim {
    /// This size as a positive number and the size to multiply it with.
    pub(crate) fn apart(&self) -> (u64, Self) {
        let mut form = Affine::default();
        if form.add(self, 1, &Default::default()) != Ok(true) {
            let part = |k: i64, x: &Self| {
                let (n, rest) = x.apart();
                Some((n.checked_mul(k.try_into().ok()?)?, rest)).filter(|x| x.0 > 0)
            };
            let parts = match self {
                Self::Scale(k, x) => part(*k, x),
                _ => None,
            };
            return parts.unwrap_or_else(|| (1, self.clone()));
        }
        let terms = form.coefficients.iter();
        let mut terms: Vec<_> = terms.map(|(&v, &n)| (n, Self::Var(v.into()))).collect();
        terms.push((form.constant, Self::Lit(1)));
        let divisor = terms.iter().fold(0, |mut a, (n, _)| {
            let mut b = n.unsigned_abs();
            while b != 0 {
                (a, b) = (b, a % b)
            }
            a
        });
        if divisor < 2 {
            return (1, self.clone());
        }
        let term = |(n, d): (i128, Self)| {
            let n = n / i128::try_from(divisor).ok()?;
            Some(match i64::try_from(n).ok()? {
                1 => d,
                n => Self::Scale(n, Box::new(d)),
            })
        };
        let terms = terms.into_iter().filter(|(n, _)| *n != 0).map(term);
        let rest = terms.reduce(|a, b| Some(Self::Add(Box::new(a?), Box::new(b?))));
        let parts = u64::try_from(divisor).ok().zip(rest.flatten());
        parts.unwrap_or_else(|| (1, self.clone()))
    }
    pub(crate) fn equivalent(&self, other: &Self) -> bool {
        if self == other {
            return true;
        }
        let (mut a, mut b) = (Affine::default(), Affine::default());
        let empty = Default::default();
        if a.add(self, 1, &empty) == Ok(true) && b.add(other, 1, &empty) == Ok(true) {
            return a == b;
        }
        // Strip identities even when the remaining expression is nonlinear.
        fn reduced(mut d: &Dim) -> &Dim {
            loop {
                d = match d {
                    Dim::Scale(1, x) => x,
                    Dim::FloorDiv(x, k) if k.get() == 1 => x,
                    Dim::Add(x, y) if matches!(**y, Dim::Lit(0)) => x,
                    Dim::Add(x, y) if matches!(**x, Dim::Lit(0)) => y,
                    _ => return d,
                }
            }
        }
        let (a, b) = (reduced(self), reduced(other));
        match (a, b) {
            (Self::Add(x, y), Self::Add(u, v)) => x.equivalent(u) && y.equivalent(v),
            (Self::Scale(m, x), Self::Scale(n, y)) => m == n && x.equivalent(y),
            (Self::FloorDiv(x, m), Self::FloorDiv(y, n)) | (Self::Mod(x, m), Self::Mod(y, n)) => {
                m == n && x.equivalent(y)
            }
            _ => a == b,
        }
    }
}

/// A lowering must implement the chosen format, including its rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub request: DType,
    pub floor: Option<DType>,
    pub selected: DType,
}
impl Precision {
    pub fn selection(&self) -> Result<Selection, Error> {
        Ok(Selection {
            request: self.requested,
            floor: self.floor,
            selected: self.selected()?,
        })
    }
}
impl Selection {
    pub fn promoted(self) -> bool {
        self.selected != self.request
    }
    pub fn check_lowering(self, actual: DType) -> Result<(), Error> {
        if actual != self.selected
            || (Precision {
                requested: self.request,
                floor: self.floor,
                unit: None,
            })
            .selected()?
                != actual
        {
            return Err(Error::Unsupported(
                "choose a lowering with the selected precision",
            ));
        }
        Ok(())
    }
}

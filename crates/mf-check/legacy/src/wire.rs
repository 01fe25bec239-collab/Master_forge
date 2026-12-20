//! §54.5 (N) byte boundary. Tensor words stay packed until their field is reached.
use num_bigint::BigInt as Z;
use num_rational::BigRational as Q;
use num_traits::{One, Signed, ToPrimitive, Zero};
use std::{collections::BTreeMap, sync::Arc};

pub const LIMIT: usize = 1 << 20;
const CAP: usize = 1 << 30;
pub type Map = BTreeMap<String, Value>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    X,
    Null,
    Bool(bool),
    Int(Z),
    Ratio(Q),
    Text(String),
    Bytes(Arc<[u8]>),
    List(Vec<Value>),
    Map(Map),
    Tensor(Tensor),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tensor {
    pub(crate) dtype: String,
    pub(crate) shape: Vec<Z>,
    pub(crate) data: Arc<[u8]>,
    width: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    Frame,
    Canonical,
    Depth,
    Budget,
    Dtype,
    Size,
}
type Result<T> = std::result::Result<T, WireError>;
use WireError::*;

pub fn format(name: &str) -> Option<(usize, usize)> {
    match name {
        "float16" => Some((5, 10)),
        "bfloat16" => Some((8, 7)),
        "float32" => Some((8, 23)),
        "float64" => Some((11, 52)),
        _ => None,
    }
}
pub fn integer(name: &str) -> bool {
    matches!(
        name,
        "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16" | "uint32" | "uint64"
    )
}
pub fn elements(shape: &[Z]) -> usize {
    if shape.iter().any(Zero::is_zero) {
        return 0;
    }
    shape.iter().fold(1usize, |a, n| {
        a.saturating_mul(n.to_usize().unwrap_or(usize::MAX))
            .min(CAP + 1)
    })
}
pub(crate) fn float(bits: u64, (e, m): (usize, usize)) -> Option<Q> {
    let max = (1 << e) - 1;
    let exponent = (bits >> m) & max;
    if exponent == max {
        return None;
    }
    let frac = bits & ((1 << m) - 1);
    let mantissa = Z::from(if exponent == 0 { frac } else { frac | (1 << m) });
    let signed = if bits >> (m + e) == 0 {
        mantissa
    } else {
        -mantissa
    };
    let scale = (exponent.max(1) as i32) + 1 - (1 << (e - 1)) - m as i32;
    Some(if scale >= 0 {
        Q::from_integer(signed << scale as usize)
    } else {
        Q::new(signed, Z::one() << scale.unsigned_abs() as usize)
    })
}
pub(crate) fn word(raw: &[u8]) -> u64 {
    raw.iter()
        .rev()
        .fold(0, |acc, &w| (acc << 8) | u64::from(w))
}
impl Tensor {
    fn new(dtype: String, shape: Vec<Z>, data: &[u8]) -> Result<Self> {
        let width = match dtype.as_str() {
            "bool" | "int8" | "uint8" => 1,
            "int16" | "uint16" | "float16" | "bfloat16" => 2,
            "int32" | "uint32" | "float32" => 4,
            "int64" | "uint64" | "float64" => 8,
            _ => return Err(Dtype),
        };
        if data.len() > CAP || data.len() != elements(&shape) * width {
            return Err(Size);
        }
        if dtype == "bool" && data.iter().any(|&w| w > 1) {
            return Err(Canonical);
        }
        if let Some((e, m)) = format(&dtype) {
            let sign = 1u64 << (m + e);
            let inf = sign - (1 << m);
            for b in data.chunks_exact(width) {
                let w = word(b);
                if w == sign || (w & (sign - 1) > inf && w != inf + (1 << (m - 1))) {
                    return Err(Canonical);
                }
            }
        }
        Ok(Self {
            dtype,
            shape,
            data: Arc::from(data),
            width,
        })
    }
    pub(crate) fn size(&self) -> usize {
        self.data.len() / self.width
    }
    pub(crate) fn numbers(&self) -> Option<Vec<Q>> {
        if self.size() > LIMIT || self.dtype == "bool" {
            return None;
        }
        let layout = format(&self.dtype);
        self.data
            .chunks_exact(self.width)
            .map(|b| match layout {
                Some(f) => float(word(b), f),
                None => Some(Q::from_integer(self.int_word(b))),
            })
            .collect()
    }
    fn int_word(&self, b: &[u8]) -> Z {
        if self.dtype.starts_with('u') {
            Z::from(word(b))
        } else {
            Z::from_signed_bytes_le(b)
        }
    }
    pub(crate) fn ints(&self) -> Option<Vec<Z>> {
        (integer(&self.dtype) && self.size() <= LIMIT).then(|| {
            self.data
                .chunks_exact(self.width)
                .map(|b| self.int_word(b))
                .collect()
        })
    }
}
fn take<'a>(src: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (a, b) = src.split_at_checked(n).ok_or(Frame)?;
    *src = b;
    Ok(a)
}
fn frame<'a>(src: &mut &'a [u8]) -> Result<(u8, &'a [u8])> {
    let h = take(src, 9)?;
    let n = u64::from_be_bytes(h[1..].try_into().map_err(|_| Frame)?);
    Ok((h[0], take(src, usize::try_from(n).map_err(|_| Size)?)?))
}
fn tagged<'a>(src: &mut &'a [u8], tag: u8) -> Result<&'a [u8]> {
    let (t, b) = frame(src)?;
    if t != tag {
        return Err(Frame);
    }
    Ok(b)
}
fn text(b: &[u8]) -> Result<String> {
    String::from_utf8(b.to_vec()).map_err(|_| Canonical)
}
fn int(b: &[u8]) -> Result<Z> {
    if b.is_empty() || (b.len() > 1 && ((b[0] == 0 && b[1] < 128) || (b[0] == 255 && b[1] >= 128)))
    {
        return Err(Canonical);
    }
    Ok(Z::from_signed_bytes_be(b))
}
fn parse(src: &mut &[u8], depth: usize, budget: &mut usize) -> Result<Value> {
    *budget = budget.checked_sub(1).ok_or(Budget)?;
    let (tag, mut b) = frame(src)?;
    if depth >= 4 && matches!(tag, b'l' | b'm') {
        return Err(Depth);
    }
    let value = match tag {
        b'n' if b.is_empty() => Value::Null,
        b'x' if b.is_empty() => Value::X,
        b'b' if matches!(b, [0] | [1]) => Value::Bool(b[0] == 1),
        b'i' => Value::Int(int(b)?),
        b's' => Value::Text(text(b)?),
        b'y' => Value::Bytes(b.into()),
        b'q' => {
            let p = int(tagged(&mut b, b'i')?)?;
            let q = int(tagged(&mut b, b'i')?)?;
            if !b.is_empty() || !q.is_positive() {
                return Err(Canonical);
            }
            let value = Q::new(p, q.clone());
            if value.denom() != &q {
                return Err(Canonical);
            }
            Value::Ratio(value)
        }
        b'l' => {
            let mut v = Vec::new();
            while !b.is_empty() {
                v.push(parse(&mut b, depth + 1, budget)?)
            }
            Value::List(v)
        }
        b'm' => {
            let mut map = Map::new();
            while !b.is_empty() {
                let name = text(tagged(&mut b, b's')?)?;
                if map.last_key_value().is_some_and(|(k, _)| k >= &name) {
                    return Err(Canonical);
                }
                if depth == 0 {
                    *budget = LIMIT;
                }
                map.insert(name, parse(&mut b, depth + 1, budget)?);
            }
            Value::Map(map)
        }
        b't' => {
            let dtype = text(tagged(&mut b, b's')?)?;
            let mut dims = tagged(&mut b, b'l')?;
            let mut shape = Vec::new();
            while !dims.is_empty() {
                let n = int(tagged(&mut dims, b'i')?)?;
                if n.is_negative() {
                    return Err(Size);
                }
                shape.push(n);
            }
            let data = tagged(&mut b, b'y')?;
            if !b.is_empty() {
                return Err(Frame);
            }
            Value::Tensor(Tensor::new(dtype, shape, data)?)
        }
        _ => return Err(Frame),
    };
    Ok(value)
}
pub fn decode(mut b: &[u8]) -> Result<Value> {
    let mut budget = LIMIT;
    let value = parse(&mut b, 0, &mut budget)?;
    if b.is_empty() { Ok(value) } else { Err(Frame) }
}
pub(crate) fn header(tag: u8, len: usize) -> [u8; 9] {
    let mut bytes = [tag; 9];
    bytes[1..].copy_from_slice(&(len as u64).to_be_bytes());
    bytes
}
pub(crate) fn atom(out: &mut Vec<u8>, t: u8, b: &[u8]) {
    out.extend(header(t, b.len()));
    out.extend(b)
}
pub(crate) fn wrap(out: &mut Vec<u8>, t: u8, write: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.extend([t; 9]);
    write(out);
    let n = out.len() - at - 9;
    out[at..at + 9].copy_from_slice(&header(t, n));
}
impl Value {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![];
        self.write(&mut out);
        out
    }
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        let number = |o: &mut Vec<u8>, n: &Z| atom(o, b'i', &n.to_signed_bytes_be());
        match self {
            Self::X => atom(out, b'x', &[]),
            Self::Null => atom(out, b'n', &[]),
            Self::Bool(v) => atom(out, b'b', &[*v as u8]),
            Self::Int(n) => number(out, n),
            Self::Ratio(q) => wrap(out, b'q', |o| {
                number(o, q.numer());
                number(o, q.denom())
            }),
            Self::Text(s) => atom(out, b's', s.as_bytes()),
            Self::Bytes(b) => atom(out, b'y', b),
            Self::List(v) => wrap(out, b'l', |o| {
                for x in v {
                    x.write(o)
                }
            }),
            Self::Map(v) => wrap(out, b'm', |o| {
                for (k, x) in v {
                    atom(o, b's', k.as_bytes());
                    x.write(o)
                }
            }),
            Self::Tensor(t) => wrap(out, b't', |o| {
                atom(o, b's', t.dtype.as_bytes());
                wrap(o, b'l', |o| {
                    for n in &t.shape {
                        number(o, n)
                    }
                });
                atom(o, b'y', &t.data)
            }),
        }
    }
    pub(crate) fn int(&self) -> Option<&Z> {
        if let Self::Int(z) = self {
            Some(z)
        } else {
            None
        }
    }
    pub(crate) fn text(&self) -> Option<&str> {
        if let Self::Text(s) = self {
            Some(s)
        } else {
            None
        }
    }
    pub(crate) fn tensor(&self) -> Option<&Tensor> {
        if let Self::Tensor(t) = self {
            Some(t)
        } else {
            None
        }
    }
    pub(crate) fn list(&self) -> Option<&[Value]> {
        if let Self::List(v) = self {
            Some(v)
        } else {
            None
        }
    }
    pub(crate) fn map(&self) -> Option<&Map> {
        if let Self::Map(v) = self {
            Some(v)
        } else {
            None
        }
    }
}

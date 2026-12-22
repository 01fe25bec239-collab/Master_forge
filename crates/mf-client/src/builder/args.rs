//! Exact text arguments shared by the helper and the source writer.
use super::*;
pub trait Field: Sized {
    type View<'a>;
    fn read(v: &Value) -> Option<Self>;
    fn view(&self) -> Self::View<'_>;
    fn write(v: Self::View<'_>) -> Value;
}

macro_rules! scalar {
    ($t:ty,$read:expr,$write:expr) => {
        impl Field for $t {
            type View<'a> = Self;
            fn read(v: &Value) -> Option<Self> {
                ($read)(v)
            }
            fn view(&self) -> Self {
                *self
            }
            fn write(v: Self) -> Value {
                ($write)(v)
            }
        }
    };
}
macro_rules! integer {
    ($($t:ty),*)=>{$(
        scalar!($t,|v:&Value|{let s=v.as_str()?;s.parse::<$t>().ok().filter(|n|n.to_string()==s)},|n:$t| Value::String(n.to_string()));
    )*};
}
integer!(u32, u64, i64);
scalar!(bool, Value::as_bool, Value::Bool);
scalar!((), |_: &Value| Some(()), |_| Value::Null);
// Only these Field types may be returned by a builder call. The line
// adapter advertises the same return representation to each client.
pub(super) trait Reply: Field {
    const KIND: &'static str;
}
impl Reply for () {
    const KIND: &'static str = "unit";
}
impl Reply for u32 {
    const KIND: &'static str = "u32";
}

macro_rules! handle {
    ($($t:ident),*)=>{$(
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub struct $t(pub u32);
        impl Reply for $t { const KIND:&'static str=<u32 as Reply>::KIND; }
        scalar!($t,|v|u32::read(v).map(Self),|x:$t|u32::write(x.0));
    )*};
}
handle!(Dim, Ty, Port, Block, Param, State);
macro_rules! tag {
    ($($t:ty),*)=>{$(
        scalar!($t,|v:&Value|{
            let name=v.as_str()?;
            (1..=i32::MAX).map_while(|i|<$t>::try_from(i).ok()).find(|x|format!("{x:?}").to_lowercase()==name)
        },|x:$t| Value::String(format!("{x:?}").to_lowercase()));
    )*};
}
tag!(
    ElementType,
    RoleKind,
    SignalKind,
    PartGroup,
    Scope,
    FlowClass,
    Direction
);
impl Field for String {
    type View<'a> = &'a str;
    fn read(v: &Value) -> Option<Self> {
        let s = v.as_str()?;
        (s.len() <= mf_wire::MAX_TEXT).then(|| s.into())
    }
    fn view(&self) -> &str {
        self
    }
    fn write(v: &str) -> Value {
        Value::String(v.into())
    }
}
impl<T: Field + 'static> Field for Vec<T> {
    type View<'a> = &'a [T];
    fn read(v: &Value) -> Option<Self> {
        v.as_array()?.iter().map(T::read).collect()
    }
    fn view(&self) -> &[T] {
        self
    }
    fn write(v: &[T]) -> Value {
        Value::Array(v.iter().map(|x| T::write(x.view())).collect())
    }
}
impl<T: Field + Copy> Field for Option<T> {
    type View<'a> = Self;
    fn read(v: &Value) -> Option<Self> {
        if v.is_null() {
            Some(None)
        } else {
            T::read(v).map(Some)
        }
    }
    fn view(&self) -> Self {
        *self
    }
    fn write(v: Self) -> Value {
        v.map_or(Value::Null, |x| T::write(x.view()))
    }
}
pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}
scalar!(
    [u8; 32],
    |v: &Value| unhex(v.as_str()?)?.try_into().ok(),
    |x: [u8; 32]| Value::String(hex(&x))
);

//! Validate wire types, counts and depth over borrowed slices before Prost
//! materializes any untrusted field. Length-delimited unknowns are opaque.
use super::{MAX_FEATURES, MAX_OBJECTS, Reason};
use prost::Message;
use prost::encoding::decode_varint;
use prost_types::{DescriptorProto, FileDescriptorSet, field_descriptor_proto::Type};
use std::sync::LazyLock;

static SCHEMA: LazyLock<Vec<DescriptorProto>> = LazyLock::new(|| {
    FileDescriptorSet::decode(include_bytes!("../generated/schema.bin").as_slice())
        .expect("checked-in schema")
        .file
        .remove(0)
        .message_type
});

fn var(input: &mut &[u8]) -> Result<u64, Reason> {
    decode_varint(input).map_err(|_| Reason::Malformed)
}
fn take<'a>(input: &mut &'a [u8], n: usize) -> Result<&'a [u8], Reason> {
    let (part, tail) = input.split_at_checked(n).ok_or(Reason::Malformed)?;
    *input = tail;
    Ok(part)
}
fn list_limit(name: &str, field: &str) -> Result<usize, Reason> {
    match (name, field) {
        ("ClientHello", "offered" | "required") | ("Features", "agreed") => Ok(MAX_FEATURES),
        ("Summary", "objects") => Ok(MAX_OBJECTS),
        _ => Err(Reason::Count),
    }
}
fn inspect(
    schema: &[DescriptorProto],
    name: &str,
    mut input: &[u8],
    depth: usize,
) -> Result<(), Reason> {
    if depth == 0 {
        return Err(Reason::Depth);
    }
    let desc = schema
        .iter()
        .find(|d| d.name() == name)
        .ok_or(Reason::Malformed)?;
    let mut counts = vec![0usize; desc.field.len()];
    let mut choices = vec![false; desc.oneof_decl.len()];
    while !input.is_empty() {
        let key = u32::try_from(var(&mut input)?).map_err(|_| Reason::Malformed)?;
        let tag = (key >> 3) as i32;
        if tag == 0 {
            return Err(Reason::Malformed);
        }
        let wire = key & 7;
        let mut value = 0;
        let mut bytes = match wire {
            0 => {
                value = var(&mut input)?;
                &[][..]
            }
            1 => take(&mut input, 8)?,
            2 => {
                let n = usize::try_from(var(&mut input)?).map_err(|_| Reason::Size)?;
                take(&mut input, n)?
            }
            5 => take(&mut input, 4)?,
            _ => return Err(Reason::Malformed), // groups, including unknown groups
        };
        let Some(i) = desc.field.iter().position(|f| f.number() == tag) else {
            continue;
        };
        let field = &desc.field[i];
        if let Some(index) = field.oneof_index
            && std::mem::replace(&mut choices[index as usize], true)
        {
            return Err(Reason::Duplicate);
        }
        if field.label() == prost_types::field_descriptor_proto::Label::Repeated {
            let cap = list_limit(name, field.name())?;
            if field.r#type() == Type::Uint32 && wire == 2 {
                while !bytes.is_empty() {
                    if var(&mut bytes)? > u32::MAX as u64 {
                        return Err(Reason::Malformed);
                    }
                    counts[i] += 1;
                    if counts[i] > cap {
                        return Err(Reason::Count);
                    }
                }
                continue;
            }
            counts[i] += 1;
            if counts[i] > cap {
                return Err(Reason::Count);
            }
        } else if std::mem::replace(&mut counts[i], 1) != 0 {
            return Err(Reason::Duplicate);
        }
        match (field.r#type(), wire) {
            (Type::Message, 2) => inspect(
                schema,
                field.type_name().rsplit('.').next().unwrap(),
                bytes,
                depth - 1,
            )?,
            (Type::Bytes | Type::String, 2) | (Type::Uint64, 0) => {}
            (Type::Uint32 | Type::Sint32 | Type::Enum, 0) if value <= u32::MAX as u64 => {}
            _ => return Err(Reason::Malformed),
        }
    }
    Ok(())
}
pub fn check(input: &[u8], depth: usize) -> Result<(), Reason> {
    inspect(&SCHEMA, "Frame", input, depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_DEPTH;
    #[test]
    fn schema_is_acyclic_and_every_list_has_a_budget() {
        fn height(name: &str, remaining: usize) -> usize {
            assert!(remaining > 0);
            let d = SCHEMA.iter().find(|d| d.name() == name).unwrap();
            d.field
                .iter()
                .map(|f| {
                    if f.label() == prost_types::field_descriptor_proto::Label::Repeated {
                        list_limit(name, f.name()).unwrap();
                    }
                    if f.r#type() == Type::Message {
                        1 + height(f.type_name().rsplit('.').next().unwrap(), remaining - 1)
                    } else {
                        1
                    }
                })
                .max()
                .unwrap()
        }
        assert_eq!(height("Frame", MAX_DEPTH), 4);
    }
    #[test]
    fn levels_32_and_33() {
        // A synthetic schema exercises the same traversal beyond the v1 graph.
        let mut node = DescriptorProto {
            name: Some("Node".into()),
            ..Default::default()
        };
        node.field.push(prost_types::FieldDescriptorProto {
            number: Some(1),
            r#type: Some(Type::Message as i32),
            type_name: Some(".Node".into()),
            ..Default::default()
        });
        let schema = [node];
        let mut data = Vec::new();
        for _ in 1..32 {
            data = [vec![10, data.len() as u8], data].concat();
        }
        assert_eq!(inspect(&schema, "Node", &data, MAX_DEPTH), Ok(()));
        data = [vec![10, data.len() as u8], data].concat();
        assert_eq!(
            inspect(&schema, "Node", &data, MAX_DEPTH),
            Err(Reason::Depth)
        );
    }
}

#[test]
fn list_budgets_before_decode() {
    use crate::{ALL, Codec, MAX_BYTES, MAX_DEPTH};
    let codec = Codec::new(MAX_BYTES, MAX_DEPTH, ALL).unwrap();
    for payload in [
        [vec![26, 67, 10, 65], vec![1; 65]].concat(),
        [vec![26, 130, 1], [8, 1].repeat(65)].concat(),
        [vec![82, 130, 16], [10, 0].repeat(1025)].concat(),
    ] {
        let mut data = vec![8, 1, 18, 16, 1];
        data.resize(20, 0);
        data.extend(payload);
        assert_eq!(check(&data, MAX_DEPTH), Err(Reason::Count));
        assert_eq!(codec.decode(&data), Err(Reason::Count));
    }
}

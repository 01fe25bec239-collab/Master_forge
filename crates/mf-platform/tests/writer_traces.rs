#![forbid(unsafe_code)]
use mf_platform::ledger::*;
use mf_wire::record::Meter;
use std::collections::BTreeMap;
fn amounts(meters: &[Meter], values: &str) -> Result<Amounts, Answer> {
    let mut out = Amounts::new();
    for (&meter, value) in meters.iter().zip(values.split(',')) {
        out.insert(
            meter,
            value.parse().map_err(|e: std::num::ParseIntError| {
                if *e.kind() == std::num::IntErrorKind::PosOverflow {
                    Answer::Overflow
                } else {
                    Answer::Invalid
                }
            })?,
        );
    }
    assert_eq!(out.len(), meters.len());
    Ok(out)
}
fn join(items: impl Iterator<Item = String>) -> String {
    let result = items.collect::<Vec<_>>().join(",");
    if result.is_empty() {
        "-".into()
    } else {
        result
    }
}
fn name(k: &Key) -> char {
    char::from(k.operation as u8)
}
fn compare(data: &str) -> usize {
    let mut cases = 0;
    for case in data.split("case ").skip(1) {
        cases += 1;
        let mut lines = case.lines();
        let (title, list) = lines.next().unwrap().split_once(' ').unwrap();
        let meters = list
            .split(',')
            .map(|m| match m {
                "time" => Meter::WallNanoseconds,
                "spend" => Meter::Money,
                "fuel" => Meter::Fuel,
                _ => panic!(),
            })
            .collect::<Vec<_>>();
        let mut nodes = BTreeMap::new();
        let mut model = None;
        let mut receipts = BTreeMap::new();
        for line in lines {
            let w = line.split_whitespace().collect::<Vec<_>>();
            if w[0] == "node" {
                let n = w[1].parse::<u64>().unwrap();
                let limit = amounts(&meters, w[3]).unwrap();
                if w[2] == "None" {
                    model = Some(Ledger::new(n, limit).unwrap());
                } else {
                    nodes.insert(n, (w[2].parse::<u64>().unwrap(), limit));
                }
                continue;
            }
            let ledger = model.as_mut().unwrap();
            if w[0] == "event" {
                let n = w[3].parse::<u64>().unwrap();
                let k = Key {
                    lease: n,
                    generation: 1,
                    attempt: 1,
                    operation: w.get(4).map_or(0, |s| s.as_bytes()[0] as u64),
                };
                let event = (|| {
                    Ok::<_, Answer>(match w[2] {
                        "open" => Event::Open(nodes[&n].0, n, nodes[&n].1.clone()),
                        "request" => Event::Request(
                            n,
                            Request {
                                key: k,
                                deadline: u64::MAX,
                                upper: amounts(&meters, w[5])?,
                                covered_by: w.get(6).map(|v| v.parse().unwrap()),
                            },
                        ),
                        "charge" | "overrun" => {
                            let ids = receipts.entry(k).or_insert_with(BTreeMap::new);
                            let next = ids.len() as u64 + 1;
                            let seq = *ids.entry(w[6]).or_insert(next);
                            Event::Settle(
                                n,
                                k,
                                Posting {
                                    measurement: seq,
                                    delta: amounts(&meters, w[5])?,
                                    sequence: seq,
                                    unit_version: 1,
                                    scale: 1,
                                    final_packet: false,
                                    reconciled: ledger.state(n).and_then(|s| s.ops.get(&k))
                                        == Some(&Answer::Released),
                                },
                            )
                        }
                        "admit" => Event::Admit(n, k),
                        "release" => {
                            Event::Release(n, k, receipts.get(&k).map_or(0, |r| r.len() as u64))
                        }
                        "stop" => Event::Stop(n),
                        "close_verified" => Event::Close(n),
                        "close_uncertain" => Event::Uncertain(n),
                        "deadline_passed" => Event::Expire(n, k),
                        _ => panic!(),
                    })
                })();
                let result = event.map_or_else(|answer| answer, |event| ledger.apply(event));
                assert_eq!(format!("{result:?}"), w[1], "{title} {line}");
            } else {
                let n = w[1].parse().unwrap();
                let s = ledger.state(n);
                let phase = s.map_or("unused".to_owned(), |s| {
                    format!("{:?}", s.phase).to_lowercase()
                });
                assert_eq!(phase, w[2], "{title} {line}");
                assert_eq!(
                    (s.is_some_and(|s| s.stopped), s.is_some_and(|s| s.frozen)),
                    (w[3] == "1", w[4] == "1"),
                    "{title} {line}"
                );
                for (i, expected) in w[5..11].iter().enumerate() {
                    let values = join(meters.iter().map(|&m| {
                        let b = ledger.balance(n, m);
                        [
                            b.spent,
                            b.held,
                            b.reserved,
                            b.excess,
                            b.exposure(),
                            b.inclusive,
                        ][i]
                            .to_string()
                    }));
                    assert_eq!(values, *expected, "{title} {line} column {i}");
                }
                assert_eq!(
                    join(
                        s.into_iter()
                            .flat_map(|s| s.waiting.iter())
                            .map(|k| name(k).to_string())
                    ),
                    w[11],
                    "{title} {line}"
                );
                assert_eq!(
                    join(
                        s.into_iter()
                            .flat_map(|s| s.ops.iter())
                            .map(|(k, v)| format!("{}={v:?}", name(k)))
                    ),
                    w[12],
                    "{title} {line}"
                );
            }
        }
    }
    cases
}
#[test]
fn all_states() {
    assert_eq!(compare(include_str!("writer_traces.txt")), 20);
}

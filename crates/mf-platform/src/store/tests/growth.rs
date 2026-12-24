//! The bound of [`Growth`] against the pages that really come.
use super::*;
use crate::ledger::{Amounts, Answer, Key, Ledger, Request};
use mf_wire::record::Meter;
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

thread_local! {
    static COUNTED: std::cell::RefCell<BTreeMap<String, u64>> = const { std::cell::RefCell::new(BTreeMap::new()) };
}
/// What this thread has counted for each table.
pub(in crate::store) fn counted(table: &str, count: u64) {
    COUNTED.with_borrow_mut(|all| *all.entry(table.into()).or_default() += count);
}

fn used(db: &Connection) -> u64 {
    let read = |name| {
        db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0))
            .unwrap() as u64
    };
    read("page_count") - read("freelist_count")
}
/// A number without a pattern, the same in every run.
fn mixed(n: u64) -> i64 {
    let hash = blake3::hash(&n.to_le_bytes());
    i64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap()) & i64::MAX
}
/// Digests in rising order fill each page of an index. Mixed ones hit any page.
/// Clustered ones hit few pages again and again.
#[derive(Clone, Copy, Debug)]
enum Order {
    Rising,
    Mixed,
    Clustered,
}
impl Order {
    fn digest(self, n: u64) -> [u8; 32] {
        let mut id = *blake3::hash(&n.to_le_bytes()).as_bytes();
        match self {
            Self::Rising => id[..8].copy_from_slice(&n.to_be_bytes()),
            Self::Mixed => (),
            Self::Clustered => id[..7].copy_from_slice(&(n % 5).to_be_bytes()[1..]),
        }
        id
    }
}
fn add(db: &Connection, table: &str, order: Order, n: u64) {
    let (id, i, number) = (order.digest(n), n as i64, mixed(n));
    let long = [7u8; 96];
    let done = match table {
        "object" => db.execute(
            "INSERT INTO object VALUES(1,?,'air-segment',?,1765000000,?)",
            params![id, number, number],
        ),
        "identity_decision" => db.execute(
            "INSERT INTO identity_decision VALUES(1,?,?)",
            params![id, id],
        ),
        "pin" => db.execute(
            "INSERT INTO pin(domain,digest,owner) VALUES(1,?,?)",
            params![id, number],
        ),
        "segment_request" => db.execute(
            "INSERT INTO segment_request VALUES(1,?,?,?,0)",
            params![&id[..16], id, number],
        ),
        "proposal" => db.execute(
            "INSERT INTO proposal VALUES(?,?,?,?,'Pending')",
            params![number, id, &id[..16], &id[..8]],
        ),
        "dependency" => db.execute(
            "INSERT INTO dependency VALUES(?,?)",
            params![number, mixed(n + 1)],
        ),
        "issued" => db.execute(
            "INSERT INTO issued VALUES(?,?,?,?,1)",
            params![number, &id[..8], i, number],
        ),
        "publication" => db.execute(
            "INSERT INTO publication(request,run,epoch,digest) VALUES(?,?,?,?)",
            params![&id[..16], number, &id[..8], id],
        ),
        "access_log" => db.execute(
            "INSERT INTO access_log(actor,grant_id,at_ms,operation,allowed)
            VALUES(?,?,?,'RIGHT_POLICY_ADMIN',1)",
            params![long, &id[..16], &id[..8]],
        ),
        "stop_delivery" => db.execute("INSERT INTO stop_delivery(node) VALUES(?)", [number]),
        other => panic!("{other}"),
    };
    assert_eq!(done.unwrap(), 1);
}
/// A catalog which takes any row, for the checks between tables say nothing
/// about its size.
fn loose(root: &Fixture) -> Connection {
    drop(Store::managed(&root.0, DOMAIN, config()).unwrap());
    let db = Connection::open(root.0.join("catalog.sqlite")).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA synchronous=OFF; BEGIN;")
        .unwrap();
    db
}
/// The bound of some writes and their real growth. Nothing of them stays.
fn compare(
    db: &Connection,
    bound: impl FnOnce(&mut Growth<'_>) -> Result<()>,
    write: impl FnOnce(),
) -> (u64, u64) {
    let mut growth = Growth::new(db).unwrap();
    bound(&mut growth).unwrap();
    let before = used(db);
    db.execute_batch("SAVEPOINT real").unwrap();
    write();
    let real = used(db).saturating_sub(before);
    db.execute_batch("ROLLBACK TO real; RELEASE real").unwrap();
    assert_eq!(used(db), before);
    (growth.bytes() / 4096, real)
}

#[test]
fn the_bound_is_never_below_the_growth_of_new_rows() {
    require_local_store!();
    const TABLES: [&str; 10] = [
        "object",
        "identity_decision",
        "pin",
        "segment_request",
        "proposal",
        "dependency",
        "issued",
        "publication",
        "access_log",
        "stop_delivery",
    ];
    let (mut compared, mut grew) = (0, 0);
    for order in [Order::Rising, Order::Mixed, Order::Clustered] {
        let root = Fixture::new();
        let db = loose(&root);
        let mut rows = 0;
        // Every level for a small catalog, then some up to three levels of pages.
        let near = (0..260).map(|n| n * 3);
        for level in near.chain((8..=22).map(|n| n * 700)) {
            while rows < level {
                TABLES.iter().for_each(|table| add(&db, table, order, rows));
                rows += 1;
            }
            for count in [1, 2, 7, 40, 300, 2_000] {
                if count > 7 && level % 5 != 0 || count > 300 && level % 350 != 0 {
                    continue;
                }
                // Many rows go to each table alone, so that no other one hides them.
                let one = level as usize / 3 % TABLES.len();
                let alone = if count > 300 {
                    0..TABLES.len()
                } else {
                    one..one + 1
                };
                let all = std::iter::once(&TABLES[..]);
                for tables in all.chain(TABLES[alone].chunks(1)) {
                    let (bound, real) = compare(
                        &db,
                        |growth| {
                            tables
                                .iter()
                                .try_for_each(|table| growth.rows(table, count))
                        },
                        || {
                            for n in rows..rows + count {
                                // New keys of a full index stand between the old ones.
                                let n = n + 1_000_000 * (n % 3);
                                tables.iter().for_each(|table| add(&db, table, order, n));
                            }
                        },
                    );
                    assert!(real <= bound, "{order:?} {level}+{count}: {real} > {bound}");
                    compared += 1;
                    grew += usize::from(real > 0);
                }
            }
        }
        let levels: i64 = db
            .query_row(
                "SELECT max(length(path)-length(replace(path,'/',''))) FROM dbstat
                WHERE name='sqlite_autoindex_identity_decision_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(levels >= 3, "{order:?}: {levels}");
    }
    assert!(compared > 1_000 && grew > 300, "{compared} {grew}");
}

#[test]
fn the_bound_holds_for_a_row_of_any_length() {
    require_local_store!();
    let root = Fixture::new();
    let db = loose(&root);
    let mut seq = 1_000;
    let mut add = |bytes: u64| {
        seq += 1;
        // The columns of a row of the chain, with this many bytes in all of them.
        db.execute(
            "INSERT INTO chain VALUES(?,?,?,'Done',x'',?,?)",
            params![
                seq,
                vec![1u8; 100],
                vec![2u8; bytes as usize - 168],
                [3u8; 32],
                [4u8; 32]
            ],
        )
        .unwrap();
    };
    for level in 0..400u64 {
        for bytes in [200, 900, 3_900, 4_000, 4_100, 8_200, 40_000 + level] {
            let row = |growth: &mut Growth<'_>| growth.long_row("chain", bytes + 128);
            let (bound, real) = compare(&db, row, || add(bytes));
            assert!(real <= bound, "{level}, {bytes}: {real} > {bound}");
        }
        add(180 + level * 37 % 5_000);
    }
}

/// A ledger of this size, with waiting and admitted work. Larger amounts make
/// each of its rows longer.
fn ledger(work: u32, unit: u64) -> Ledger {
    let limit = |n: u64| -> Amounts {
        [Meter::Money, Meter::Fuel, Meter::Tokens, Meter::DiskBytes]
            .map(|meter| (meter, n * unit))
            .into()
    };
    let mut ledger = Ledger::new(0, limit(u64::from(work) * 2)).unwrap();
    for node in 1..=u64::from(work / 9) {
        assert_eq!(ledger.open(0, node, limit(1)), Answer::Opened);
    }
    for attempt in 0..work {
        let request = Request {
            key: Key {
                lease: mixed(attempt.into()) as u64,
                generation: 1,
                operation: attempt.into(),
                attempt,
            },
            deadline: 1_000 + u64::from(attempt),
            covered_by: None,
            upper: limit(3),
        };
        ledger.admit_op(0, request);
    }
    ledger
}
#[test]
fn the_bound_holds_for_a_ledger_that_is_written_again() {
    require_local_store!();
    const TABLES: [&str; 4] = ["ledger_node", "ledger_op", "ledger_post", "ledger_amount"];
    let root = Fixture::new();
    let db = loose(&root);
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name LIKE 'ledger%' ORDER BY rootpage")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(tables, TABLES);
    let mut most = 0;
    for work in (0..120).chain((2..12).map(|n| n * 71)) {
        let first = ledger(work, 1);
        first.save(&db).unwrap();
        // Each of these makes the most of the rows longer.
        for change in 0..4 {
            let mut next = first.clone();
            match change {
                0 => next.advance(1_765_000_000_000),
                1 => assert_eq!(next.stop(0), Answer::Stopped),
                2 => next = ledger(work, 1 << 45),
                _ => next.expire_waiters(u64::MAX),
            }
            let bound = |growth: &mut Growth<'_>| {
                TABLES.iter().try_for_each(|table| growth.refilled(table))
            };
            let (bound, real) = compare(&db, bound, || next.save(&db).unwrap());
            assert!(real <= bound, "{work}, {change}: {real} > {bound}");
            most = most.max(real);
        }
    }
    assert!(most > 3, "{most}");
}

/// Every row that a request writes after it staged its bytes is in the count that
/// it made before.
#[test]
fn each_request_counts_all_of_its_rows() {
    use super::room::{broker, caller, granted, wide};
    use crate::broker::Occupancy;
    use mf_types::segment::{SealRequest, SegmentStore};
    use mf_wire::{Codec, Message};
    require_local_store!();
    let root = Fixture::new();
    granted(&root.0);
    let (c, limit) = (caller(), 1 << 30);
    let key = Key {
        lease: 4,
        generation: 3,
        operation: 7,
        attempt: 41,
    };
    let mut b = broker(&root.0, limit);
    let amounts: Amounts = [
        (Meter::Money, 8),
        (Meter::WallNanoseconds, 3_000_000_000),
        (Meter::Fuel, 1),
    ]
    .into();
    b.fund(c, amounts.clone()).unwrap();
    let request = Request {
        key,
        deadline: 40,
        covered_by: None,
        upper: amounts.clone(),
    };
    let held = b.reserve(c, 0, request, Occupancy::default());
    assert_eq!(held, Ok(Answer::Admitted));
    b.submit(c, 5, key).unwrap();
    let recorded = |bytes: &[u8]| {
        let codec = Codec::new(mf_wire::MAX_BYTES, mf_wire::MAX_DEPTH, mf_wire::ALL).unwrap();
        match codec.receive(&mut &bytes[..]).unwrap().unwrap().body {
            Message::Fact(fact) => fact,
            _ => panic!("a recorded fact"),
        }
    };
    let bill = recorded(include_bytes!(
        "../../../../../schemas/recorded/bill-final.bin"
    ));
    let mut ready = recorded(include_bytes!(
        "../../../../../schemas/recorded/capture-ready.bin"
    ));
    ready.object = Some(ObjectType::BLOB.id_of(b"result").as_bytes().to_vec());
    for fact in [ready, bill] {
        b.ack_quiesced(c, fact).unwrap();
    }
    drop(b);
    let db = Connection::open(root.0.join("catalog/catalog.sqlite")).unwrap();
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let rows = || -> BTreeMap<String, u64> {
        let count = |table: &String| {
            let query = format!("SELECT count(*) FROM {table}");
            db.query_row(&query, [], |r| r.get::<_, i64>(0)).unwrap() as u64
        };
        tables.iter().map(|t| (t.clone(), count(t))).collect()
    };
    for way in ["review", "publish", "seal"] {
        let before = rows();
        COUNTED.take();
        let mut b = broker(&root.0, limit);
        match way {
            "review" => drop(b.review(c, &wide(1, 7)).unwrap()),
            "publish" => {
                let id = b.publish(c, 5, key, RequestId::from_raw(3), b"result");
                assert_eq!(id, Ok(ObjectType::BLOB.id_of(b"result")));
            }
            _ => {
                let request = SealRequest {
                    request: RequestId::from_raw(4),
                    bytes: b"segment",
                    expected: ObjectType::AIR_SEGMENT.id_of(b"segment"),
                };
                b.segments(c).seal(request).unwrap();
            }
        }
        let mut counted = COUNTED.take();
        let row: i64 = db
            .query_row(
                "SELECT length(request)+length(body)+length(outcome)+length(result)+
                length(state)+length(digest) FROM chain ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // The head of a row takes at most ten bytes for each of its columns.
        let chain = counted.remove("chain").unwrap();
        assert!(chain >= row as u64 + 60, "{way}: {chain} {row}");
        let after = rows();
        assert_eq!(after["chain"], before["chain"] + 1, "{way}");
        for (table, count) in after.iter().filter(|(table, _)| *table != "chain") {
            let new = count - before[table];
            let expected = counted.get(table).copied();
            assert!(new <= expected.unwrap_or(0), "{way} {table}: {new}");
            // A publication writes the whole ledger again.
            let again = way == "publish" && table.starts_with("ledger_");
            assert!(!again || expected.is_some(), "{table}");
        }
    }
}

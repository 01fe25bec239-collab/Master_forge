//! Real file and SQLite failures during seal. Failures are counted only
//! after the expected boundary was observed and the error was checked.
use super::*;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Fault {
    Rename,
    RollbackDelete,
    Stage,
    Objects,
    Bucket,
    Upload,
    Incoming,
    BothCleanup,
    ReadOnly,
    Insert(&'static str),
    Commit,
}

use Fault::*;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Publication {
    Fresh,
    Unregistered,
    Registered,
    FailedRollbackSync,
}

// Only failures after a new rename require a rollback deletion and sync.
pub(super) const AFTER_RENAME: &[Fault] = &[
    Bucket,
    Upload,
    Incoming,
    BothCleanup,
    ReadOnly,
    Insert("object"),
    Insert("identity_decision"),
    Insert("pin"),
    Insert("segment_request"),
    Commit,
];

pub(super) fn common() -> impl Iterator<Item = Fault> {
    [Stage, Objects]
        .into_iter()
        .chain(AFTER_RENAME.iter().copied())
}

impl Coverage {
    pub(super) fn verify_faults(&self) {
        use Publication::*;
        eprintln!("confirmed seal failures {:?}", self.faults);
        // Keep requirements independent of the generator. Removing a
        // scheduled operation must leave its coverage requirement intact.
        let fresh_only: &[Publication] = &[Fresh];
        let all_files = &[Fresh, Unregistered, Registered];
        let rollback = &[Fresh, Unregistered, Registered, FailedRollbackSync];
        for (point, states) in [
            (Rename, fresh_only),
            (RollbackDelete, fresh_only),
            (Stage, all_files),
            (Objects, all_files),
            (Bucket, rollback),
            (Upload, rollback),
            (Incoming, rollback),
            (BothCleanup, rollback),
            (ReadOnly, rollback),
            (Insert("object"), rollback),
            (Insert("identity_decision"), rollback),
            (Insert("pin"), rollback),
            (Insert("segment_request"), rollback),
            (Commit, rollback),
        ] {
            for &state in states {
                assert!(
                    self.faults.get(&(point, state)).is_some_and(|&n| n > 0),
                    "never reached {point:?} for {state:?}"
                );
            }
        }
    }
}

fn abort_insert(store: &Store, table: &str, registered: bool) {
    // Existing rows hit ON CONFLICT DO NOTHING, so their AFTER triggers
    // cannot fire. Stop at the attempted insert in that case.
    let when = if registered && matches!(table, "object" | "identity_decision") {
        "BEFORE"
    } else {
        "AFTER"
    };
    store
        .db
        .execute_batch(&format!(
            "CREATE TEMP TRIGGER refuse_seal {when} INSERT ON main.{table}
             BEGIN SELECT RAISE(ABORT,'injected seal failure'); END;"
        ))
        .unwrap();
}

impl Fault {
    pub(super) fn exercise(
        self,
        store: &mut Store,
        model: &mut Model,
        request: SealRequest<'_>,
        fail_rollback: bool,
        coverage: &mut Coverage,
    ) {
        let dest = store.files.path(request.expected);
        let bucket = dest.parent().unwrap();
        let incoming = store
            .files
            .objects
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("incoming");
        let upload = Path::new("current upload");
        let reused = model.bytes == Some(SEGMENT);
        publication::reset_events();
        match self {
            Rename => {}
            Stage => publication::fail_sync(Path::new("pending")),
            Objects => publication::fail_sync(&store.files.objects),
            Bucket => publication::fail_sync(bucket),
            Upload => publication::fail_sync(upload),
            Incoming => publication::fail_sync(&incoming),
            BothCleanup => {
                publication::fail_sync(upload);
                publication::then_fail_sync(&incoming);
            }
            ReadOnly | RollbackDelete => store.db.execute_batch("PRAGMA query_only=ON").unwrap(),
            Insert(table) => abort_insert(store, table, model.registered),
            Commit => {
                // Insert all rows successfully, then force COMMIT itself
                // to fail a deferred constraint in the temporary database.
                store.db.execute_batch(
                    "CREATE TEMP TABLE allowed(id INTEGER PRIMARY KEY);
                     CREATE TEMP TABLE deferred_check(id INTEGER REFERENCES allowed DEFERRABLE INITIALLY DEFERRED);
                     CREATE TEMP TRIGGER refuse_seal AFTER INSERT ON main.segment_request
                     BEGIN INSERT INTO deferred_check VALUES(1); END;"
                ).unwrap();
            }
        }
        let catalog = matches!(self, ReadOnly | Insert(_) | Commit);
        if fail_rollback {
            assert!(!reused && !matches!(self, Stage | Objects));
            if catalog {
                // The first bucket sync publishes the body.
                publication::fail_nth_sync(bucket, 2);
            } else {
                publication::then_fail_sync(bucket);
            }
        }
        let result = match self {
            Rename | RollbackDelete => {
                assert!(model.bytes.is_none() && !model.registered && !fail_rollback);
                let point = if self == Rename {
                    "before rename"
                } else {
                    "before object"
                };
                publication::with_read_only_bucket(bucket, point, || store.seal(request))
            }
            _ => store.seal(request),
        };
        assert!(
            store.db.is_autocommit(),
            "transaction left open after {self:?}"
        );
        match self {
            ReadOnly | RollbackDelete => store.db.execute_batch("PRAGMA query_only=OFF").unwrap(),
            Insert(_) => store
                .db
                .execute_batch("DROP TRIGGER temp.refuse_seal")
                .unwrap(),
            Commit => store
                .db
                .execute_batch(
                    "DROP TRIGGER temp.refuse_seal;
                     DROP TABLE temp.deferred_check;
                     DROP TABLE temp.allowed;",
                )
                .unwrap(),
            _ => {}
        }
        let unused = publication::clear_fault();
        if model.bytes == Some(DAMAGED) || (model.registered && !reused) {
            // Random attempts may meet damaged bytes before the requested
            // failure. That refusal must not count as reaching the target.
            assert_eq!(result, Err(Damaged { id: segment_id() }));
            assert_eq!(unused, self == Bucket);
            return;
        }
        assert!(!unused, "sync injection did not fire: {self:?}");
        let Err(Unavailable(why)) = result else {
            panic!("{self:?} yielded {result:?}")
        };
        let code = if catalog && !fail_rollback {
            "MF6011"
        } else {
            "MF6001"
        };
        assert!(why.contains(code), "{self:?}: {why}");
        match self {
            Rename => publication::assert_aborted_at("rename"),
            RollbackDelete => {
                publication::assert_aborted_at("object");
                // The failed deletion leaves the complete, unregistered file.
                model.bytes = Some(SEGMENT);
            }
            ReadOnly => publication::assert_aborted_at("object"),
            Insert(table) => publication::assert_aborted_at(table),
            Commit => publication::assert_aborted_at("commit"),
            Upload => publication::assert_incoming_after_fault(&incoming),
            _ => {}
        }
        // Count successful syncs separately from injected attempts. Even
        // failed cleanup must persist the removal of its upload directory.
        publication::assert_sync_count(
            &incoming,
            usize::from(!matches!(self, Incoming | BothCleanup)),
        );
        let renamed = !reused && !matches!(self, Stage | Objects | Rename);
        let published = !matches!(self, Stage | Objects | Rename | Bucket);
        let rolled_back = renamed && self != RollbackDelete && !fail_rollback;
        publication::assert_sync_count(bucket, usize::from(published) + usize::from(rolled_back));
        let state = if fail_rollback {
            Publication::FailedRollbackSync
        } else if model.registered {
            Publication::Registered
        } else if reused {
            Publication::Unregistered
        } else {
            Publication::Fresh
        };
        *coverage.faults.entry((self, state)).or_default() += 1;
    }
}

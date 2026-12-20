#![forbid(unsafe_code)]
use mf_platform::ledger::{Answer::*, Balance, assess};
#[test]
fn nine_rows() {
    let open = Balance {
        held: 8,
        inclusive: 2,
        ..Default::default()
    };
    let closed = Balance {
        spent: 2,
        inclusive: 2,
        ..Default::default()
    };
    let first = Balance {
        reserved: 6,
        ..closed
    };
    let high = Balance {
        inclusive: 7,
        ..open
    };
    for (row, state, amount, older, covered, expired, answer) in [
        (1, open, 4, 0, false, false, Waits),
        (2, closed, 4, 0, false, false, Admitted),
        (3, high, 4, 0, false, false, Stopped),
        (4, open, 6, 0, false, false, Waits),
        (4, open, 6, 6, false, false, Waits),
        (5, closed, 6, 0, false, false, Admitted),
        (6, first, 6, 0, false, false, Waits),
        (7, open, 4, 0, false, true, DeadlinePassed),
        (8, open, 1, 4, false, false, Waits),
        (9, open, 1, 4, true, false, Admitted),
    ] {
        assert_eq!(
            assess(state, 10, amount, older, covered, expired),
            answer,
            "row {row}"
        );
    }
}

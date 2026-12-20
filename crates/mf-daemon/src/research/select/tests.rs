use super::super::canon::{Design, canonical};
use super::*;

fn candidates() -> Vec<Candidate> {
    (0..10)
        .map(|id| Candidate {
            id,
            family: id / 2,
            tie: 10 - id,
            checkpoint: id * 2,
            design: Design::new(vec![id as u32], vec![]).unwrap(),
            eligibility: Eligibility::Eligible,
            scores: vec![Some(Value {
                unit: Unit::Seconds,
                amount: 1.,
            })],
        })
        .collect()
}
fn lease() -> Lease {
    Lease {
        slots: 8,
        factor: 2,
        controls: 1,
        pilots: 1,
        new_families: vec![2, 3, 4],
        confirm: vec![0],
        chosen: vec![1],
        seed: 803,
        objectives: vec![(Unit::Seconds, Preference::Minimize)],
    }
}

#[test]
fn reserves_controls_and_rotates_families() {
    let mut candidates = candidates();
    let mut lease = lease();
    let result = select(&candidates, &lease).unwrap();
    let rows = &result.decisions;
    assert_eq!(rows[0].reason, Reason::Confirm);
    assert_eq!(rows[1].reason, Reason::Chosen);
    let control = rows
        .iter()
        .find(|d| d.reason == Reason::Control)
        .unwrap()
        .id;
    assert_eq!(
        rows[control as usize].probability,
        Probability::new(1, 8).unwrap()
    );
    for row in &rows[2..] {
        assert_eq!(row.control_probability, Probability::new(1, 8).unwrap());
    }
    let pilot = rows.iter().find(|d| d.reason == Reason::Pilot).unwrap();
    assert_eq!(pilot.id / 2, 2);
    assert_eq!(result.next_families, vec![3, 4, 2]);
    assert_eq!(
        rows.iter().filter(|r| r.reason == Reason::Promote).count(),
        3
    );
    assert_eq!(rows.iter().filter(|r| r.reason.funded()).count(), 7);
    let best = rows
        .iter()
        .rev()
        .find(|r| !matches!(r.reason, Reason::Control | Reason::Pilot))
        .unwrap();
    assert_eq!(best.reason, Reason::Promote);
    candidates.reverse();
    assert_eq!(result, select(&candidates, &lease).unwrap());
    for c in &mut candidates {
        c.scores[0].as_mut().unwrap().amount = c.id as f64;
    }
    let changed = select(&candidates, &lease).unwrap();
    assert_eq!(changed.decisions[control as usize].reason, Reason::Control);
    lease.new_families = result.next_families;
    lease.slots = 4;
    let next = select(&candidates, &lease).unwrap();
    assert_eq!(next.next_families, vec![4, 2, 3]);
    assert_eq!(
        next.decisions.iter().filter(|r| r.reason.funded()).count(),
        4
    );
}

#[test]
fn aliases_do_not_buy_more_draws() {
    let mut rows = candidates();
    rows[8].design = rows[9].design.clone();
    rows[6].eligibility = Eligibility::Infeasible;
    rows[7].eligibility = Eligibility::Unauthorized;
    let result = select(&rows, &lease()).unwrap();
    assert_eq!(result.decisions[9].reason, Reason::Duplicate(8));
    assert_eq!(result.decisions[6].reason, Reason::Infeasible);
    assert_eq!(result.decisions[7].reason, Reason::Unauthorized);
    assert_eq!(
        result.decisions[8].control_probability,
        Probability::new(1, 5).unwrap()
    );
}

#[test]
fn pending_is_not_dominated() {
    let mut rows = candidates();
    let mut plan = lease();
    plan.objectives.push((Unit::Count, Preference::Maximize));
    for c in &mut rows {
        c.scores.push(Some(Value {
            unit: Unit::Count,
            amount: c.id as f64,
        }));
    }
    let first = select(&rows, &plan).unwrap();
    let id = first
        .decisions
        .iter()
        .find(|r| r.reason == Reason::Dominated)
        .unwrap()
        .id as usize;
    rows[id].scores[1] = None;
    let next = select(&rows, &plan).unwrap();
    assert_eq!(next.decisions[id].reason, Reason::Pending);
    rows[id].scores[1] = Some(Value {
        unit: Unit::Seconds,
        amount: 2.,
    });
    assert!(select(&rows, &plan).is_err());
}

#[test]
fn invalid_reservations_are_refused() {
    let mut lease = lease();
    let mut rows = candidates();
    lease.controls = 0;
    assert!(select(&rows, &lease).is_err());
    lease.controls = 1;
    lease.pilots = 0;
    assert!(select(&rows, &lease).is_err());
    lease.pilots = 1;
    lease.slots = 2;
    assert!(select(&rows, &lease).is_err());
    lease.slots = 8;
    rows[1].eligibility = Eligibility::Unauthorized;
    assert!(select(&rows, &lease).is_err());
}

#[test]
fn independent_draw_and_fixed_rung_budget() {
    let rows = candidates();
    let mut plan = lease();
    plan.controls = 3;
    plan.slots = 7;
    let result = select(&rows, &plan).unwrap();
    let decisions = &result.decisions;
    let controls: Vec<_> = decisions
        .iter()
        .filter(|d| d.reason == Reason::Control)
        .map(|d| d.id)
        .collect();
    assert_eq!(controls, [3, 4, 9]);
    assert_eq!(decisions[5].reason, Reason::Pilot);
    assert_eq!(decisions[8].reason, Reason::Promote);
    assert_eq!(decisions[7].reason, Reason::Budget);
    assert_eq!(decisions[6].reason, Reason::RungLimit);
    assert_eq!(
        decisions[9].control_probability,
        Probability::new(3, 8).unwrap()
    );
    assert_eq!(decisions.iter().filter(|d| d.reason.funded()).count(), 7);
}

#[test]
fn a_mandatory_representative_keeps_its_reservation() {
    let mut rows = candidates();
    let mut plan = lease();
    rows[9].design = rows[2].design.clone();
    plan.chosen = vec![9];
    let result = select(&rows, &plan).unwrap();
    assert_eq!(result.decisions[2].reason, Reason::Duplicate(9));
    assert_eq!(result.decisions[9].reason, Reason::Chosen);
    plan.confirm = vec![2];
    assert!(select(&rows, &plan).is_err());
}

#[test]
fn completed_only_and_directional_ranking() {
    let mut rows = candidates();
    for c in &mut rows {
        c.scores[0].as_mut().unwrap().amount = c.id as f64;
    }
    rows[8].scores[0] = None;
    let mut plan = lease();
    plan.new_families.clear();
    plan.factor = 3;
    let result = select(&rows, &plan).unwrap();
    assert_eq!(result.decisions[8].reason, Reason::Pending);
    assert_eq!(result.decisions[2].reason, Reason::Promote);
    assert_eq!(result.decisions[3].reason, Reason::Promote);
    assert_eq!(result.decisions[4].reason, Reason::RungLimit);
    plan.objectives[0].1 = Preference::Maximize;
    let result = select(&rows, &plan).unwrap();
    assert_eq!(result.decisions[7].reason, Reason::Promote);
    assert_eq!(result.decisions[6].reason, Reason::Promote);
}

#[test]
fn repeated_lease_and_resampling_keep_identical_bytes() {
    use super::super::stats::{Resampling, paired, rank_intervals};
    fn replay(index: u64) -> Vec<u8> {
        let mut request = lease();
        request.seed = 20261219 + index;
        let data = candidates();
        let selected = select(&data, &request).unwrap();
        let rows: Vec<_> = data
            .iter()
            .map(|c| {
                (
                    Value {
                        unit: Unit::Count,
                        amount: (c.id % 4) as f64,
                    },
                    Value {
                        unit: Unit::Count,
                        amount: (c.id % 7) as f64,
                    },
                )
            })
            .collect();
        let plan = Resampling {
            seed: request.seed,
            draws: 64,
            confidence: 0.95,
        };
        let (rho, tau) = rank_intervals(&rows, plan).unwrap();
        let effect = paired(&rows, plan).unwrap();
        let graph = Design::new(vec![0, 1, 1, 2], vec![(0, 1), (1, 3), (0, 2), (2, 3)]).unwrap();
        let Canonical::Decided(mut bytes) = canonical(&graph) else {
            panic!("undecided")
        };
        bytes.extend(format!("{:?}{selected:?}", same(&graph, &graph)).bytes());
        for interval in [rho, tau, effect] {
            for x in [interval.estimate, interval.low, interval.high] {
                bytes.extend(x.to_bits().to_be_bytes());
            }
            bytes.extend(interval.valid.to_be_bytes());
        }
        bytes
    }
    let serial: Vec<_> = (0..32).map(replay).collect();
    let parallel: Vec<_> = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..4)
            .map(|worker| {
                scope.spawn(move || {
                    (8 * worker..8 * (worker + 1))
                        .map(replay)
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        tasks.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(serial, parallel);
}

#[test]
fn known_seed() {
    let mut random = Random(803);
    assert_eq!(
        [random.next(), random.next(), random.next()],
        [
            17465752242320291575,
            15916674842832395850,
            13893813846327530130
        ]
    );
}

#[test]
fn reserved_candidates_still_define_the_frontier() {
    let mut plan = lease();
    plan.objectives.push((Unit::Count, Preference::Maximize));
    for winner in [0, 1, 9, 5] {
        // confirmation, user choice, random control, pilot
        let mut rows = candidates();
        for c in &mut rows {
            c.scores.push(Some(Value {
                unit: Unit::Count,
                amount: if c.id == winner { 2. } else { 1. },
            }));
        }
        let result = select(&rows, &plan).unwrap();
        assert!(result.decisions[winner as usize].reason.funded());
        assert_eq!(result.decisions[8].reason, Reason::Dominated);
        assert!(!result.decisions.iter().any(|d| d.reason == Reason::Promote));
        rows[winner as usize].scores[1] = None;
        assert_eq!(
            select(&rows, &plan).unwrap().decisions[8].reason,
            Reason::Promote
        );
    }
}

#[test]
fn undecided_designs_keep_shared_mark() {
    let mut rows = candidates();
    let graph = Design::new(vec![1, 1, 1], vec![(0, 1), (1, 2), (2, 0)]).unwrap();
    rows[1].design = graph.clone();
    rows[9].design = graph.clone();
    let Canonical::Undecided(mark) = canonical_with_limit(&graph, 1) else {
        panic!("expected an unresolved tie")
    };
    let result = select_with_limit(&rows, &lease(), 1).unwrap();
    for i in [1, 9] {
        let row = &result.decisions[i];
        assert!(!matches!(row.reason, Reason::Duplicate(_)));
        assert_eq!(row.possibly_equal.as_ref(), Some(&mark.possibly_equal));
    }
    assert!(result.decisions[4].possibly_equal.is_none());
    assert_eq!(
        select(&rows, &lease()).unwrap().decisions[9].reason,
        Reason::Duplicate(1)
    );
}

#[test]
fn control_reservations_report_partial_funding() {
    let rows = candidates();
    let mut plan = lease();
    plan.new_families.clear();
    plan.pilots = 0;
    plan.controls = 3;
    let full = select(&rows, &plan).unwrap();
    assert_eq!(
        full.decisions
            .iter()
            .filter(|r| r.reason == Reason::Control)
            .count(),
        3
    );
    assert!(full.deferred_controls.is_none());
    plan.slots = 4;
    let partial = select(&rows, &plan).unwrap();
    assert_eq!(
        partial
            .decisions
            .iter()
            .filter(|r| r.reason == Reason::Control)
            .count(),
        2
    );
    assert_eq!(
        partial.deferred_controls,
        Some(ControlDeferral {
            requested: 3,
            funded: 2,
            shortfall: 1
        })
    );
    assert_eq!(
        partial.decisions[2].control_probability,
        Probability::new(2, 8).unwrap()
    );
    plan.slots = 2;
    assert!(select(&rows, &plan).unwrap_err().contains("control"));
    plan.slots = 12;
    plan.controls = 10;
    let scarce = select(&rows, &plan).unwrap();
    assert_eq!(
        scarce.deferred_controls,
        Some(ControlDeferral {
            requested: 10,
            funded: 8,
            shortfall: 2
        })
    );
    assert!(select(&rows[..2], &plan).unwrap_err().contains("control"));
}

#[test]
fn control_shortfall_defers_remaining_queue() {
    let mut plan = lease();
    plan.controls = 4;
    plan.slots = 3;
    let result = select(&candidates(), &plan).unwrap();
    assert_eq!(result.next_families, plan.new_families);
    assert_eq!(result.deferred_controls.unwrap().shortfall, 3);
    assert_eq!(
        result
            .decisions
            .iter()
            .filter(|d| d.reason.funded())
            .count(),
        3
    );
    assert!(!result.decisions.iter().any(|d| d.reason == Reason::Promote));
}

#[test]
fn duplicate_reservation_checks_mapping() {
    use super::super::canon::MAPPING_CHECKS;
    let mut rows = candidates();
    rows[6].design = Design::new(vec![1, 2], vec![(0, 1)]).unwrap();
    rows[7].design = Design::new(vec![2, 1], vec![(1, 0)]).unwrap();
    let before = MAPPING_CHECKS.get();
    let result = select(&rows, &lease()).unwrap();
    assert_eq!(result.decisions[7].reason, Reason::Duplicate(6));
    assert!(
        MAPPING_CHECKS.get() > before,
        "reservation removed without mapping"
    );
}

#[test]
fn invalid_rung_definition() {
    let mut plan = lease();
    plan.factor = 1;
    assert!(select(&candidates(), &plan).is_err());
    plan.factor = 2;
    plan.objectives.clear();
    let mut rows = candidates();
    for c in &mut rows {
        c.scores.clear();
    }
    assert!(select(&rows, &plan).is_err());
}

#[test]
fn duplicate_queue_family() {
    let mut plan = lease();
    plan.new_families.push(2);
    assert!(select(&candidates(), &plan).is_err());
}

#[test]
fn duplicate_candidate_id() {
    let mut rows = candidates();
    rows[8].id = 9;
    assert!(select(&rows, &lease()).is_err());
}

#[test]
fn measured_pilot_defers_until_capacity_returns() {
    let mut rows = candidates();
    rows.truncate(3);
    rows[2].family = 2;
    let mut plan = lease();
    plan.chosen = vec![0];
    plan.confirm.clear();
    plan.slots = 2;
    plan.seed = 2;
    plan.new_families = vec![2];
    for _ in 0..2 {
        let result = select(&rows, &plan).unwrap();
        assert_eq!(result.decisions[0].reason, Reason::Chosen);
        assert_eq!(result.decisions[1].reason, Reason::Control);
        assert_eq!(result.decisions[2].reason, Reason::FamilyQueue);
        assert_eq!(result.next_families, [2]);
        plan.new_families = result.next_families;
    }
    plan.slots += 1;
    assert_eq!(
        select(&rows, &plan).unwrap().decisions[2].reason,
        Reason::Pilot
    );
}

fn check_excluded_leader(eligibility: Eligibility, expected: Reason) {
    let mut rows = candidates();
    let mut plan = lease();
    plan.new_families.clear();
    plan.seed = 2;
    plan.objectives.push((Unit::Count, Preference::Maximize));
    for c in &mut rows {
        c.scores.push(Some(Value {
            unit: Unit::Count,
            amount: if c.id == 8 { 2. } else { 1. },
        }));
    }
    rows[3].tie = 0;
    rows[8].eligibility = eligibility;
    if let Reason::Duplicate(id) = expected {
        rows[8].design = rows[id as usize].design.clone();
    }
    let result = select(&rows, &plan).unwrap();
    assert_eq!(result.decisions[8].reason, expected);
    assert_eq!(result.decisions[3].reason, Reason::Promote);
}

#[test]
fn unauthorized_cannot_dominate() {
    check_excluded_leader(Eligibility::Unauthorized, Reason::Unauthorized);
}

#[test]
fn infeasible_cannot_dominate() {
    check_excluded_leader(Eligibility::Infeasible, Reason::Infeasible);
}

#[test]
fn duplicate_cannot_dominate() {
    check_excluded_leader(Eligibility::Eligible, Reason::Duplicate(2));
}

#[test]
fn asymmetric_timeout_marks_both_relatives() {
    let cube = |labels: [usize; 8]| {
        let mut edges = Vec::new();
        for v in 0..8 {
            for axis in 0..3 {
                edges.push((labels[v], labels[v ^ (1 << axis)]));
            }
        }
        Design::new(vec![0; 8], edges).unwrap()
    };
    let mut rows = candidates();
    // Number two opposite square faces cyclically, then swap labels 0 and 3.
    rows[1].design = cube([0, 1, 3, 2, 4, 5, 7, 6]);
    rows[9].design = cube([3, 1, 0, 2, 4, 5, 7, 6]);
    let mark = match [1, 9].map(|i| canonical_with_limit(&rows[i].design, 10)) {
        [Canonical::Decided(_), Canonical::Undecided(mark)]
        | [Canonical::Undecided(mark), Canonical::Decided(_)] => mark.possibly_equal,
        _ => panic!("only one cube labelling should exhaust the limit"),
    };
    assert_eq!(mark.len(), 561);
    let result = select_with_limit(&rows, &lease(), 10).unwrap();
    for i in [1, 9] {
        let row = &result.decisions[i];
        assert!(!matches!(row.reason, Reason::Duplicate(_)));
        assert_eq!(row.possibly_equal.as_ref(), Some(&mark));
    }
}

use super::*;

fn text(s: &str) -> V {
    V::Text(s.into())
}
fn number(n: f64) -> V {
    V::Bytes(n.to_le_bytes().into())
}
fn nums(xs: &[f64]) -> V {
    V::Bytes(
        xs.iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>()
            .into(),
    )
}
fn shape(dims: &[usize]) -> V {
    V::List(dims.iter().map(|&n| V::Int(n.into())).collect())
}
pub(super) fn raw(t: &Tensor) -> V {
    V::List(vec![
        text(&t.dtype),
        shape(&t.shape),
        V::Bytes(t.bytes.clone()),
    ])
}
fn workload(w: &Workload) -> V {
    let pop = w
        .population
        .iter()
        .map(|(k, v)| {
            V::List(vec![
                text(k),
                match v {
                    Population::Number(x) => number(*x),
                    Population::Bounds(xs) => V::List(xs.iter().copied().map(number).collect()),
                    Population::Categories(xs) => V::List(xs.iter().map(|v| text(v)).collect()),
                },
            ])
        })
        .collect();
    V::List(vec![
        text(&w.id),
        text(&w.op),
        shape(&[w.t, w.d, w.c]),
        text(&w.dtype),
        text(&w.device),
        text(&w.implementation),
        V::List(pop),
    ])
}

fn descriptor(check: &Check) -> V {
    let params = match check {
        Check::ScheduleConformance { schedule } => text(schedule),
        Check::WithinCertifiedBound => V::Null,
        Check::EmpiricalScreen {
            calibration: c,
            joint,
        } => V::List(vec![
            text(&c.id),
            workload(&c.workload),
            number(c.threshold),
            V::Bool(*joint),
        ]),
        Check::RationalAccuracyTarget {
            metric,
            numerator,
            denominator,
            units,
        } => V::List(vec![
            text(metric.name()),
            text(numerator),
            text(denominator),
            text(units),
        ]),
        Check::AccuracyTarget {
            metric,
            threshold,
            units,
        } => V::List(vec![text(metric.name()), number(*threshold), text(units)]),
    };
    V::List(vec![text(gate::CR[check.index()]), params])
}

// Embed each byte as one code point. This preserves the exact typed encoding
// without allocating a JSON value for every individual byte of the key.
fn encoded(value: &V) -> String {
    value.encode().into_iter().map(char::from).collect()
}

pub(super) fn key(policy: &Policy, work: &Workload, run: &Run) -> (gate::Key, V) {
    let outputs = policy
        .outputs
        .iter()
        .map(|o| match o {
            Output::Continuous(c) => V::List(vec![
                text(&c.name),
                text(&c.reference_dtype),
                text(&c.candidate_dtype),
                shape(&c.shape),
                V::Bool(c.expect_nonfinite),
                c.bound_id.as_deref().map_or(V::Null, text),
                V::List(c.checks.iter().map(descriptor).collect()),
            ]),
            Output::Discrete(d) => V::List(vec![
                text(&d.name),
                text(&d.check),
                V::Bytes(d.declaration.clone().into()),
                V::List(d.accepted_scopes.iter().map(|s| text(s)).collect()),
            ]),
        })
        .collect();
    let pi = V::List(vec![
        text(&policy.id),
        V::Int(policy.version.into()),
        V::List(outputs),
    ]);
    let provenance = V::List(vec![
        workload(work),
        V::Int(run.attempt.into()),
        V::Int(run.epoch.into()),
        V::List(run.seeds.iter().map(|&x| V::Int(x.into())).collect()),
        text(&run.input),
        text(&run.reference),
        text(&run.carry),
        text(&run.provenance),
        text(&run.evaluator),
    ]);
    let mut key = gate::Key {
        pi: Default::default(),
        s: run.subject.clone().into(),
        w: Default::default(),
    };
    key.pi["id"] = policy.id.clone().into();
    key.pi["version"] = policy.version.into();
    key.pi["definition"] = encoded(&pi).into();
    key.w["id"] = work.id.clone().into();
    key.w["provenance"] = encoded(&provenance).into();
    for o in &policy.outputs {
        if let Output::Continuous(c) = o {
            for check in &c.checks {
                if let Check::EmpiricalScreen { calibration, joint } = check {
                    let mut records = vec![calibration.id.clone()];
                    if *joint {
                        records.push("W2-B4-magnitude-oracle@1.1".into());
                    }
                    key.pi["oracles"][&c.name] = records.into();
                }
            }
        }
    }
    (key, V::List(vec![pi, text(&run.subject), provenance]))
}

pub(super) fn row(c: &Continuous, reference: &Data, candidate: &Data) -> V {
    let pair = |data: &Data| match data {
        Data::Native { tensor, mask } => (raw(tensor), mask.as_ref().map_or(V::Null, raw)),
        // Preserve the submitted bytes under a distinct tag even when
        // native structure validation will refuse this document.
        Data::Document(bytes) => (V::Bytes(bytes.clone().into()), V::Null),
    };
    let (r, rm) = pair(reference);
    let (y, ym) = pair(candidate);
    V::List(vec![
        text(&c.name),
        text(&c.reference_dtype),
        text(&c.candidate_dtype),
        shape(&c.shape),
        V::Bool(c.expect_nonfinite),
        r,
        y,
        rm,
        ym,
    ])
}

fn replay(r: Option<&Replay>) -> V {
    r.map_or(V::Null, |r| V::List(vec![text(&r.id), raw(&r.words)]))
}

pub(super) fn slots(c: &Continuous, e: &Evidence) -> V {
    let witness = replay(e.witness.as_ref());
    let bound = e.bound.as_ref().map_or(V::Null, |b| {
        V::List(vec![
            text(&b.id),
            V::Bool(b.hypotheses_checked),
            nums(&b.radii),
            witness.clone(),
        ])
    });
    let mut entries = vec![V::Null, bound.clone(), V::Null, V::Null];
    for check in &c.checks {
        entries[check.index()] = match check {
            Check::ScheduleConformance { .. } => V::List(vec![
                descriptor(check),
                replay(e.schedule.as_ref()),
                bound.clone(),
            ]),
            Check::WithinCertifiedBound => bound.clone(),
            Check::EmpiricalScreen { joint, .. } => {
                let mag = e
                    .magnitude
                    .as_ref()
                    .filter(|_| *joint)
                    .map_or(V::Null, |m| {
                        V::List(vec![
                            V::Int(m.n.into()),
                            nums(&m.values),
                            V::Bool(m.in_scope),
                        ])
                    });
                V::List(vec![
                    descriptor(check),
                    e.tier_p_attested.map_or(V::Null, V::Bool),
                    mag,
                    witness.clone(),
                ])
            }
            Check::AccuracyTarget { .. } | Check::RationalAccuracyTarget { .. } => {
                V::List(vec![descriptor(check), witness.clone()])
            }
        }
    }
    V::List(entries)
}

use mf_air::*;
fn refusal(required: Interaction) {
    let mut b = AirBuilder::new();
    let mut batch = Op::builtin("batch", Type::f32([]), 0);
    batch.interaction = required;
    let n = b.op(batch, &[]);
    let r = b.region(&[], &[n]);
    let mut arena = Arena::default();
    assert_eq!(arena.intern(&b, r), Err(Error::UnsupportedInteraction));
    assert_eq!(b.encode(r), Err(Error::UnsupportedInteraction));
    assert_eq!(arena.node_count(), 0);
}
#[test]
fn live_dialogue() {
    refusal(Interaction::Live)
}
#[test]
fn scheduler_fairness() {
    refusal(Interaction::Fairness)
}
#[test]
fn unbounded_wait() {
    refusal(Interaction::UnboundedWait)
}

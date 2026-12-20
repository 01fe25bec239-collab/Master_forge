//! The presets. One answer for one action.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preset {
    Strict,
    #[default]
    Balanced,
    Frontier,
}

// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Keep,
    DeleteFiller,
    DeleteOpener,
    DeleteRestart,
    DeleteCorrection,
}

impl Action {
    pub(crate) fn is_delete(self) -> bool {
        self != Self::Keep
    }
}

pub(super) const SPAN_NAMES: &[&str] = &[
    "O", "B_NUMBER", "I_NUMBER", "B_EMAIL", "I_EMAIL", "B_URL", "I_URL", "B_CODE", "I_CODE",
    "B_UNIT", "I_UNIT",
];

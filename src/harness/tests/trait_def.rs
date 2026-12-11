use super::HarnessError;
use crate::error::{AlephError, ErrorClass};

#[test]
fn cancelled_is_recoverable() {
    assert_eq!(HarnessError::Cancelled.class(), ErrorClass::Recoverable);
}

#[test]
fn stalled_turn_is_transient() {
    let e = HarnessError::StalledTurn {
        elapsed: std::time::Duration::from_secs(60),
    };
    assert_eq!(e.class(), ErrorClass::Transient);
}

#[test]
fn llm_delegates_to_inner() {
    let e = HarnessError::Llm(AlephError::network("net blip"));
    assert_eq!(e.class(), ErrorClass::Transient);
    let e = HarnessError::Llm(AlephError::authentication("anthropic", "bad key"));
    assert_eq!(e.class(), ErrorClass::Fixable);
}

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ModelError {
    #[error("{value:?} is not a valid {kind}")]
    BadId { kind: &'static str, value: String },
    #[error("malformed {what}: {detail}")]
    Malformed { what: &'static str, detail: String },
    #[error("invalid rule: {0}")]
    InvalidRule(String),
    #[error("invalid mapping: {0}")]
    InvalidMapping(String),
    #[error("invalid place: {0}")]
    InvalidPlace(String),
}

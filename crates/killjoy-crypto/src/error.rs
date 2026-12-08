use killjoy_model::{AccountId, ClientId, ModelError};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("malformed {what}: {detail}")]
    Malformed { what: &'static str, detail: String },
    #[error("unsupported version {0}")]
    Version(u32),
    #[error("signature does not verify")]
    BadSignature,
    #[error("client id {0} does not match the signing key")]
    ClientMismatch(ClientId),
    #[error("belongs to account {found}, expected {expected}")]
    WrongAccount {
        expected: AccountId,
        found: AccountId,
    },
    #[error("issuer {0} has no registered grant")]
    UnknownIssuer(ClientId),
    #[error("{0} holds no valid grant that allows this")]
    NotAuthorized(ClientId),
    #[error("could not encrypt to that key")]
    Encrypt,
    #[error("could not decrypt")]
    Decrypt,
    #[error("request time is {skew_ms} ms away from the verifier's clock")]
    ClockSkew { skew_ms: i64 },
    #[error(transparent)]
    Model(#[from] ModelError),
}

pub(crate) fn malformed(what: &'static str, detail: impl ToString) -> CryptoError {
    CryptoError::Malformed {
        what,
        detail: detail.to_string(),
    }
}

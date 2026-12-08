//! Random identifiers. Client ids come from [`crate::SignPublicKey::client_id`]
//! and core stream ids from [`crate::AccountSecret::stream_id`].

use killjoy_model::{AccountId, ClientId, EventId, PersonId, RuleId, StreamId, TimeMs};

use crate::encoding::{base32, random, sha256};

fn random_id(prefix: &str) -> String {
    format!("{prefix}{}", base32(&random::<16>()))
}

pub fn new_account_id() -> AccountId {
    AccountId::new_unchecked(random_id("a_"))
}

pub fn new_person_id() -> PersonId {
    PersonId::new_unchecked(random_id("p_"))
}

pub fn new_rule_id() -> RuleId {
    RuleId::new_unchecked(random_id("r_"))
}

/// A random id for a device's own `ext` stream.
pub fn new_ext_stream_id() -> StreamId {
    StreamId::new_unchecked(random_id("s_"))
}

/// The `ext` stream of an app or agent:
/// `s_` + base32(SHA-256(`"killjoy/ext/v1\n" + account + "\n" + client`)[0..16]).
/// Derived from the client, so the relay
/// can tell the one stream a device may clear once the client is revoked
/// (`docs/protocol.md`, "Clearing a revoked client's stream") without learning
/// the class of any other stream.
pub fn ext_stream_for(account: &AccountId, client: &ClientId) -> StreamId {
    let input = format!("killjoy/ext/v1\n{account}\n{client}");
    StreamId::new_unchecked(format!("s_{}", base32(&sha256(input.as_bytes())[..16])))
}

/// A ULID whose timestamp is `time`.
pub fn new_event_id(time: TimeMs) -> EventId {
    ulid(time, random())
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A ULID: 48 bits of milliseconds then 80 random bits, as 26 Crockford
/// base32 characters. Times outside the 48-bit range are clamped to it.
pub(crate) fn ulid(time: TimeMs, randomness: [u8; 10]) -> EventId {
    let ms = time.0.clamp(0, (1 << 48) - 1) as u128;
    let mut rand = [0u8; 16];
    rand[6..].copy_from_slice(&randomness);
    let value = (ms << 80) | u128::from_be_bytes(rand);
    let text = (0..26)
        .map(|i| CROCKFORD[((value >> (5 * (25 - i))) & 31) as usize] as char)
        .collect::<String>();
    EventId::new_unchecked(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_ids_are_well_formed() {
        assert!(AccountId::parse(new_account_id().as_str()).is_ok());
        assert!(PersonId::parse(new_person_id().as_str()).is_ok());
        assert!(RuleId::parse(new_rule_id().as_str()).is_ok());
        assert!(StreamId::parse(new_ext_stream_id().as_str()).is_ok());
        assert_ne!(new_account_id(), new_account_id());
    }

    #[test]
    fn ulids_match_the_spec_and_sort_by_time() {
        // The ULID spec's example id 01ARZ3NDEKTSV4RRFFQ69G5FAV has time 1469922850259.
        let id = ulid(TimeMs(1_469_922_850_259), [0; 10]);
        assert_eq!(id.as_str(), "01ARZ3NDEK0000000000000000");
        assert_eq!(
            ulid(TimeMs(0), [0xff; 10]).as_str(),
            "0000000000ZZZZZZZZZZZZZZZZ"
        );
        let id = new_event_id(TimeMs(1_796_500_000_000));
        assert!(EventId::parse(id.as_str()).is_ok());
        assert!(
            new_event_id(TimeMs(1_796_500_000_001)) > ulid(TimeMs(1_796_500_000_000), [0xff; 10])
        );
    }
}

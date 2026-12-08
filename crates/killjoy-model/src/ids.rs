use crate::ModelError;

fn is_base32_id(s: &str, prefix: &str) -> bool {
    match s.strip_prefix(prefix) {
        Some(rest) => {
            rest.len() == 26
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        }
        None => false,
    }
}

fn is_ulid(s: &str) -> bool {
    s.len() == 26
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J' | b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'))
}

// Deserializing an id doesn't check its form. The ids whose form matters,
// those joined into an envelope's signing input, are checked when an
// `Envelope` is read; a signed payload's client and issuer are bound to keys
// by `killjoy-crypto`. See "Identifiers" in docs/protocol.md.
macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident, $check:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Checks the form of the id. Use this for anything read from outside.
            pub fn parse(value: impl Into<String>) -> Result<Self, ModelError> {
                let value = value.into();
                let check: fn(&str) -> bool = $check;
                if check(&value) {
                    Ok(Self(value))
                } else {
                    Err(ModelError::BadId { kind: stringify!($name), value })
                }
            }

            /// Wraps a string without checking it, for ids this process made itself.
            pub fn new_unchecked(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = ModelError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }
    };
}

id_type!(
    /// `a_` + base32(16 random bytes).
    AccountId, |s| is_base32_id(s, "a_")
);
id_type!(
    /// `c_` + base32(SHA-256(signing public key)[0..16]).
    ClientId, |s| is_base32_id(s, "c_")
);
id_type!(
    /// `p_` + base32(16 random bytes).
    PersonId, |s| is_base32_id(s, "p_")
);
id_type!(
    /// `s_` + base32(16 bytes).
    StreamId, |s| is_base32_id(s, "s_")
);
id_type!(
    /// `r_` + base32(16 random bytes).
    RuleId, |s| is_base32_id(s, "r_")
);
id_type!(
    /// A ULID.
    EventId, is_ulid
);

impl RuleId {
    /// Checks the form of an id a block can be enforced under: a rule's
    /// (`r_`), or that of the block the engine makes for rules missing from
    /// another device (`m_` and the device's base32, which no rule event can
    /// carry; `docs/engine.md`, "Rules the engine makes"). For a receipt's
    /// rule, which may be either.
    pub fn parse_enforced(value: impl Into<String>) -> Result<Self, ModelError> {
        let value = value.into();
        if is_base32_id(&value, "m_") {
            Ok(Self(value))
        } else {
            Self::parse(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_well_formed_ids() {
        assert!(AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").is_ok());
        assert!(ClientId::parse("c_22223333444455556666777722").is_ok());
        assert!(EventId::parse("01JEF3K8Q2ZZZZZZZZZZZZZZZZ").is_ok());
    }

    #[test]
    fn an_enforced_rule_is_a_rules_or_the_missing_rules_block() {
        assert!(RuleId::parse("m_abcdefghijklmnopqrstuvwxyz").is_err());
        assert!(RuleId::parse_enforced("m_abcdefghijklmnopqrstuvwxyz").is_ok());
        assert!(RuleId::parse_enforced("r_abcdefghijklmnopqrstuvwxyz").is_ok());
        assert!(RuleId::parse_enforced("x_abcdefghijklmnopqrstuvwxyz").is_err());
        assert!(RuleId::parse_enforced("m_short").is_err());
    }

    #[test]
    fn rejects_wrong_prefix_length_and_alphabet() {
        assert!(AccountId::parse("c_abcdefghijklmnopqrstuvwxyz").is_err());
        assert!(AccountId::parse("a_short").is_err());
        assert!(AccountId::parse("a_ABCDEFGHIJKLMNOPQRSTUVWXYZ").is_err());
        assert!(AccountId::parse("a_abcdefghijklmnopqrstuvwx01").is_err());
        assert!(EventId::parse("01JEF3K8Q2ILOUZZZZZZZZZZZZ").is_err());
    }
}

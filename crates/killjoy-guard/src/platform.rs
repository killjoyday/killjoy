//! Mapping what the node asks a platform to enforce onto guard leases.
//!
//! Built only with the `platform` feature, for the Linux platform crate.
//! `docs/linux-guard.md` ("Wiring it into killjoyd") says where each function
//! is called from.

use killjoy_model::Matcher;
use killjoy_platform::DeviceState;

use crate::proto::{normalise_domain, LeaseRequest, Restriction, MAX_DOMAINS_PER_LEASE};

/// The domains a matcher stands for on the network. `domains_of_label` gives
/// the catalogue's and the account's domains for a service or a category.
/// Apps, sections and device selections have no network meaning.
pub fn domains_of(
    matcher: &Matcher,
    domains_of_label: &dyn Fn(&Matcher) -> Vec<String>,
) -> Vec<String> {
    let domains = match matcher {
        Matcher::Domain(domain) => vec![domain.clone()],
        Matcher::Service(_) | Matcher::Category(_) => domains_of_label(matcher),
        _ => Vec::new(),
    };
    domains
        .iter()
        .filter_map(|domain| normalise_domain(domain))
        .collect()
}

/// The lease for a device-wide state the node wants held, or `None` for a
/// state the guard has no part in (or one being lifted: to lift, leave the
/// lease out of the next `set`).
///
/// `hold_ms` is how long the state is certain to last: the engine's
/// `holds_until` for the block behind it, less the current time.
pub fn lease_for_state(
    state: &DeviceState,
    domains_of_label: &dyn Fn(&Matcher) -> Vec<String>,
    hold_ms: u64,
) -> Option<LeaseRequest> {
    let restriction = match state {
        DeviceState::SlowNetwork { kbps: Some(kbps) } => Restriction::SlowNetwork { kbps: *kbps },
        DeviceState::LockOut {
            active: true,
            allow,
            ..
        } => {
            let mut allow_domains: Vec<String> = allow
                .iter()
                .flat_map(|matcher| domains_of(matcher, domains_of_label))
                .collect();
            allow_domains.sort();
            allow_domains.dedup();
            // An allowlist too long for one lease is cut short, which is
            // the strict direction.
            allow_domains.truncate(MAX_DOMAINS_PER_LEASE);
            Restriction::LockOut { allow_domains }
        }
        _ => return None,
    };
    Some(LeaseRequest {
        restriction,
        hold_ms,
    })
}

/// The leases that block `matchers` on the network: none if they name no
/// domain, more than one if they name more than fit in a lease.
pub fn leases_for_block(
    matchers: &[Matcher],
    domains_of_label: &dyn Fn(&Matcher) -> Vec<String>,
    hold_ms: u64,
) -> Vec<LeaseRequest> {
    let mut domains: Vec<String> = matchers
        .iter()
        .flat_map(|matcher| domains_of(matcher, domains_of_label))
        .collect();
    domains.sort();
    domains.dedup();
    domains
        .chunks(MAX_DOMAINS_PER_LEASE)
        .map(|chunk| LeaseRequest {
            restriction: Restriction::BlockDomains {
                domains: chunk.to_vec(),
            },
            hold_ms,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(matcher: &Matcher) -> Vec<String> {
        match matcher {
            Matcher::Service(service) if service == "youtube" => {
                vec!["youtube.com".into(), "YouTu.be".into(), "notadomain".into()]
            }
            _ => Vec::new(),
        }
    }

    #[test]
    fn states_map_to_leases() {
        let slow = DeviceState::SlowNetwork { kbps: Some(64) };
        assert_eq!(
            lease_for_state(&slow, &labels, 5000),
            Some(LeaseRequest {
                restriction: Restriction::SlowNetwork { kbps: 64 },
                hold_ms: 5000
            })
        );
        assert_eq!(
            lease_for_state(&DeviceState::SlowNetwork { kbps: None }, &labels, 0),
            None
        );
        assert_eq!(
            lease_for_state(&DeviceState::Grayscale(true), &labels, 0),
            None
        );

        let lock = DeviceState::LockOut {
            active: true,
            allow: vec![
                Matcher::App("org.gnome.Maps".into()),
                Matcher::Domain("maps.example.org".into()),
                Matcher::Service("youtube".into()),
            ],
            screen_off: false,
        };
        let lease = lease_for_state(&lock, &labels, 0).unwrap();
        assert_eq!(
            lease.restriction,
            Restriction::LockOut {
                allow_domains: vec![
                    "maps.example.org".into(),
                    "youtu.be".into(),
                    "youtube.com".into()
                ]
            }
        );
        assert!(lease.normalised().is_ok());
        let lifted = DeviceState::LockOut {
            active: false,
            allow: vec![],
            screen_off: false,
        };
        assert_eq!(lease_for_state(&lifted, &labels, 0), None);
    }

    #[test]
    fn blocks_map_to_as_many_leases_as_their_domains_need() {
        let leases = leases_for_block(
            &[
                Matcher::Service("youtube".into()),
                Matcher::App("mpv".into()),
            ],
            &labels,
            60_000,
        );
        assert_eq!(leases.len(), 1);
        assert!(leases[0].clone().normalised().is_ok());
        assert!(leases_for_block(&[Matcher::App("mpv".into())], &labels, 0).is_empty());

        let many: Vec<Matcher> = (0..300)
            .map(|i| Matcher::Domain(format!("d{i}.example.com")))
            .collect();
        let leases = leases_for_block(&many, &labels, 0);
        assert_eq!(leases.len(), 2);
        assert!(leases.into_iter().all(|lease| lease.normalised().is_ok()));
    }
}

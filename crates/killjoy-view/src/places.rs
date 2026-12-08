//! Shared read views for reusable `core/place` definitions and live device
//! context (`core/context` + `core/location`), reused by `killjoy-node` and
//! `killjoy-web`.

use std::collections::{BTreeMap, BTreeSet};

use killjoy_api::{
    ContextEntryView, ContextResponse, LocationFixView, PlaceView, PlaceZoneView, Places,
};
use killjoy_engine::{Engine, Facts, Now};
use killjoy_model::{
    ClientId, ClientKind, Condition, CoreEvent, EventId, Location, MappingOp, PlaceZone,
    PlaceZoneKey, RuleKind, StreamClass, TimeMs, DEFAULT_LOCATION_MAX_AGE_MS, LOCATION_EVENT,
    PLACE_EVENT,
};

use crate::history::{History, Query};
use crate::ingest::shows_mapping;
use crate::roster::Roster;
use crate::ViewError;

/// Collects every place name referenced by `cond`.
pub fn collect_referenced_places(cond: &Condition, out: &mut BTreeSet<String>) {
    match cond {
        Condition::Place(pc) => {
            out.insert(pc.name.clone());
        }
        Condition::All(parts) | Condition::Any(parts) => {
            for p in parts {
                collect_referenced_places(p, out);
            }
        }
        Condition::Not(inner) => collect_referenced_places(inner, out),
        _ => {}
    }
}

/// Lists all named places with their active (or pending-removal) zones, live
/// match status, and live rule counts.
pub fn places(
    history: &dyn History,
    roster: &Roster,
    facts: &Facts,
    engine: &Engine,
    now: &Now,
) -> Result<Places, ViewError> {
    let rules_stream = roster.stream(StreamClass::Rules, None);
    let place_events = history.query(
        &Query::new()
            .stream(rules_stream)
            .kind(PLACE_EVENT)
            .oldest_first(),
    )?;

    #[derive(Clone)]
    struct ZoneState {
        op: MappingOp,
        zone: PlaceZone,
        at: TimeMs,
        order: (TimeMs, EventId),
        added_at: Option<TimeMs>,
        removed_received: Option<TimeMs>,
    }

    let mut by_place: BTreeMap<String, BTreeMap<PlaceZoneKey, ZoneState>> = BTreeMap::new();
    for ev in place_events {
        let Ok(Some(CoreEvent::Place(p))) = CoreEvent::from_body(&ev.body) else {
            continue;
        };
        if p.validate().is_err() || !shows_mapping(facts, &ev.sender, p.op) {
            continue;
        }
        let at = ev.received.unwrap_or(now.time);
        let order = (at, ev.id.clone());
        let zones = by_place.entry(p.name).or_default();
        let key = p.zone.key();
        match zones.get_mut(&key) {
            Some(existing) if existing.order >= order => {}
            Some(existing) => {
                if p.op == MappingOp::Add {
                    existing.added_at = Some(at);
                    existing.removed_received = None;
                } else {
                    existing.removed_received = ev.received;
                }
                existing.op = p.op;
                existing.zone = p.zone;
                existing.at = at;
                existing.order = order;
            }
            None => {
                zones.insert(
                    key,
                    ZoneState {
                        op: p.op,
                        zone: p.zone,
                        at,
                        order,
                        added_at: (p.op == MappingOp::Add).then_some(at),
                        removed_received: (p.op == MappingOp::Remove)
                            .then_some(ev.received)
                            .flatten(),
                    },
                );
            }
        }
    }

    // Gather live rules referencing each place so we know rule_count and
    // whether any pending removal is still waiting out a block's delay.
    let live_rules = engine.rules(facts, now);
    let mut rule_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut block_delays: BTreeMap<String, Vec<(u64, Option<TimeMs>)>> = BTreeMap::new();
    for state in &live_rules {
        if state.retired {
            continue;
        }
        let mut names = BTreeSet::new();
        collect_referenced_places(&state.rule.when, &mut names);
        if let Some(exit) = &state.rule.unless {
            collect_referenced_places(&exit.when, &mut names);
        }
        for name in names {
            *rule_counts.entry(name.clone()).or_default() += 1;
            if state.rule.kind == RuleKind::Block {
                block_delays
                    .entry(name)
                    .or_default()
                    .push((state.rule.retire.delay_ms, state.rule.retire.not_before));
            }
        }
    }

    // Read current Wi-Fi network and fresh location fixes for live matching.
    let current_ssid = latest_own_context(history, roster, facts)?
        .get("network")
        .map(|(v, _)| v.clone());
    let fresh_coords = fresh_subject_coords(history, roster, facts, now.time)?;

    let mut out = Vec::new();
    for (name, zones) in by_place {
        let delays = block_delays.get(&name);
        let mut zone_views = Vec::new();
        let mut inside = false;
        for state in zones.into_values() {
            let removing_at = if state.op == MappingOp::Remove {
                let Some(rem_recv) = state.removed_received else {
                    continue;
                };
                let maturity = delays
                    .into_iter()
                    .flatten()
                    .map(|(delay_ms, not_before)| {
                        let d = i64::try_from(*delay_ms).unwrap_or(i64::MAX);
                        let mut m = rem_recv.plus(d);
                        if let Some(nb) = not_before {
                            m = m.max(*nb);
                        }
                        m
                    })
                    .filter(|m| *m > now.time)
                    .max();
                if maturity.is_none() {
                    continue;
                }
                maturity
            } else {
                None
            };

            let matched = match &state.zone {
                PlaceZone::Wifi { ssid } => current_ssid.as_deref() == Some(ssid.as_str()),
                PlaceZone::Circle { .. } => fresh_coords
                    .iter()
                    .any(|(lat, lon)| state.zone.contains_point(*lat, *lon)),
            };
            inside |= matched;
            zone_views.push(PlaceZoneView {
                zone: state.zone,
                matched,
                added_at: state.added_at,
                removing_at,
            });
        }
        if zone_views.is_empty() {
            continue;
        }
        out.push(PlaceView {
            rule_count: rule_counts.get(&name).copied().unwrap_or(0),
            name,
            zones: zone_views,
            inside,
        });
    }

    Ok(Places { places: out })
}

/// Live device context (`core/context`), latest device location fixes
/// (`core/location`), matched places, and whether any live rule needs GPS.
pub fn context(
    history: &dyn History,
    roster: &Roster,
    facts: &Facts,
    engine: &Engine,
    now: &Now,
) -> Result<ContextResponse, ViewError> {
    let entries = latest_own_context(history, roster, facts)?
        .into_iter()
        .map(|(key, (value, observed_at))| ContextEntryView {
            key,
            value,
            observed_at,
        })
        .collect();

    let locations = latest_subject_locations(history, roster, facts, now.time)?
        .into_iter()
        .map(|(device, (loc, observed_at))| LocationFixView {
            this_device: device == facts.this_device,
            device_name: roster.name(&device),
            device,
            lat: loc.lat,
            lon: loc.lon,
            accuracy_m: loc.accuracy_m,
            observed_at,
        })
        .collect();

    let all_places = places(history, roster, facts, engine, now)?;
    let inside_places = all_places
        .places
        .iter()
        .filter(|p| p.inside)
        .map(|p| p.name.clone())
        .collect();
    let needs_location = all_places.places.iter().any(|p| {
        p.rule_count > 0
            && p.zones
                .iter()
                .any(|z| matches!(z.zone, PlaceZone::Circle { .. }))
    });

    Ok(ContextResponse {
        entries,
        locations,
        inside_places,
        needs_location,
    })
}

fn latest_own_context(
    history: &dyn History,
    roster: &Roster,
    facts: &Facts,
) -> Result<BTreeMap<String, (String, TimeMs)>, ViewError> {
    let detail = roster.stream(StreamClass::Detail, Some(&facts.this_device));
    let events = history.query(
        &Query::new()
            .stream(detail)
            .kind("core/context")
            .oldest_first(),
    )?;
    let mut out: BTreeMap<String, ((TimeMs, EventId), String)> = BTreeMap::new();
    for ev in events {
        if ev.sender != facts.this_device {
            continue;
        }
        if let Ok(Some(CoreEvent::Context(c))) = CoreEvent::from_body(&ev.body) {
            let order = (ev.body.time, ev.id);
            match out.get_mut(&c.key) {
                Some((existing, _)) if *existing >= order => {}
                _ => {
                    out.insert(c.key, (order, c.value));
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|(k, ((t, _), v))| (k, (v, t)))
        .collect())
}

fn latest_subject_locations(
    history: &dyn History,
    roster: &Roster,
    facts: &Facts,
    now: TimeMs,
) -> Result<BTreeMap<ClientId, (Location, TimeMs)>, ViewError> {
    let my_person = facts.clients.get(&facts.this_device).map(|c| &c.person);
    let state_stream = roster.stream(StreamClass::State, None);
    let events = history.query(
        &Query::new()
            .stream(state_stream)
            .kind(LOCATION_EVENT)
            .oldest_first(),
    )?;
    let mut out: BTreeMap<ClientId, ((TimeMs, EventId), Location)> = BTreeMap::new();
    for ev in events {
        let Some(client) = facts.clients.get(&ev.sender) else {
            continue;
        };
        if client.kind != ClientKind::Device
            || client.keeper
            || client.revoked.is_some_and(|r| r <= now)
        {
            continue;
        }
        if my_person.is_some_and(|p| &client.person != p) {
            continue;
        }
        if let Ok(Some(CoreEvent::Location(loc))) = CoreEvent::from_body(&ev.body) {
            let at = ev.received.unwrap_or(ev.body.time);
            let order = (at, ev.id);
            match out.get_mut(&ev.sender) {
                Some((existing, _)) if *existing >= order => {}
                _ => {
                    out.insert(ev.sender, (order, loc));
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|(c, ((t, _), loc))| (c, (loc, t)))
        .collect())
}

fn fresh_subject_coords(
    history: &dyn History,
    roster: &Roster,
    facts: &Facts,
    now: TimeMs,
) -> Result<Vec<(f64, f64)>, ViewError> {
    let max_age = i64::try_from(DEFAULT_LOCATION_MAX_AGE_MS).unwrap_or(i64::MAX);
    let locs = latest_subject_locations(history, roster, facts, now)?;
    Ok(locs
        .into_values()
        .filter(|(_, at)| *at <= now && now.since(*at) <= max_age)
        .filter_map(|(loc, _)| loc.coords())
        .collect())
}

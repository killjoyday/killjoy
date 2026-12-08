//! Usage as the summaries show it, derived from what devices observed.
//!
//! Devices record what was in front (`core/foreground`) and whether the
//! person was there (`core/presence`) as intervals. Usage is not recorded:
//! it is worked out from them, here for the summaries and in the engine for
//! rules, with the same function, `killjoy_model::observe::usage_pieces`. So a
//! total on the dashboard and the count a rule sees agree, and either can be
//! explained interval by interval. `core/usage` events, which devices
//! recorded before they recorded intervals, are read as they are.
//!
//! What sat in a floating mini viewer (`core/floating`) is use too, beside
//! what was in front. Its stretches overlap the foreground's, so a sum has
//! to leave one out wherever it would count the same time twice:
//! [`Used::counts_under`] and [`Used::beside`] say where.
//!
//! A device node and the web app both answer from here, so a browser shows
//! the same usage as `killjoy usage` on a device holding the same events.

use std::collections::BTreeMap;

use killjoy_model::observe::{usage_pieces, Basis, Interval, Playing, LONGEST_INTERVAL_MS};
use killjoy_model::summary;
use killjoy_model::{
    ClientId, CoreEvent, Decoded, EventId, Front, PresenceState, StreamClass, TimeMs, Usage,
};

use crate::history::Query;
use crate::view::Reader;
use crate::ViewError;

/// One stretch of use inside a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Used {
    /// The `core/foreground`, `core/floating` or `core/usage` event it
    /// comes from.
    pub event: EventId,
    pub device: ClientId,
    pub start: TimeMs,
    pub end: TimeMs,
    /// Why it counted; `None` for a `core/usage` event.
    pub basis: Option<Basis>,
    /// Its labels and items, with `seconds` the whole seconds of
    /// `[start, end)`. Labels are the catalogue's with the account's
    /// mappings applied now.
    pub usage: Usage,
    /// For time in a floating mini viewer over something in front, what was
    /// in front, labelled as `usage` is. `None` for everything else,
    /// including a viewer over a home screen.
    pub over: Option<Front>,
}

impl Used {
    pub fn ms(&self) -> i64 {
        self.end.since(self.start)
    }

    /// Whether this was a mini viewer beside something in front, whose own
    /// stretch covers the same time. A device's total leaves these out, so
    /// each minute counts once.
    pub fn beside(&self) -> bool {
        self.over.is_some()
    }

    /// Whether this adds to the sum for `key(usage)`: not when it was a
    /// mini viewer over something with the same key, which that sum already
    /// counts. `key` is given the labels of what was in front as a `Usage`
    /// with nothing else set.
    pub fn counts_under<K: PartialEq>(&self, key: impl Fn(&Usage) -> K) -> bool {
        self.over
            .as_ref()
            .is_none_or(|over| key(&over.as_usage()) != key(&self.usage))
    }

    /// Whether this adds to a sum over everything `counts` accepts: not
    /// when it was a mini viewer over something `counts` accepts too.
    pub fn counts_for(&self, counts: impl Fn(&Usage) -> bool) -> bool {
        counts(&self.usage)
            && !self
                .over
                .as_ref()
                .is_some_and(|over| counts(&over.as_usage()))
    }
}

impl Reader<'_> {
    /// The use inside `[from, to)` on every device this client holds
    /// intervals for, oldest first, each piece clipped to the window.
    /// Intervals this client is still growing (`Reader::open`) count up to
    /// now.
    ///
    /// With `active`, only the time the person was active: each piece is
    /// intersected with its device's `active` presence periods
    /// (`summary::intersect`), and `core/usage` events, which say nothing
    /// about presence, are left out.
    pub fn used_in(&self, from: TimeMs, to: TimeMs, active: bool) -> Result<Vec<Used>, ViewError> {
        // Recorded intervals are never longer than this, so one reaching
        // into the window starts no earlier.
        let query = Query::new()
            .kinds([
                "core/foreground",
                "core/floating",
                "core/presence",
                "core/usage",
            ])
            .from(from.minus(LONGEST_INTERVAL_MS))
            .to(to)
            .oldest_first();
        let mut events = self.history.query(&query)?;
        events.retain(|event| {
            self.facts.streams.get(&event.stream).is_some_and(|s| {
                s.class == StreamClass::Detail && s.owner.as_ref() == Some(&event.sender)
            })
        });
        events.extend(self.open.iter().cloned());

        let mut presence: BTreeMap<ClientId, Vec<Interval<PresenceState>>> = BTreeMap::new();
        for event in &events {
            if let Ok(Some(CoreEvent::Presence(p))) = CoreEvent::from_body(&event.body) {
                presence
                    .entry(event.sender.clone())
                    .or_default()
                    .push(Interval {
                        start: event.body.time,
                        end: end_of(event.body.time, p.duration_ms),
                        data: p.state,
                    });
            }
        }

        let mut out = Vec::new();
        for event in &events {
            match CoreEvent::from_body(&event.body) {
                Ok(Some(CoreEvent::Foreground(f))) => {
                    let start = event.body.time;
                    let end = end_of(start, f.duration_ms);
                    let seen = presence.get(&event.sender).map_or(&[][..], Vec::as_slice);
                    let playing = f.playing();
                    let usage = Usage {
                        seconds: 0,
                        app: f.app,
                        domain: f.domain,
                        service: f.service,
                        category: f.category,
                        section: f.section,
                        title: f.title,
                        media: (f.audible || f.video).then_some(true),
                        ..Usage::default()
                    };
                    let items = f.items.unwrap_or(0);
                    for piece in usage_pieces(start, end, playing, items, seen) {
                        let (a, b) = (piece.start.max(from), piece.end.min(to));
                        let items_here = piece.items > 0 && piece.start >= from && piece.start < to;
                        if b <= a && !items_here {
                            continue;
                        }
                        let mut usage = usage.clone();
                        usage.items = items_here.then_some(piece.items);
                        push(&mut out, event, a, b.max(a), Some(piece.basis), usage, None);
                    }
                }
                // Judged by presence as a foreground interval that plays
                // nothing (`docs/engine.md`, "Mini viewers").
                Ok(Some(CoreEvent::Floating(f))) => {
                    let start = event.body.time;
                    let end = end_of(start, f.duration_ms);
                    let seen = presence.get(&event.sender).map_or(&[][..], Vec::as_slice);
                    let usage = f.front().as_usage();
                    for piece in usage_pieces(start, end, Playing::Nothing, 0, seen) {
                        let (a, b) = (piece.start.max(from), piece.end.min(to));
                        if b > a {
                            let over = f.over.clone();
                            push(
                                &mut out,
                                event,
                                a,
                                b,
                                Some(piece.basis),
                                usage.clone(),
                                over,
                            );
                        }
                    }
                }
                Ok(Some(CoreEvent::Usage(usage))) => {
                    let start = event.body.time;
                    let end = start.plus(i64::from(usage.seconds) * TimeMs::SECOND);
                    let (a, b) = (start.max(from), end.min(to));
                    if b > a {
                        push(&mut out, event, a, b, None, usage, None);
                    }
                }
                _ => {}
            }
        }
        if active {
            out = only_active(out, &presence);
        }
        // Labels as people see them: the recorded ones are the catalogue's
        // (`labels.rs`); the account's mappings apply here.
        for used in &mut out {
            let u = &mut used.usage;
            if u.app.is_some() || u.domain.is_some() {
                let labels = self.labeler.labels(
                    u.app.as_deref(),
                    u.domain.as_deref(),
                    u.section.as_deref(),
                );
                u.service = labels.service;
                u.category = labels.category;
            }
            if let Some(over) = &mut used.over {
                if over.app.is_some() || over.domain.is_some() {
                    let labels = self.labeler.labels(
                        over.app.as_deref(),
                        over.domain.as_deref(),
                        over.section.as_deref(),
                    );
                    over.service = labels.service;
                    over.category = labels.category;
                }
            }
        }
        out.sort_by(|a, b| (a.start, &a.event).cmp(&(b.start, &b.event)));
        Ok(out)
    }
}

fn only_active(
    used: Vec<Used>,
    presence: &BTreeMap<ClientId, Vec<Interval<PresenceState>>>,
) -> Vec<Used> {
    let periods: BTreeMap<&ClientId, Vec<(TimeMs, TimeMs)>> = presence
        .iter()
        .map(|(device, intervals)| {
            let active = intervals
                .iter()
                .filter(|p| p.data == PresenceState::Active)
                .map(|p| (p.start, p.end))
                .collect();
            (device, active)
        })
        .collect();
    let mut out = Vec::new();
    for used in used.into_iter().filter(|u| u.basis.is_some()) {
        let active = periods.get(&used.device).map_or(&[][..], Vec::as_slice);
        let whole = [Interval {
            start: used.start,
            end: used.end,
            data: (),
        }];
        for part in summary::intersect(&whole, active) {
            let mut piece = used.clone();
            piece.start = part.start;
            piece.end = part.end;
            piece.usage.items = used.usage.items.filter(|_| part.start == used.start);
            piece.usage.seconds = seconds(part.len_ms());
            out.push(piece);
        }
    }
    out
}

/// Joins stretches of the same activity on one device that touch
/// (`summary::flood` with no gap): an interval split at the hour, say. A
/// joined stretch names its first event and title and sums the items.
/// `used` is ordered by start, as [`Reader::used_in`] returns it.
pub fn flood(used: Vec<Used>) -> Vec<Used> {
    let mut by_device: BTreeMap<ClientId, Vec<Interval<Used>>> = BTreeMap::new();
    for u in used {
        by_device
            .entry(u.device.clone())
            .or_default()
            .push(Interval {
                start: u.start,
                end: u.end,
                data: u,
            });
    }
    let mut out: Vec<Used> = Vec::new();
    for intervals in by_device.into_values() {
        let joined = summary::flood_with(intervals, 0, |last, next| {
            let same = last.basis == next.basis
                && last.over == next.over
                && Usage {
                    seconds: 0,
                    items: None,
                    title: None,
                    ..last.usage.clone()
                } == Usage {
                    seconds: 0,
                    items: None,
                    title: None,
                    ..next.usage.clone()
                };
            if same {
                last.usage.items = match (last.usage.items, next.usage.items) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
                };
            }
            same
        });
        out.extend(joined.into_iter().map(|iv| {
            let ms = iv.len_ms();
            let mut used = iv.data;
            used.start = iv.start;
            used.end = iv.end;
            used.usage.seconds = seconds(ms);
            used
        }));
    }
    out.sort_by(|a, b| (a.start, &a.event).cmp(&(b.start, &b.event)));
    out
}

fn seconds(ms: i64) -> u32 {
    u32::try_from(ms / TimeMs::SECOND).unwrap_or(u32::MAX)
}

fn push(
    out: &mut Vec<Used>,
    event: &Decoded,
    start: TimeMs,
    end: TimeMs,
    basis: Option<Basis>,
    mut usage: Usage,
    over: Option<Front>,
) {
    usage.seconds = seconds(end.since(start));
    out.push(Used {
        event: event.id.clone(),
        device: event.sender.clone(),
        start,
        end,
        basis,
        usage,
        over,
    });
}

fn end_of(start: TimeMs, duration_ms: u64) -> TimeMs {
    start.plus(i64::try_from(duration_ms).unwrap_or(i64::MAX))
}

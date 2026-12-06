//! Turns what a platform sees into usage events.
//!
//! The tracker is a small state machine with no clock of its own: every call
//! carries the time. It keeps one open foreground interval and emits a
//! `core/usage` event when that interval ends or grows past a minute, so a
//! crash loses at most a minute of use.

use mast_catalog::Catalog;
use mast_model::{CoreEvent, Notification, Session, SessionCause, SessionKind, TimeMs, Usage};

/// How long an open interval may grow before it is written out.
const FLUSH_AFTER_MS: i64 = 60_000;
/// If nothing at all is heard for this long, the device was asleep or the
/// service was stopped, and the gap doesn't count as use.
const MAX_GAP_MS: i64 = 3 * 60_000;
/// An app opened this soon after one of its notifications was opened by it.
const NOTIFICATION_CAUSE_MS: i64 = 10_000;

/// What is in front of the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foreground {
    pub app: Option<String>,
    pub domain: Option<String>,
    pub section: Option<String>,
    pub title: Option<String>,
}

impl Foreground {
    fn same_activity(&self, other: &Foreground) -> bool {
        self.app == other.app && self.domain == other.domain && self.section == other.section
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// A different app, site or section came to the front. `None` means
    /// nothing trackable is in front, such as the desktop or home screen.
    Foreground(Option<Foreground>),
    /// The person stopped using the device without locking it.
    Idle,
    /// The person came back from idle.
    Active,
    /// The session was locked or the screen went off.
    Locked,
    Unlocked,
    /// A notification arrived from this app.
    Notification {
        app: String,
    },
    /// Time passed. Send one at least every minute.
    Tick,
}

#[derive(Debug)]
struct Open {
    started: TimeMs,
    foreground: Foreground,
}

#[derive(Debug)]
pub struct Tracker {
    catalog: &'static Catalog,
    /// What is in front, whether or not it is being counted right now.
    foreground: Option<Foreground>,
    /// The interval being counted. `None` while idle, locked or with nothing in front.
    open: Option<Open>,
    idle: bool,
    locked: bool,
    last_heard: Option<TimeMs>,
    last_notification: Option<(String, TimeMs)>,
}

impl Tracker {
    pub fn new(catalog: &'static Catalog) -> Self {
        Self {
            catalog,
            foreground: None,
            open: None,
            idle: false,
            locked: false,
            last_heard: None,
            last_notification: None,
        }
    }

    /// The current foreground, if it is being counted.
    pub fn counting(&self) -> Option<&Foreground> {
        self.open.as_ref().map(|open| &open.foreground)
    }

    /// Feeds one signal in and returns the events to record, each with the
    /// time it happened.
    pub fn on(&mut self, at: TimeMs, signal: Signal) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        self.account_for_gap(at, &mut out);

        match signal {
            Signal::Foreground(next) => {
                let unchanged = match (&self.foreground, &next) {
                    (Some(current), Some(next)) => current.same_activity(next),
                    (None, None) => true,
                    _ => false,
                };
                if !unchanged {
                    self.close(at, &mut out);
                    if let Some(next) = &next {
                        out.push((at, self.session_open(at, next)));
                    }
                    self.foreground = next;
                    self.reopen(at);
                }
            }
            Signal::Idle => {
                self.close(at, &mut out);
                self.idle = true;
            }
            Signal::Active => {
                self.idle = false;
                self.reopen(at);
            }
            Signal::Locked => {
                self.close(at, &mut out);
                self.locked = true;
            }
            Signal::Unlocked => {
                self.locked = false;
                self.idle = false;
                out.push((
                    at,
                    CoreEvent::Session(Session {
                        kind: SessionKind::Unlock,
                        app: None,
                        service: None,
                        category: None,
                        cause: SessionCause::Unknown,
                    }),
                ));
                self.reopen(at);
            }
            Signal::Notification { app } => {
                let labels = self.catalog.labels(Some(&app), None);
                out.push((
                    at,
                    CoreEvent::Notification(Notification {
                        app: app.clone(),
                        service: labels.service,
                    }),
                ));
                self.last_notification = Some((app, at));
            }
            Signal::Tick => {
                let due = self
                    .open
                    .as_ref()
                    .is_some_and(|open| at.since(open.started) >= FLUSH_AFTER_MS);
                if due {
                    self.close(at, &mut out);
                    self.reopen(at);
                }
            }
        }

        self.last_heard = Some(at);
        out
    }

    /// Ends the open interval, for a clean shutdown.
    pub fn stop(&mut self, at: TimeMs) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        self.account_for_gap(at, &mut out);
        self.close(at, &mut out);
        out
    }

    /// If nothing was heard for a long time, or the clock went backwards, end
    /// the open interval where the silence began.
    fn account_for_gap(&mut self, at: TimeMs, out: &mut Vec<(TimeMs, CoreEvent)>) {
        let Some(last_heard) = self.last_heard else {
            return;
        };
        let gap = at.since(last_heard);
        if gap > MAX_GAP_MS {
            self.close(last_heard, out);
            self.reopen(at);
        } else if gap < 0 {
            // The clock moved back. Whatever was open can't be measured.
            self.open = None;
            self.reopen(at);
        }
    }

    fn reopen(&mut self, at: TimeMs) {
        if self.open.is_some() || self.idle || self.locked {
            return;
        }
        if let Some(foreground) = &self.foreground {
            self.open = Some(Open {
                started: at,
                foreground: foreground.clone(),
            });
        }
    }

    fn close(&mut self, at: TimeMs, out: &mut Vec<(TimeMs, CoreEvent)>) {
        let Some(open) = self.open.take() else { return };
        let seconds = at.since(open.started) / 1000;
        if seconds < 1 {
            return;
        }
        let labels = self.catalog.labels(
            open.foreground.app.as_deref(),
            open.foreground.domain.as_deref(),
        );
        out.push((
            open.started,
            CoreEvent::Usage(Usage {
                seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
                app: open.foreground.app,
                domain: open.foreground.domain,
                service: labels.service,
                category: labels.category,
                section: open.foreground.section,
                title: open.foreground.title,
                ..Usage::default()
            }),
        ));
    }

    fn session_open(&self, at: TimeMs, foreground: &Foreground) -> CoreEvent {
        let labels = self
            .catalog
            .labels(foreground.app.as_deref(), foreground.domain.as_deref());
        let from_notification = match (&self.last_notification, &foreground.app) {
            (Some((app, when)), Some(opened)) => {
                app == opened && at.since(*when) <= NOTIFICATION_CAUSE_MS
            }
            _ => false,
        };
        CoreEvent::Session(Session {
            kind: SessionKind::Open,
            app: foreground.app.clone(),
            service: labels.service,
            category: labels.category,
            cause: if from_notification {
                SessionCause::Notification
            } else {
                SessionCause::Unknown
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str) -> Signal {
        Signal::Foreground(Some(Foreground {
            app: Some(name.into()),
            ..Foreground::default()
        }))
    }

    fn usages(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, Option<String>, u32)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Usage(usage) => Some((at.0, usage.app.clone(), usage.seconds)),
                _ => None,
            })
            .collect()
    }

    fn tracker() -> Tracker {
        Tracker::new(Catalog::builtin())
    }

    #[test]
    fn switching_apps_closes_the_interval_and_labels_it() {
        let mut tracker = tracker();
        let opened = tracker.on(TimeMs(0), app("com.google.android.youtube"));
        assert!(
            matches!(&opened[0].1, CoreEvent::Session(s) if s.kind == SessionKind::Open && s.service.as_deref() == Some("youtube"))
        );

        let events = tracker.on(TimeMs(30_000), app("org.example.notes"));
        assert_eq!(
            usages(&events),
            vec![(0, Some("com.google.android.youtube".into()), 30)]
        );
        let CoreEvent::Usage(usage) = &events[0].1 else {
            panic!()
        };
        assert_eq!(usage.category.as_deref(), Some("video"));
    }

    #[test]
    fn a_title_change_alone_changes_nothing() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("firefox"));
        let same = Signal::Foreground(Some(Foreground {
            app: Some("firefox".into()),
            title: Some("Another tab".into()),
            ..Foreground::default()
        }));
        assert!(tracker.on(TimeMs(5_000), same).is_empty());
    }

    #[test]
    fn ticks_flush_long_intervals_without_losing_time() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        assert!(tracker.on(TimeMs(30_000), Signal::Tick).is_empty());
        assert_eq!(
            usages(&tracker.on(TimeMs(60_000), Signal::Tick)),
            vec![(0, Some("a".into()), 60)]
        );
        assert_eq!(
            usages(&tracker.on(TimeMs(75_000), app("b"))),
            vec![(60_000, Some("a".into()), 15)]
        );
    }

    #[test]
    fn idle_and_lock_stop_the_count_and_coming_back_resumes_it() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        assert_eq!(
            usages(&tracker.on(TimeMs(10_000), Signal::Idle)),
            vec![(0, Some("a".into()), 10)]
        );
        assert!(tracker.counting().is_none());
        tracker.on(TimeMs(50_000), Signal::Active);
        assert_eq!(
            usages(&tracker.on(TimeMs(55_000), Signal::Locked)),
            vec![(50_000, Some("a".into()), 5)]
        );

        let unlocked = tracker.on(TimeMs(100_000), Signal::Unlocked);
        assert!(matches!(&unlocked[0].1, CoreEvent::Session(s) if s.kind == SessionKind::Unlock));
        assert_eq!(
            usages(&tracker.on(TimeMs(102_000), app("b"))),
            vec![(100_000, Some("a".into()), 2)]
        );
    }

    #[test]
    fn a_long_silence_is_not_counted() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        tracker.on(TimeMs(20_000), Signal::Tick);
        // The laptop slept for an hour.
        let events = tracker.on(TimeMs(3_620_000), Signal::Tick);
        assert_eq!(usages(&events), vec![(0, Some("a".into()), 20)]);
        assert_eq!(
            usages(&tracker.on(TimeMs(3_630_000), app("b"))),
            vec![(3_620_000, Some("a".into()), 10)]
        );
    }

    #[test]
    fn a_clock_that_moves_back_discards_the_open_interval() {
        let mut tracker = tracker();
        tracker.on(TimeMs(100_000), app("a"));
        assert!(usages(&tracker.on(TimeMs(40_000), Signal::Tick)).is_empty());
        assert_eq!(
            usages(&tracker.on(TimeMs(45_000), app("b"))),
            vec![(40_000, Some("a".into()), 5)]
        );
    }

    #[test]
    fn an_open_soon_after_a_notification_is_caused_by_it() {
        let mut tracker = tracker();
        tracker.on(
            TimeMs(0),
            Signal::Notification {
                app: "com.instagram.android".into(),
            },
        );
        let events = tracker.on(TimeMs(4_000), app("com.instagram.android"));
        assert!(
            matches!(&events[0].1, CoreEvent::Session(s) if s.cause == SessionCause::Notification)
        );

        let later = tracker.on(TimeMs(60_000), app("other"));
        assert!(later
            .iter()
            .any(|(_, e)| matches!(e, CoreEvent::Session(s) if s.cause == SessionCause::Unknown)));
    }

    #[test]
    fn nothing_in_front_counts_nothing() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        assert_eq!(
            usages(&tracker.on(TimeMs(3_000), Signal::Foreground(None))).len(),
            1
        );
        assert!(tracker.on(TimeMs(90_000), Signal::Tick).is_empty());
        assert!(tracker.stop(TimeMs(95_000)).is_empty());
    }
}

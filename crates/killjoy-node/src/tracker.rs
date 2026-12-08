//! Turns what a platform sees into foreground and presence intervals.
//!
//! The tracker is a small state machine with no clock of its own: every call
//! carries the time. It keeps two streams of heartbeats (see
//! `killjoy_model::observe`): what is in front, and whether the person is
//! active, idle or locked out. Every signal, and every tick, reports the
//! current state of both; reports of the same thing within
//! [`PULSE_MS`] of each other grow one interval, anything else starts a new
//! one. A change is reported twice at the same instant, once as the old
//! state (so the old interval reaches the moment of the change) and once as
//! the new one.
//!
//! Nothing is recorded while the device is locked: locking finishes both
//! intervals.
//!
//! Sound that stops, or a visible video that stops playing, is held for
//! [`SOUND_HOLD_MS`] before the foreground stops counting as playing, so a
//! player pausing between tracks doesn't split the interval each time. A browser that stops naming a site is held
//! for [`SITE_HOLD_MS`] before the site leaves the front, so the moment
//! between two pages doesn't split the site's interval or make an open.
//!
//! Each open records what came to the front and what was in front before
//! it, so a limit on opens counts the moments the front moves into its
//! target (`killjoy_model::Session`).
//!
//! A third stream is what sits in a floating mini viewer
//! (picture-in-picture) beside what is in front, where a platform reports
//! one. Each of its intervals names what was in front throughout, so it
//! ends when the front changes as well as when the viewer does
//! (`killjoy_model::Floating`).
//!
//! Finished intervals come back from [`Tracker::on`] to be recorded. Those
//! still growing are in [`Tracker::open`], for the node to show the engine
//! as it goes. Intervals of no length are never recorded. Whether time
//! counts as use is decided later, from both streams together, by
//! `killjoy_model::observe::usage_pieces`.

use killjoy_catalog::Catalog;
use killjoy_model::observe::{Beats, Interval, LONGEST_INTERVAL_MS, PULSE_MS};
use killjoy_model::{
    CoreEvent, Floating, Foreground as ForegroundEvent, Front, Notification, Presence,
    PresenceState, Session, SessionCause, TimeMs,
};

/// An app opened this soon after one of its notifications was opened by it.
const NOTIFICATION_CAUSE_MS: i64 = 10_000;

/// When importing past observations, which are changes with nothing in
/// between, time is fed to the tracker in steps of this much so the state
/// between two changes is one interval.
pub const IMPORT_STEP_MS: i64 = PULSE_MS / 2;

/// How long what is in front still counts as playing after its sound stops
/// (or its visible video stops playing), as long as it stays in front. A gap between tracks, a seek or a
/// moment of buffering is shorter than this and changes nothing; a pause
/// longer than this ends the audible interval where the hold runs out. It
/// costs at most this much idle time counted per real stop, and it bounds
/// the intervals sound alone can make: each one but the first lasts at
/// least this long, so at most 120 an hour however the sound flickers, and
/// none at all for a player that never stops for longer.
pub const SOUND_HOLD_MS: i64 = 30_000;

/// How long a browser showing a site can report no site before the site
/// leaves the front. Between two pages, and while a tab is switched or a
/// page starts loading, a browser briefly names no site; a report of a site
/// within this time carries on as if nothing happened, so fast page changes
/// cost no events. A real switch to a blank tab or the browser's own pages
/// is counted as the site it left for this long.
pub const SITE_HOLD_MS: i64 = 3_000;

/// What is in front of the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foreground {
    pub app: Option<String>,
    pub domain: Option<String>,
    pub section: Option<String>,
    pub title: Option<String>,
    /// It is playing sound: a browser tab with audio, or an app with a
    /// running stream (`killjoy_platform::sound`).
    pub audible: bool,
    /// A video the person can plainly see is playing in it, with or without
    /// sound. Only the browser extension reports it (`docs/browser.md`,
    /// "Muted video").
    pub video: bool,
}

impl Foreground {
    /// Something is playing that makes idle time count: sound or a visible
    /// video.
    fn plays(&self) -> bool {
        self.audible || self.video
    }

    /// The same app, site and section: no new open.
    fn same_activity(&self, other: &Foreground) -> bool {
        self.app == other.app && self.domain == other.domain && self.section == other.section
    }

    /// `next` is this browser with no site: held for [`SITE_HOLD_MS`].
    fn loses_its_site(&self, next: &Foreground) -> bool {
        self.domain.is_some() && next.domain.is_none() && self.app == next.app
    }

    /// `held`: what it played before it stopped, less than
    /// [`SOUND_HOLD_MS`] ago.
    fn shown(&self, held: Option<Held>) -> Shown {
        Shown {
            app: self.app.clone(),
            domain: self.domain.clone(),
            section: self.section.clone(),
            audible: self.audible || held.is_some_and(|h| h.audible),
            video: self.video || held.is_some_and(|h| h.video),
        }
    }
}

/// What is in front stopped playing, and counts as still playing what it
/// played until `until` (see [`SOUND_HOLD_MS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    until: TimeMs,
    audible: bool,
    video: bool,
}

/// What makes two foreground reports the same interval. The title is left
/// out: a new tab title on the same site is the same activity, and an
/// interval keeps the title it started with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    app: Option<String>,
    domain: Option<String>,
    section: Option<String>,
    audible: bool,
    video: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signal {
    /// A different app, site or section came to the front, or the same one
    /// started or stopped playing sound or a visible video. `None` means nothing trackable is
    /// in front, such as the desktop or home screen.
    Foreground(Option<Foreground>),
    /// The person stopped using the device without locking it.
    Idle,
    /// The person came back from idle.
    Active,
    /// The session was locked or the screen went off.
    Locked,
    Unlocked,
    /// A different app took the floating mini viewer (picture-in-picture),
    /// or with `None` the viewer went away. Only the app, site and section
    /// are used.
    Floating(Option<Foreground>),
    /// A notification arrived from this app.
    Notification {
        app: String,
    },
    /// Time passed and nothing changed. Send one at least every 15 seconds
    /// while running, well inside the merge window.
    Tick,
}

#[derive(Debug)]
pub struct Tracker {
    catalog: &'static Catalog,
    /// What is in front, whether or not anyone is looking.
    front: Option<Foreground>,
    idle: bool,
    locked: bool,
    shown: Beats<Shown>,
    /// The title the open foreground interval started with.
    title: Option<String>,
    presence: Beats<PresenceState>,
    /// What is in a floating mini viewer, whether or not anyone is looking.
    viewer: Option<Foreground>,
    /// The viewer's intervals: what was in it and what was in front, with
    /// no length until one is recorded.
    floating: Beats<Floating>,
    last_notification: Option<(String, TimeMs)>,
    /// What is in front stopped playing and counts as playing until then
    /// (see [`SOUND_HOLD_MS`]).
    held: Option<Held>,
    /// The browser in front reported no site: it takes the front then,
    /// unless a site is reported first (see [`SITE_HOLD_MS`]).
    no_site: Option<(TimeMs, Foreground)>,
}

impl Tracker {
    pub fn new(catalog: &'static Catalog) -> Self {
        Self {
            catalog,
            front: None,
            idle: false,
            locked: false,
            shown: Beats::new(PULSE_MS),
            title: None,
            presence: Beats::new(PULSE_MS),
            viewer: None,
            floating: Beats::new(PULSE_MS),
            last_notification: None,
            held: None,
            no_site: None,
        }
    }

    /// Feeds one signal in and returns the events to record, each with the
    /// time it happened: finished intervals, opens, unlocks and
    /// notifications.
    pub fn on(&mut self, at: TimeMs, signal: Signal) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        self.end_holds(at, &mut out);
        // The state until now, before anything changes.
        self.beat(at, &mut out);
        match signal {
            Signal::Foreground(Some(next))
                if !self.locked
                    && self
                        .front
                        .as_ref()
                        .is_some_and(|current| current.loses_its_site(&next)) =>
            {
                // The site stays in front for now. A second report with no
                // site keeps the time the first one came.
                let until = self.no_site.as_ref().map_or(at.plus(SITE_HOLD_MS), |n| n.0);
                self.no_site = Some((until, next));
            }
            Signal::Foreground(next) => {
                self.no_site = None;
                self.change_front(at, next, &mut out);
            }
            Signal::Floating(next) => self.viewer = next,
            Signal::Idle => self.idle = true,
            Signal::Active => self.idle = false,
            Signal::Locked => {
                self.locked = true;
                self.held = None;
                // What the browser last reported is in front when it is
                // unlocked; nothing is in front while it is locked, so the
                // change makes no open.
                if let Some((_, next)) = self.no_site.take() {
                    self.front = Some(next);
                }
            }
            Signal::Unlocked => {
                self.locked = false;
                self.idle = false;
                out.push((at, CoreEvent::Session(Session::unlock())));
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
            Signal::Tick => {}
        }
        // And the state from now on.
        self.beat(at, &mut out);
        out
    }

    /// Puts `next` in front at `at`, recording an open if it is a different
    /// app, site or section.
    fn change_front(
        &mut self,
        at: TimeMs,
        next: Option<Foreground>,
        out: &mut Vec<(TimeMs, CoreEvent)>,
    ) {
        if let Some(next) = &next {
            if self
                .front
                .as_ref()
                .is_none_or(|current| !current.same_activity(next))
            {
                out.push((at, self.session_open(at, next)));
            }
        }
        self.held = self.hold(at, next.as_ref());
        self.front = next;
    }

    /// Finishes every interval, for a clean shutdown.
    pub fn stop(&mut self, at: TimeMs) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        self.end_holds(at, &mut out);
        self.beat(at, &mut out);
        if let Some(interval) = self.shown.finish() {
            self.push_foreground(interval, &mut out);
        }
        if let Some(interval) = self.presence.finish() {
            push_presence(interval, &mut out);
        }
        if let Some(interval) = self.floating.finish() {
            push_floating(interval, &mut out);
        }
        out
    }

    /// The intervals still growing, as the events they will be when
    /// finished: the foreground interval first, then presence, then the
    /// mini viewer's. Intervals of no length are left out.
    pub fn open(&self) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        if let Some(interval) = self.shown.newest() {
            self.push_foreground(interval.clone(), &mut out);
        }
        if let Some(interval) = self.presence.newest() {
            push_presence(interval.clone(), &mut out);
        }
        if let Some(interval) = self.floating.newest() {
            push_floating(interval.clone(), &mut out);
        }
        out
    }

    /// The foreground interval that has only just started (it has no
    /// length yet, so [`Tracker::open`] leaves it out) when its time will
    /// count as use: the person is active, or it plays. When it
    /// started and what is in front.
    pub fn starting(&self) -> Option<(TimeMs, &Foreground)> {
        let interval = self.shown.newest().filter(|i| i.len_ms() == 0)?;
        let front = self.front.as_ref()?;
        self.counting().then_some((interval.start, front))
    }

    /// Whether time from now on counts as use of what is in front or in a
    /// mini viewer: it is unlocked, and the person is active or what is in
    /// front plays sound or a visible video (or is in its hold). Going idle
    /// with nothing playing stops counting at once, though the intervals
    /// go on.
    pub fn counting(&self) -> bool {
        if self.locked {
            return false;
        }
        let front = self
            .front
            .as_ref()
            .is_some_and(|front| !self.idle || front.plays() || self.held.is_some());
        front || (self.viewer.is_some() && !self.idle)
    }

    /// When the next hold runs out, if one is running: the hold on what is
    /// in front after it stopped playing, after which counting may stop, or the hold on a
    /// site the browser no longer names, after which time counts toward
    /// the browser instead. Nothing reports either, so the node wakes for
    /// it.
    pub fn held_until(&self) -> Option<TimeMs> {
        match (
            self.held.map(|h| h.until),
            self.no_site.as_ref().map(|n| n.0),
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// When the foreground that is about to replace the current one stops
    /// counting as playing, and what it played: the current hold goes on
    /// while the same thing stays in front and plays nothing, and a new one
    /// starts when it stops playing. Anything else in front has its own
    /// sound and video, and no hold.
    fn hold(&self, at: TimeMs, next: Option<&Foreground>) -> Option<Held> {
        let current = self.front.as_ref()?;
        let next = next?;
        if !current.same_activity(next) || next.plays() {
            return None;
        }
        if current.plays() {
            Some(Held {
                until: at.plus(SOUND_HOLD_MS),
                audible: current.audible,
                video: current.video,
            })
        } else {
            self.held
        }
    }

    /// Ends the holds that ran out by `at`, in order, each where it ran
    /// out. A hold on playing: the playing interval reaches that moment and
    /// a silent one starts there. A site hold: the site's interval reaches
    /// that moment and the browser with no site comes to the front.
    fn end_holds(&mut self, at: TimeMs, out: &mut Vec<(TimeMs, CoreEvent)>) {
        loop {
            let sound = self.held.map(|h| h.until).filter(|until| *until <= at);
            let site = self
                .no_site
                .as_ref()
                .map(|n| n.0)
                .filter(|until| *until <= at);
            match (sound, site) {
                (Some(sound), Some(site)) if site < sound => self.end_site_hold(site, out),
                (Some(sound), _) => {
                    self.beat(sound, out);
                    self.held = None;
                    self.beat(sound, out);
                }
                (None, Some(site)) => self.end_site_hold(site, out),
                (None, None) => return,
            }
        }
    }

    /// The browser with no site comes to the front at `until`.
    fn end_site_hold(&mut self, until: TimeMs, out: &mut Vec<(TimeMs, CoreEvent)>) {
        self.beat(until, out);
        let next = self.no_site.take().map(|n| n.1);
        self.change_front(until, next, out);
        self.beat(until, out);
    }

    /// Whether the person is there. Nothing is recorded while locked:
    /// locking ends the foreground interval, so there is nothing for a
    /// locked presence to exclude, and a locked device costs no events.
    fn state(&self) -> Option<PresenceState> {
        if self.locked {
            None
        } else if self.idle {
            Some(PresenceState::Idle)
        } else {
            Some(PresenceState::Active)
        }
    }

    /// Reports the current state of both streams at `at`.
    fn beat(&mut self, at: TimeMs, out: &mut Vec<(TimeMs, CoreEvent)>) {
        match self.state() {
            Some(state) => {
                if let Some(finished) = self.presence.beat(at, state) {
                    push_presence(finished, out);
                }
                if self
                    .presence
                    .newest()
                    .is_some_and(|open| open.len_ms() >= LONGEST_INTERVAL_MS)
                {
                    if let Some(finished) = self.presence.finish() {
                        push_presence(finished, out);
                    }
                    self.presence.beat(at, state);
                }
            }
            None => {
                if let Some(finished) = self.presence.finish() {
                    push_presence(finished, out);
                }
            }
        }
        // Nothing is in front of a locked screen.
        let front = self.front.as_ref().filter(|_| !self.locked);
        match front {
            Some(front) => {
                let shown = front.shown(self.held);
                let title = front.title.clone();
                let starts = self.shown.newest().is_none_or(|open| open.data != shown);
                if let Some(finished) = self.shown.beat(at, shown.clone()) {
                    self.push_foreground(finished, out);
                }
                if self
                    .shown
                    .newest()
                    .is_some_and(|open| open.len_ms() >= LONGEST_INTERVAL_MS)
                {
                    if let Some(finished) = self.shown.finish() {
                        self.push_foreground(finished, out);
                    }
                    self.shown.beat(at, shown);
                }
                if starts || self.shown.newest().is_some_and(|open| open.start == at) {
                    self.title = title;
                }
            }
            None => {
                if let Some(finished) = self.shown.finish() {
                    self.push_foreground(finished, out);
                }
            }
        }
        // The mini viewer, beside what is in front. The same thing in both
        // places is recorded once, as what is in front.
        let floating = self
            .viewer
            .as_ref()
            .filter(|viewer| !self.locked && front.is_none_or(|front| !front.same_activity(viewer)))
            .map(|viewer| {
                let shown = self.front_of(viewer);
                Floating {
                    duration_ms: 0,
                    app: shown.app,
                    domain: shown.domain,
                    service: shown.service,
                    category: shown.category,
                    section: shown.section,
                    over: front.map(|front| self.front_of(front)),
                }
            });
        match floating {
            Some(floating) => {
                if let Some(finished) = self.floating.beat(at, floating.clone()) {
                    push_floating(finished, out);
                }
                if self
                    .floating
                    .newest()
                    .is_some_and(|open| open.len_ms() >= LONGEST_INTERVAL_MS)
                {
                    if let Some(finished) = self.floating.finish() {
                        push_floating(finished, out);
                    }
                    self.floating.beat(at, floating);
                }
            }
            None => {
                if let Some(finished) = self.floating.finish() {
                    push_floating(finished, out);
                }
            }
        }
    }

    fn push_foreground(&self, interval: Interval<Shown>, out: &mut Vec<(TimeMs, CoreEvent)>) {
        let duration_ms = interval.len_ms();
        if duration_ms == 0 {
            return;
        }
        let shown = interval.data;
        let labels = self
            .catalog
            .labels(shown.app.as_deref(), shown.domain.as_deref());
        out.push((
            interval.start,
            CoreEvent::Foreground(ForegroundEvent {
                duration_ms: u64::try_from(duration_ms).unwrap_or(0),
                app: shown.app,
                domain: shown.domain,
                service: labels.service,
                category: labels.category,
                section: shown.section,
                title: self.title.clone(),
                audible: shown.audible,
                video: shown.video,
                items: None,
            }),
        ));
    }

    /// An open of `foreground`, from what is in front now.
    fn session_open(&self, at: TimeMs, foreground: &Foreground) -> CoreEvent {
        let from_notification = match (&self.last_notification, &foreground.app) {
            (Some((app, when)), Some(opened)) => {
                app == opened && at.since(*when) <= NOTIFICATION_CAUSE_MS
            }
            _ => false,
        };
        let cause = if from_notification {
            SessionCause::Notification
        } else {
            SessionCause::Unknown
        };
        let from = self.front.as_ref().map(|front| self.front_of(front));
        CoreEvent::Session(Session::open(self.front_of(foreground), from, cause))
    }

    /// What `foreground` is, labelled from the catalogue.
    fn front_of(&self, foreground: &Foreground) -> Front {
        let labels = self
            .catalog
            .labels(foreground.app.as_deref(), foreground.domain.as_deref());
        Front {
            app: foreground.app.clone(),
            domain: foreground.domain.clone(),
            service: labels.service,
            category: labels.category,
            section: foreground.section.clone(),
        }
    }
}

fn push_floating(interval: Interval<Floating>, out: &mut Vec<(TimeMs, CoreEvent)>) {
    let duration_ms = interval.len_ms();
    if duration_ms == 0 {
        return;
    }
    out.push((
        interval.start,
        CoreEvent::Floating(Floating {
            duration_ms: u64::try_from(duration_ms).unwrap_or(0),
            ..interval.data
        }),
    ));
}

fn push_presence(interval: Interval<PresenceState>, out: &mut Vec<(TimeMs, CoreEvent)>) {
    let duration_ms = interval.len_ms();
    if duration_ms == 0 {
        return;
    }
    out.push((
        interval.start,
        CoreEvent::Presence(Presence {
            duration_ms: u64::try_from(duration_ms).unwrap_or(0),
            state: interval.data,
        }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::SessionKind;

    fn app(name: &str) -> Signal {
        Signal::Foreground(Some(Foreground {
            app: Some(name.into()),
            ..Foreground::default()
        }))
    }

    /// Finished foreground intervals as (start, app, milliseconds).
    fn fgs(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, Option<String>, u64)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Foreground(f) => Some((at.0, f.app.clone(), f.duration_ms)),
                _ => None,
            })
            .collect()
    }

    fn presences(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, PresenceState, u64)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Presence(p) => Some((at.0, p.state, p.duration_ms)),
                _ => None,
            })
            .collect()
    }

    fn tracker() -> Tracker {
        Tracker::new(Catalog::builtin())
    }

    /// Ticks every 15 seconds from `from` up to and including `to`.
    fn ticks(tracker: &mut Tracker, from: i64, to: i64) -> Vec<(TimeMs, CoreEvent)> {
        let mut out = Vec::new();
        let mut at = from;
        while at <= to {
            out.extend(tracker.on(TimeMs(at), Signal::Tick));
            at += 15_000;
        }
        out
    }

    #[test]
    fn switching_apps_finishes_the_interval_and_labels_it() {
        let mut tracker = tracker();
        let opened = tracker.on(TimeMs(0), app("com.google.android.youtube"));
        assert!(
            matches!(&opened[0].1, CoreEvent::Session(s) if s.kind == SessionKind::Open && s.service.as_deref() == Some("youtube"))
        );
        assert!(ticks(&mut tracker, 15_000, 30_000).is_empty());
        let events = tracker.on(TimeMs(37_000), app("org.example.notes"));
        assert_eq!(
            fgs(&events),
            vec![(0, Some("com.google.android.youtube".into()), 37_000)]
        );
        let CoreEvent::Foreground(f) = events
            .iter()
            .find(|(_, e)| matches!(e, CoreEvent::Foreground(_)))
            .unwrap()
            .1
            .clone()
        else {
            panic!()
        };
        assert_eq!(f.category.as_deref(), Some("video"));
    }

    #[test]
    fn steady_use_is_one_interval_an_hour() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        // Nothing finishes for most of an hour.
        assert!(ticks(&mut tracker, 15_000, 3_585_000).is_empty());
        let open = tracker.open();
        assert_eq!(fgs(&open), vec![(0, Some("a".into()), 3_585_000)]);
        assert_eq!(
            presences(&open),
            vec![(0, PresenceState::Active, 3_585_000)]
        );
        // Then the hour is done and the next begins where it ends.
        let hour = ticks(&mut tracker, 3_600_000, 3_600_000);
        assert_eq!(fgs(&hour), vec![(0, Some("a".into()), 3_600_000)]);
        assert_eq!(
            presences(&hour),
            vec![(0, PresenceState::Active, 3_600_000)]
        );
        ticks(&mut tracker, 3_615_000, 3_615_000);
        assert_eq!(
            fgs(&tracker.open()),
            vec![(3_600_000, Some("a".into()), 15_000)]
        );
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
    fn starting_to_play_sound_starts_a_new_interval_but_no_open() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("firefox"));
        let loud = Signal::Foreground(Some(Foreground {
            app: Some("firefox".into()),
            audible: true,
            ..Foreground::default()
        }));
        let events = tracker.on(TimeMs(10_000), loud);
        assert_eq!(fgs(&events), vec![(0, Some("firefox".into()), 10_000)]);
        assert!(!events
            .iter()
            .any(|(_, e)| matches!(e, CoreEvent::Session(_))));
        tracker.on(TimeMs(20_000), Signal::Tick);
        let CoreEvent::Foreground(open) = &tracker.open()[0].1 else {
            panic!("the foreground interval comes first")
        };
        assert!(open.audible);
    }

    fn sound(name: &str, audible: bool) -> Signal {
        Signal::Foreground(Some(Foreground {
            app: Some(name.into()),
            audible,
            ..Foreground::default()
        }))
    }

    /// Finished foreground intervals as (start, milliseconds, audible).
    fn heard(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, u64, bool)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Foreground(f) => Some((at.0, f.duration_ms, f.audible)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_short_pause_in_the_sound_changes_nothing() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), sound("mpv", true));
        let mut out = ticks(&mut tracker, 15_000, 60_000);
        // A second between tracks, several times.
        for start in [61_000, 190_000, 320_000] {
            out.extend(tracker.on(TimeMs(start), sound("mpv", false)));
            out.extend(tracker.on(TimeMs(start + 1_500), sound("mpv", true)));
            out.extend(ticks(&mut tracker, start + 15_000, start + 120_000));
        }
        assert!(heard(&out).is_empty(), "{out:?}");
        assert_eq!(heard(&tracker.open()), vec![(0, 440_000, true)]);
    }

    #[test]
    fn sound_that_stops_ends_the_audible_interval_after_the_hold() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), sound("mpv", true));
        ticks(&mut tracker, 15_000, 60_000);
        assert!(heard(&tracker.on(TimeMs(70_000), sound("mpv", false))).is_empty());
        // Still held at the next tick.
        assert!(heard(&tracker.on(TimeMs(85_000), Signal::Tick)).is_empty());
        assert!(tracker.starting().is_none());
        // The hold runs out at 100 s; the next tick finds it.
        let events = ticks(&mut tracker, 100_000, 100_000);
        assert_eq!(heard(&events), vec![(0, 100_000, true)]);
        assert!(ticks(&mut tracker, 115_000, 115_000).is_empty());
        assert_eq!(heard(&tracker.open()), vec![(100_000, 15_000, false)]);

        // A tick that comes late still ends the interval where the hold ran out.
        let mut tracker = super::Tracker::new(Catalog::builtin());
        tracker.on(TimeMs(0), sound("mpv", true));
        tracker.on(TimeMs(10_000), sound("mpv", false));
        let events = tracker.on(TimeMs(45_000), Signal::Tick);
        assert_eq!(heard(&events), vec![(0, 40_000, true)]);
        assert_eq!(heard(&tracker.open()), vec![(40_000, 5_000, false)]);
    }

    #[test]
    fn the_hold_belongs_to_what_was_in_front() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), sound("mpv", true));
        tracker.on(TimeMs(10_000), sound("mpv", false));
        // Another app comes to the front: its own silence, at once.
        let events = tracker.on(TimeMs(12_000), sound("notes", false));
        assert_eq!(heard(&events), vec![(0, 12_000, true)]);
        tracker.on(TimeMs(20_000), Signal::Tick);
        assert_eq!(heard(&tracker.open()), vec![(12_000, 8_000, false)]);
        // Coming back doesn't bring the old hold back.
        tracker.on(TimeMs(21_000), sound("mpv", false));
        tracker.on(TimeMs(25_000), Signal::Tick);
        assert_eq!(heard(&tracker.open()), vec![(21_000, 4_000, false)]);

        // Locking ends a hold too.
        tracker.on(TimeMs(30_000), sound("mpv", true));
        tracker.on(TimeMs(40_000), sound("mpv", false));
        tracker.on(TimeMs(41_000), Signal::Locked);
        tracker.on(TimeMs(50_000), Signal::Unlocked);
        tracker.on(TimeMs(55_000), Signal::Tick);
        assert_eq!(heard(&tracker.open()), vec![(50_000, 5_000, false)]);
    }

    #[test]
    fn sound_that_stops_while_idle_counts_until_the_hold_runs_out() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), sound("mpv", true));
        tracker.on(TimeMs(10_000), Signal::Idle);
        tracker.on(TimeMs(20_000), sound("mpv", false));
        // Just started and silent, but held: its time counts.
        let mut fresh = super::Tracker::new(Catalog::builtin());
        fresh.on(TimeMs(0), Signal::Idle);
        fresh.on(TimeMs(0), sound("mpv", true));
        fresh.on(TimeMs(0), sound("mpv", false));
        assert!(fresh.starting().is_some());
        let events = ticks(&mut tracker, 30_000, 60_000);
        assert_eq!(heard(&events), vec![(0, 50_000, true)]);
    }

    fn site(audible: bool, video: bool) -> Signal {
        Signal::Foreground(Some(Foreground {
            app: Some("firefox".into()),
            domain: Some("youtube.com".into()),
            audible,
            video,
            ..Foreground::default()
        }))
    }

    /// Finished foreground intervals as (start, milliseconds, audible, video).
    fn played(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, u64, bool, bool)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Foreground(f) => Some((at.0, f.duration_ms, f.audible, f.video)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_visible_video_keeps_idle_time_counting_and_is_held_when_it_ends() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), site(false, true));
        tracker.on(TimeMs(10_000), Signal::Idle);
        assert!(tracker.counting(), "idle, but a video plays in view");
        let mut out = ticks(&mut tracker, 15_000, 120_000);
        // The video ends at two minutes; it is held like sound.
        out.extend(tracker.on(TimeMs(120_000), site(false, false)));
        assert!(tracker.counting());
        assert_eq!(tracker.held_until(), Some(TimeMs(120_000 + SOUND_HOLD_MS)));
        out.extend(ticks(&mut tracker, 135_000, 165_000));
        assert!(!tracker.counting(), "idle and nothing playing");
        assert_eq!(played(&out), vec![(0, 150_000, false, true)]);
        assert_eq!(
            played(&tracker.open()),
            vec![(150_000, 15_000, false, false)]
        );
    }

    #[test]
    fn a_video_that_resumes_within_the_hold_changes_nothing() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), site(false, true));
        let mut out = ticks(&mut tracker, 15_000, 60_000);
        // The next video starts after a short countdown.
        out.extend(tracker.on(TimeMs(61_000), site(false, false)));
        out.extend(tracker.on(TimeMs(70_000), site(false, true)));
        out.extend(ticks(&mut tracker, 75_000, 120_000));
        assert!(played(&out).is_empty(), "{out:?}");
        assert_eq!(played(&tracker.open()), vec![(0, 120_000, false, true)]);
    }

    #[test]
    fn unmuting_a_video_moves_it_from_video_to_sound_without_an_open() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), site(false, true));
        let events = tracker.on(TimeMs(10_000), site(true, true));
        assert_eq!(played(&events), vec![(0, 10_000, false, true)]);
        assert!(!events
            .iter()
            .any(|(_, e)| matches!(e, CoreEvent::Session(_))));
        // Sound that stops while the video goes on: no hold needed, it
        // still plays.
        let events = tracker.on(TimeMs(20_000), site(false, true));
        assert_eq!(played(&events), vec![(10_000, 10_000, true, true)]);
        assert_eq!(tracker.held_until(), None);
    }

    #[test]
    fn idle_keeps_the_foreground_and_records_presence() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        let idle = tracker.on(TimeMs(10_000), Signal::Idle);
        assert!(fgs(&idle).is_empty());
        assert_eq!(presences(&idle), vec![(0, PresenceState::Active, 10_000)]);
        let back = tracker.on(TimeMs(50_000), Signal::Active);
        assert_eq!(
            presences(&back),
            vec![(10_000, PresenceState::Idle, 40_000)]
        );
        // Locking ends what was in front.
        let locked = tracker.on(TimeMs(55_000), Signal::Locked);
        assert_eq!(fgs(&locked), vec![(0, Some("a".into()), 55_000)]);
        assert_eq!(
            presences(&locked),
            vec![(50_000, PresenceState::Active, 5_000)]
        );
        assert!(fgs(&tracker.open()).is_empty());

        let unlocked = tracker.on(TimeMs(100_000), Signal::Unlocked);
        assert!(
            matches!(&unlocked.last().unwrap().1, CoreEvent::Session(s) if s.kind == SessionKind::Unlock)
        );
        // Nothing was recorded while locked.
        assert!(presences(&unlocked).is_empty());
        assert_eq!(
            fgs(&tracker.on(TimeMs(102_000), app("b"))),
            vec![(100_000, Some("a".into()), 2_000)]
        );
    }

    #[test]
    fn a_gap_longer_than_the_window_is_not_counted() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        ticks(&mut tracker, 15_000, 30_000);
        // The laptop slept for an hour.
        let events = tracker.on(TimeMs(3_630_000), Signal::Tick);
        assert_eq!(fgs(&events), vec![(0, Some("a".into()), 30_000)]);
        assert_eq!(presences(&events), vec![(0, PresenceState::Active, 30_000)]);
        assert_eq!(
            fgs(&tracker.on(TimeMs(3_640_000), app("b"))),
            vec![(3_630_000, Some("a".into()), 10_000)]
        );
    }

    #[test]
    fn a_tick_exactly_at_the_edge_of_the_window_still_merges() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        tracker.on(TimeMs(10_000), Signal::Tick);
        assert!(tracker
            .on(TimeMs(10_000 + PULSE_MS), Signal::Tick)
            .is_empty());
        let events = tracker.on(TimeMs(10_000 + 2 * PULSE_MS + 1), Signal::Tick);
        assert_eq!(
            fgs(&events),
            vec![(0, Some("a".into()), 10_000 + PULSE_MS as u64)]
        );
    }

    #[test]
    fn a_clock_that_moves_back_never_overlaps_or_loses_recorded_time() {
        let mut tracker = tracker();
        tracker.on(TimeMs(100_000), app("a"));
        tracker.on(TimeMs(130_000), Signal::Tick);
        assert!(tracker.on(TimeMs(40_000), Signal::Tick).is_empty());
        // A switch reported "before" the record ends happens where it ends.
        assert_eq!(
            fgs(&tracker.on(TimeMs(45_000), app("b"))),
            vec![(100_000, Some("a".into()), 30_000)]
        );
        tracker.on(TimeMs(140_000), Signal::Tick);
        assert_eq!(
            fgs(&tracker.open()),
            vec![(130_000, Some("b".into()), 10_000)]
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
        assert!(events.iter().any(
            |(_, e)| matches!(e, CoreEvent::Session(s) if s.cause == SessionCause::Notification)
        ));

        let later = tracker.on(TimeMs(60_000), app("other"));
        assert!(later
            .iter()
            .any(|(_, e)| matches!(e, CoreEvent::Session(s) if s.cause == SessionCause::Unknown)));
    }

    #[test]
    fn nothing_in_front_counts_nothing_and_stop_finishes_both() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        assert_eq!(
            fgs(&tracker.on(TimeMs(3_000), Signal::Foreground(None))).len(),
            1
        );
        assert!(ticks(&mut tracker, 15_000, 90_000).is_empty());
        let stopped = tracker.stop(TimeMs(95_000));
        assert!(fgs(&stopped).is_empty());
        assert_eq!(
            presences(&stopped),
            vec![(0, PresenceState::Active, 95_000)]
        );
        assert!(tracker.open().is_empty());
    }

    fn viewer(name: Option<&str>) -> Signal {
        Signal::Floating(name.map(|name| Foreground {
            app: Some(name.into()),
            ..Foreground::default()
        }))
    }

    /// Finished mini viewer intervals as (start, app, what was in front,
    /// milliseconds).
    fn floats(events: &[(TimeMs, CoreEvent)]) -> Vec<(i64, Option<String>, Option<String>, u64)> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Floating(f) => Some((
                    at.0,
                    f.app.clone(),
                    f.over.as_ref().and_then(|over| over.app.clone()),
                    f.duration_ms,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_mini_viewer_is_recorded_beside_what_is_in_front() {
        let mut tracker = tracker();
        // A video goes into the viewer as the person leaves it for the home
        // screen, then opens something else under it.
        tracker.on(TimeMs(0), app("video"));
        tracker.on(TimeMs(10_000), Signal::Foreground(None));
        assert!(tracker.on(TimeMs(10_000), viewer(Some("video"))).is_empty());
        assert!(tracker.counting());
        assert!(ticks(&mut tracker, 15_000, 60_000).is_empty());
        // What is in front changes: the viewer's interval ends there and
        // another starts, naming what it is over now.
        let events = tracker.on(TimeMs(70_000), app("notes"));
        assert_eq!(floats(&events), vec![(10_000, some("video"), None, 60_000)]);
        // Entering the viewer is not an open of the video; this is one of
        // notes, from nothing.
        assert_eq!(opens(&events).len(), 1);
        ticks(&mut tracker, 75_000, 120_000);
        // The viewer closes.
        let events = tracker.on(TimeMs(130_000), viewer(None));
        assert_eq!(
            floats(&events),
            vec![(70_000, some("video"), some("notes"), 60_000)]
        );
        assert!(fgs(&events).is_empty());
        let stopped = tracker.stop(TimeMs(140_000));
        assert!(floats(&stopped).is_empty());
        assert_eq!(fgs(&stopped), vec![(70_000, some("notes"), 70_000)]);
    }

    #[test]
    fn a_mini_viewer_stops_with_the_lock_and_carries_on_after_it() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), viewer(Some("video")));
        ticks(&mut tracker, 15_000, 30_000);
        let events = tracker.on(TimeMs(40_000), Signal::Locked);
        assert_eq!(floats(&events), vec![(0, some("video"), None, 40_000)]);
        assert!(!tracker.counting());
        assert!(ticks(&mut tracker, 45_000, 90_000).is_empty());
        tracker.on(TimeMs(100_000), Signal::Unlocked);
        ticks(&mut tracker, 105_000, 120_000);
        // Still growing: the node shows it to the engine after presence.
        let open = tracker.open();
        let CoreEvent::Floating(growing) = &open[open.len() - 1].1 else {
            panic!("no mini viewer interval is open: {open:?}");
        };
        assert_eq!(growing.duration_ms, 20_000);
        assert_eq!(
            floats(&tracker.stop(TimeMs(130_000))),
            vec![(100_000, some("video"), None, 30_000)]
        );
    }

    #[test]
    fn the_same_thing_in_front_and_in_the_viewer_is_recorded_once() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("video"));
        tracker.on(TimeMs(0), viewer(Some("video")));
        ticks(&mut tracker, 15_000, 60_000);
        // Something else comes to the front: only now is the viewer beside it.
        tracker.on(TimeMs(60_000), app("notes"));
        let stopped = tracker.stop(TimeMs(90_000));
        assert_eq!(
            floats(&stopped),
            vec![(60_000, some("video"), some("notes"), 30_000)]
        );
    }

    #[test]
    fn zero_length_intervals_are_never_recorded() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), app("a"));
        let events = tracker.on(TimeMs(0), app("b"));
        assert!(fgs(&events).is_empty());
        assert!(tracker.open().is_empty());
        assert!(tracker.stop(TimeMs(0)).is_empty());
    }

    fn page(domain: Option<&str>, section: Option<&str>) -> Signal {
        Signal::Foreground(Some(Foreground {
            app: Some("firefox".into()),
            domain: domain.map(Into::into),
            section: section.map(Into::into),
            ..Foreground::default()
        }))
    }

    /// Opens as (time, domain, section, the domain and section it came from).
    #[allow(clippy::type_complexity)]
    fn opens(
        events: &[(TimeMs, CoreEvent)],
    ) -> Vec<(
        i64,
        Option<String>,
        Option<String>,
        Option<(Option<String>, Option<String>)>,
    )> {
        events
            .iter()
            .filter_map(|(at, event)| match event {
                CoreEvent::Session(s) if s.kind == SessionKind::Open => Some((
                    at.0,
                    s.domain.clone(),
                    s.section.clone(),
                    s.from
                        .as_ref()
                        .map(|f| (f.domain.clone(), f.section.clone())),
                )),
                _ => None,
            })
            .collect()
    }

    fn some(text: &str) -> Option<String> {
        Some(text.into())
    }

    #[test]
    fn an_open_names_the_site_and_section_and_what_was_in_front() {
        let mut tracker = tracker();
        let mut out = tracker.on(TimeMs(0), page(None, None));
        out.extend(tracker.on(TimeMs(10_000), page(Some("youtube.com"), Some("feed"))));
        out.extend(tracker.on(TimeMs(20_000), page(Some("youtube.com"), Some("shorts"))));
        assert_eq!(
            opens(&out),
            vec![
                (0, None, None, None),
                (
                    10_000,
                    some("youtube.com"),
                    some("feed"),
                    Some((None, None))
                ),
                (
                    20_000,
                    some("youtube.com"),
                    some("shorts"),
                    Some((some("youtube.com"), some("feed")))
                ),
            ]
        );
        let shorts = out
            .iter()
            .rev()
            .find_map(|(_, e)| match e {
                CoreEvent::Session(s) => Some(s),
                _ => None,
            })
            .expect("an open");
        assert_eq!(shorts.service.as_deref(), Some("youtube"));
        assert_eq!(
            shorts.from.as_ref().and_then(|f| f.service.as_deref()),
            Some("youtube")
        );
    }

    #[test]
    fn a_moment_with_no_site_between_pages_changes_nothing() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), page(Some("reddit.com"), None));
        // The browser names no site while the next page loads, twice.
        let mut out = tracker.on(TimeMs(10_000), page(None, None));
        out.extend(tracker.on(TimeMs(10_400), page(Some("reddit.com"), None)));
        out.extend(tracker.on(TimeMs(14_000), page(None, None)));
        out.extend(tracker.on(
            TimeMs(14_000 + SITE_HOLD_MS - 1),
            page(Some("reddit.com"), None),
        ));
        out.extend(ticks(&mut tracker, 30_000, 60_000));
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(
            fgs(&tracker.open()),
            vec![(0, Some("firefox".into()), 60_000)]
        );

        // Between two sites, the next site comes from the first at once.
        let out = tracker.on(TimeMs(61_000), page(None, None));
        assert!(out.is_empty());
        let out = tracker.on(TimeMs(62_000), page(Some("example.org"), None));
        assert_eq!(fgs(&out), vec![(0, Some("firefox".into()), 62_000)]);
        assert_eq!(
            opens(&out),
            vec![(
                62_000,
                some("example.org"),
                None,
                Some((some("reddit.com"), None))
            )]
        );
    }

    #[test]
    fn a_site_the_browser_stops_naming_leaves_the_front_after_the_hold() {
        let mut tracker = tracker();
        tracker.on(TimeMs(0), page(Some("reddit.com"), None));
        assert!(tracker.on(TimeMs(20_000), page(None, None)).is_empty());
        assert_eq!(tracker.held_until(), Some(TimeMs(20_000 + SITE_HOLD_MS)));
        // A second report with no site doesn't put it off.
        assert!(tracker.on(TimeMs(21_000), page(None, None)).is_empty());
        // The node wakes when the hold runs out; a late tick does the same.
        let out = tracker.on(TimeMs(30_000), Signal::Tick);
        let blank = 20_000 + SITE_HOLD_MS;
        let ended: Vec<_> = out
            .iter()
            .filter_map(|(at, e)| match e {
                CoreEvent::Foreground(f) => Some((at.0, f.domain.clone(), f.duration_ms)),
                _ => None,
            })
            .collect();
        assert_eq!(ended, vec![(0, some("reddit.com"), blank as u64)]);
        assert_eq!(
            opens(&out),
            vec![(blank, None, None, Some((some("reddit.com"), None)))]
        );
        assert_eq!(tracker.held_until(), None);
        assert_eq!(
            fgs(&tracker.open()),
            vec![(blank, Some("firefox".into()), (30_000 - blank) as u64)]
        );

        // Locking during the hold: the browser with no site is in front
        // when it is unlocked, with no open while locked.
        let mut tracker = super::Tracker::new(Catalog::builtin());
        tracker.on(TimeMs(0), page(Some("reddit.com"), None));
        tracker.on(TimeMs(10_000), page(None, None));
        let locked = tracker.on(TimeMs(11_000), Signal::Locked);
        assert!(opens(&locked).is_empty());
        assert_eq!(tracker.held_until(), None);
        tracker.on(TimeMs(50_000), Signal::Unlocked);
        let back = tracker.on(TimeMs(51_000), page(Some("reddit.com"), None));
        assert_eq!(
            opens(&back),
            vec![(51_000, some("reddit.com"), None, Some((None, None)))]
        );
    }

    /// What the hold saves in an hour of fast clicking: a page every ten
    /// seconds, each preceded by half a second with no site, ticks every
    /// fifteen seconds.
    fn fast_clicking_hour(sites: &[&str]) -> (usize, usize) {
        let mut tracker = tracker();
        let mut out = tracker.on(TimeMs(0), page(Some(sites[0]), None));
        let mut tick = 15_000;
        for click in 1..360i64 {
            let at = click * 10_000;
            while tick < at {
                out.extend(tracker.on(TimeMs(tick), Signal::Tick));
                tick += 15_000;
            }
            out.extend(tracker.on(TimeMs(at), page(None, None)));
            let site = sites[click as usize % sites.len()];
            out.extend(tracker.on(TimeMs(at + 500), page(Some(site), None)));
        }
        out.extend(tracker.stop(TimeMs(3_600_000)));
        let foreground = out
            .iter()
            .filter(|(_, e)| matches!(e, CoreEvent::Foreground(_)))
            .count();
        (foreground, opens(&out).len())
    }

    #[test]
    fn fast_page_changes_cost_events_only_for_changes_of_site() {
        // Within one site: one interval, one open. Without the hold this
        // hour was 719 intervals and 719 opens.
        assert_eq!(fast_clicking_hour(&["reddit.com"]), (1, 1));
        // Between sites: an interval and an open per change. Without the
        // hold, 719 of each: every change was two.
        assert_eq!(
            fast_clicking_hour(&["reddit.com", "example.org"]),
            (360, 360)
        );
    }
}

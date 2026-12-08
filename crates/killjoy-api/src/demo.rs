//! A believable fortnight of data in a [`FakeBackend`], for developing and
//! reviewing the dashboard without a running service. Used by the
//! `dashboard-demo` example and the dashboard's end-to-end tests.
//!
//! Two devices (this laptop and a phone), an app and an agent on the account,
//! fourteen days of usage, sessions and notifications shaped like a working
//! week, and rules in each state the API can report. Everything is generated
//! from a fixed seed relative to `now`, so the same `now` gives the same data.

use killjoy_model::{
    AccountId, AddBlockCap, Body, Capabilities, ClientId, ClientKind, CoreEvent, Foreground,
    Heartbeat, Label, Mapping, MappingOp, Matcher, Notification, PersonId, Presence, PresenceState,
    Receipt, ReceiptKind, Report, Rule, RuleCaps, RuleId, RuleTime, Session, SessionCause,
    SessionKind, StreamClass, TimeMs, Usage, Zone,
};
use serde_json::json;

use crate::testing::{
    FakeBackend, AGENT_PAIRING_CODE, APP_PAIRING_CODE, DEVICE, OTHER_DEVICE, PAIRING_CODE, PERSON,
};
use crate::{
    AccountStatus, Activity, Decision, DeviceContribution, GrantSpec, GrantSummary, Retirement,
    RuleProgress, WatchMessage,
};

/// The demo's focus timer app, which posts `app.focus/session` events.
pub const FOCUS_APP: &str = "c_focustimeraaaaaaaaaaaaaaaa";
/// An agent on the account with a capped grant.
pub const AGENT: &str = "c_agentaaaaaaaaaaaaaaaaaaaaa";
/// A waiting device ready to be admitted with [`PAIRING_CODE`].
pub const WAITING_DEVICE: &str = "c_tabletaaaaaaaaaaaaaaaaaaaa";
/// A waiting app ready to be admitted with [`APP_PAIRING_CODE`].
pub const WAITING_APP: &str = "c_stravasyncaaaaaaaaaaaaaaaa";
/// A waiting agent ready to be admitted with [`AGENT_PAIRING_CODE`].
pub const WAITING_AGENT: &str = "c_focuscoachaaaaaaaaaaaaaaaa";
/// The zone the fake reports in `GET /status`.
pub const ZONE: &str = "Australia/Melbourne";
/// Another person in the account, and their phone.
pub const PARTNER: &str = "p_partneraaaaaaaaaaaaaaaaaa";
pub const PARTNER_PHONE: &str = "c_partnerphoneaaaaaaaaaaaaa";

const MINUTE: i64 = TimeMs::MINUTE;
const HOUR: i64 = TimeMs::HOUR;
const DAY: i64 = TimeMs::DAY;

/// A well-formed rule id spelling `name`, padded with `a`.
pub fn rule_id(name: &str) -> RuleId {
    let mut id: String = name
        .chars()
        .filter(|c| c.is_ascii_lowercase() || ('2'..='7').contains(c))
        .take(26)
        .collect();
    while id.len() < 26 {
        id.push('a');
    }
    RuleId::new_unchecked(format!("r_{id}"))
}

/// Small deterministic generator, so the demo looks the same on each run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    /// Uniform in `[low, high)`.
    fn range(&mut self, low: i64, high: i64) -> i64 {
        low + (self.next() % (high - low).max(1) as u64) as i64
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick<'a, T>(&mut self, weighted: &'a [(u32, T)]) -> &'a T {
        let total: u32 = weighted.iter().map(|(w, _)| w).sum();
        let mut roll = (self.next() % u64::from(total)) as u32;
        for (weight, item) in weighted {
            if roll < *weight {
                return item;
            }
            roll -= weight;
        }
        &weighted[weighted.len() - 1].1
    }
}

#[derive(Clone, Copy)]
struct Use {
    app: Option<&'static str>,
    domain: Option<&'static str>,
    service: Option<&'static str>,
    category: Option<&'static str>,
    section: Option<&'static str>,
    title: Option<&'static str>,
}

const fn app(app: &'static str, service: Option<&'static str>, category: &'static str) -> Use {
    Use {
        app: Some(app),
        domain: None,
        service,
        category: Some(category),
        section: None,
        title: None,
    }
}

const fn site(
    domain: &'static str,
    service: Option<&'static str>,
    category: Option<&'static str>,
) -> Use {
    Use {
        app: Some("firefox"),
        domain: Some(domain),
        service,
        category,
        section: None,
        title: None,
    }
}

const fn section(base: Use, section: &'static str) -> Use {
    Use {
        section: Some(section),
        ..base
    }
}

const fn titled(base: Use, title: &'static str) -> Use {
    Use {
        title: Some(title),
        ..base
    }
}

const CODE: Use = titled(
    app("code", Some("vscode"), "work/development"),
    "killjoy — Visual Studio Code",
);
const TERMINAL: Use = app("org.gnome.Console", None, "work");
const GITHUB: Use = site("github.com", Some("github"), Some("work/development"));
const SLACK: Use = app("Slack", Some("slack"), "work/chat");
const GMAIL_WEB: Use = site("mail.google.com", Some("gmail"), Some("mail"));
const HN: Use = site("news.ycombinator.com", Some("hacker_news"), Some("news"));
const YOUTUBE_WEB: Use = site("youtube.com", Some("youtube"), Some("video"));
const NETFLIX_WEB: Use = site("netflix.com", Some("netflix"), Some("video/streaming"));
const REDDIT_WEB: Use = site("reddit.com", Some("reddit"), Some("social/forums"));
const DISCORD: Use = app("discord", Some("discord"), "social/messaging");
const STEAM: Use = app("steam", Some("steam"), "games/launchers");
const SPOTIFY_DESKTOP: Use = app("Spotify", Some("spotify"), "music");
const WIKIPEDIA: Use = site("en.wikipedia.org", Some("wikipedia"), Some("education"));

const INSTAGRAM: Use = app("com.instagram.android", Some("instagram"), "social");
const WHATSAPP: Use = app("com.whatsapp", Some("whatsapp"), "social/messaging");
const YOUTUBE: Use = app("com.google.android.youtube", Some("youtube"), "video");
const TIKTOK: Use = app("com.zhiliaoapp.musically", Some("tiktok"), "social");
const REDDIT: Use = app("com.reddit.frontpage", Some("reddit"), "social/forums");
const SPOTIFY: Use = app("com.spotify.music", Some("spotify"), "music");
const MAPS: Use = app("com.google.android.apps.maps", Some("maps"), "navigation");
const GMAIL: Use = app("com.google.android.gm", Some("gmail"), "mail");
const PHONE: Use = app("com.google.android.dialer", Some("phone"), "essential");

/// One stretch of the day: what tends to be in front, and how long each go lasts.
struct Stretch {
    start_min: i64,
    end_min: i64,
    /// Percent of the stretch spent on a screen.
    busy: u64,
    uses: &'static [(u32, Use)],
    min_len: i64,
    max_len: i64,
}

fn laptop_day(weekend: bool) -> Vec<Stretch> {
    if weekend {
        return vec![
            Stretch {
                start_min: 10 * 60,
                end_min: 12 * 60 + 30,
                busy: 55,
                uses: &[
                    (4, YOUTUBE_WEB),
                    (3, HN),
                    (3, REDDIT_WEB),
                    (2, WIKIPEDIA),
                    (2, SPOTIFY_DESKTOP),
                ],
                min_len: 4,
                max_len: 25,
            },
            Stretch {
                start_min: 15 * 60,
                end_min: 18 * 60,
                busy: 60,
                uses: &[(5, STEAM), (2, DISCORD), (2, YOUTUBE_WEB)],
                min_len: 10,
                max_len: 50,
            },
            Stretch {
                start_min: 20 * 60,
                end_min: 23 * 60,
                busy: 75,
                uses: &[(5, NETFLIX_WEB), (3, YOUTUBE_WEB), (1, REDDIT_WEB)],
                min_len: 15,
                max_len: 55,
            },
        ];
    }
    vec![
        Stretch {
            start_min: 9 * 60,
            end_min: 12 * 60 + 15,
            busy: 85,
            uses: &[
                (10, CODE),
                (4, TERMINAL),
                (4, GITHUB),
                (2, SLACK),
                (2, GMAIL_WEB),
                (1, HN),
            ],
            min_len: 3,
            max_len: 40,
        },
        Stretch {
            start_min: 13 * 60,
            end_min: 17 * 60 + 30,
            busy: 80,
            uses: &[
                (9, CODE),
                (3, TERMINAL),
                (4, GITHUB),
                (3, SLACK),
                (1, GMAIL_WEB),
                (2, HN),
                (1, YOUTUBE_WEB),
                (1, REDDIT_WEB),
            ],
            min_len: 3,
            max_len: 35,
        },
        Stretch {
            start_min: 20 * 60,
            end_min: 22 * 60 + 45,
            busy: 70,
            uses: &[
                (5, YOUTUBE_WEB),
                (2, NETFLIX_WEB),
                (2, REDDIT_WEB),
                (2, HN),
                (2, DISCORD),
            ],
            min_len: 5,
            max_len: 40,
        },
    ]
}

const REELS: Use = section(INSTAGRAM, "reels");
const STORIES: Use = section(INSTAGRAM, "stories");
const FEED: Use = section(INSTAGRAM, "feed");
const SHORTS: Use = section(YOUTUBE, "shorts");

fn phone_day(weekend: bool) -> Vec<Stretch> {
    let morning = if weekend { 8 * 60 + 30 } else { 7 * 60 };
    vec![
        Stretch {
            start_min: morning,
            end_min: morning + 90,
            busy: 45,
            uses: &[
                (4, FEED),
                (3, STORIES),
                (4, WHATSAPP),
                (2, GMAIL),
                (2, SPOTIFY),
            ],
            min_len: 1,
            max_len: 12,
        },
        Stretch {
            start_min: 12 * 60 + 15,
            end_min: 13 * 60,
            busy: 70,
            uses: &[(4, REELS), (2, REDDIT), (2, SHORTS), (2, WHATSAPP)],
            min_len: 2,
            max_len: 12,
        },
        Stretch {
            start_min: 17 * 60 + 30,
            end_min: 18 * 60 + 45,
            busy: 60,
            uses: &[(4, SPOTIFY), (2, MAPS), (2, WHATSAPP), (1, PHONE)],
            min_len: 3,
            max_len: 25,
        },
        Stretch {
            start_min: 22 * 60 + 30,
            end_min: 23 * 60 + 50,
            busy: 65,
            uses: &[(5, REELS), (3, TIKTOK), (2, SHORTS), (1, WHATSAPP)],
            min_len: 3,
            max_len: 20,
        },
    ]
}

fn usage(use_: &Use, seconds: u32, items: Option<u32>) -> Usage {
    Usage {
        seconds,
        app: use_.app.map(Into::into),
        domain: use_.domain.map(Into::into),
        service: use_.service.map(Into::into),
        category: use_.category.map(Into::into),
        section: use_.section.map(Into::into),
        title: use_.title.map(Into::into),
        items,
        typing: None,
        media: None,
    }
}

/// Local midnight in the demo's zone for the day containing `at`.
fn local_midnight(at: TimeMs) -> TimeMs {
    let time = RuleTime {
        zone: Zone::Fixed(ZONE.into()),
        day_resets: 0,
    };
    // The zone is bundled with the engine, so this can't fail; fall back to
    // UTC midnight if it somehow does.
    killjoy_engine::day_start(&time, ZONE, at).unwrap_or(TimeMs(at.0 - at.0.rem_euclid(DAY)))
}

fn rule(value: serde_json::Value) -> Rule {
    let mut value = value;
    value["owner"] = json!(PERSON);
    value["subject"] = json!(PERSON);
    // The literals below are written to be valid rules.
    serde_json::from_value(value).expect("demo rules are valid")
}

/// A fake backend holding the demo's fortnight, ending at `now`.
pub fn fortnight(now: TimeMs) -> FakeBackend {
    let backend = FakeBackend::new();
    backend.set_account(Some(AccountStatus {
        account: AccountId::new_unchecked("a_demoaccountaaaaaaaaaaaaaa"),
        relay: "https://killjoy-relay.example.workers.dev".into(),
        connected: true,
        last_heard: Some(now.minus(4_000)),
        revoked: false,
    }));
    backend.set_status_counts(0, 0, 2);
    backend.add_device(OTHER_DEVICE, "Pixel 8");
    backend.update_device(OTHER_DEVICE, |d| {
        d.last_heartbeat = Some(now.minus(3 * MINUTE + 12_000));
        d.capabilities = Some(Capabilities {
            platform: "android".into(),
            observe: vec![
                "foreground".into(),
                "sections".into(),
                "notifications".into(),
                "sessions".into(),
            ],
            enforce: vec![
                "inform".into(),
                "wait".into(),
                "intent".into(),
                "grayscale".into(),
                "hide_section".into(),
                "hold_notifications".into(),
                "block".into(),
                "lock_out".into(),
            ],
        });
    });
    backend.update_device(DEVICE, |d| {
        d.name = "laptop".into();
        d.last_heartbeat = Some(now.minus(40_000));
    });
    backend.add_device(FOCUS_APP, "Focus timer");
    backend.update_device(FOCUS_APP, |d| {
        d.kind = ClientKind::App;
        d.grant = Some(GrantSummary::from_spec(&GrantSpec::default()));
    });
    backend.add_device(AGENT, "Claude (coach)");
    backend.update_device(AGENT, |d| {
        d.kind = ClientKind::Agent;
        d.grant = Some(GrantSummary::from_spec(&GrantSpec {
            read: vec![StreamClass::Summary, StreamClass::Rules],
            write: vec![StreamClass::Rules, StreamClass::Ext],
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(DAY as u64),
                }),
                add_allow: false,
                retire: false,
            }),
            expires_at: Some(now.plus(28 * DAY)),
        }));
    });

    backend.set_waiting_pairing(PAIRING_CODE, WAITING_DEVICE, "Tablet", ClientKind::Device);
    backend.set_waiting_pairing(
        APP_PAIRING_CODE,
        WAITING_APP,
        "Strava sync",
        ClientKind::App,
    );
    backend.set_waiting_pairing(
        AGENT_PAIRING_CODE,
        WAITING_AGENT,
        "Focus coach",
        ClientKind::Agent,
    );

    let mut random = Random(0x6d61_7374);
    let today = local_midnight(now);
    let mut video_laptop = 0i64;
    let mut video_phone = 0i64;
    let mut social_laptop = 0i64;
    let mut social_phone = 0i64;
    for days_ago in (0..=14i64).rev() {
        // Close enough for a demo: local midnights a whole number of days apart.
        let midnight = local_midnight(today.minus(days_ago * DAY - 2 * HOUR));
        let weekday = weekday_of(midnight);
        let weekend = weekday >= 6;
        for (device, stretches) in [
            (DEVICE, laptop_day(weekend)),
            (OTHER_DEVICE, phone_day(weekend)),
        ] {
            for stretch in stretches {
                let mut t =
                    midnight.plus(stretch.start_min * MINUTE + random.range(0, 10) * MINUTE);
                let end = midnight.plus(stretch.end_min * MINUTE);
                let mut first = true;
                while t < end && t < now {
                    let length = random.range(stretch.min_len * 60, stretch.max_len * 60 + 1);
                    let length = length.min(end.since(t) / 1000).min(now.since(t) / 1000);
                    if length < 30 {
                        break;
                    }
                    if random.chance(stretch.busy) {
                        let use_ = *random.pick(stretch.uses);
                        let scrolling = use_.section.is_some() || use_.service == Some("tiktok");
                        let items = scrolling.then_some((length / 9) as u32);
                        if days_ago == 0 && device == DEVICE {
                            let audible = use_
                                .category
                                .is_some_and(|c| killjoy_model::category_covers("video", c));
                            let duration_ms = (length * 1000) as u64;
                            backend.store_event(
                                device,
                                StreamClass::Detail,
                                CoreEvent::Foreground(Foreground {
                                    duration_ms,
                                    app: use_.app.map(Into::into),
                                    domain: use_.domain.map(Into::into),
                                    service: use_.service.map(Into::into),
                                    category: use_.category.map(Into::into),
                                    section: use_.section.map(Into::into),
                                    title: use_.title.map(Into::into),
                                    items,
                                    audible,
                                    video: false,
                                })
                                .to_body(t),
                                Some(t.plus(length * 1000 + 2_000)),
                            );
                            if audible && length >= 120 {
                                // First part active, last third idle while sound still plays (`audible`).
                                let active_secs = (length * 2) / 3;
                                let idle_secs = length - active_secs;
                                backend.store_event(
                                    device,
                                    StreamClass::Detail,
                                    CoreEvent::Presence(Presence {
                                        duration_ms: (active_secs * 1000) as u64,
                                        state: PresenceState::Active,
                                    })
                                    .to_body(t),
                                    Some(t.plus(active_secs * 1000 + 1_000)),
                                );
                                let idle_start = t.plus(active_secs * 1000);
                                backend.store_event(
                                    device,
                                    StreamClass::Detail,
                                    CoreEvent::Presence(Presence {
                                        duration_ms: (idle_secs * 1000) as u64,
                                        state: PresenceState::Idle,
                                    })
                                    .to_body(idle_start),
                                    Some(t.plus(length * 1000 + 1_000)),
                                );
                            } else {
                                backend.store_event(
                                    device,
                                    StreamClass::Detail,
                                    CoreEvent::Presence(Presence {
                                        duration_ms,
                                        state: PresenceState::Active,
                                    })
                                    .to_body(t),
                                    Some(t.plus(length * 1000 + 1_000)),
                                );
                            }
                        } else {
                            backend.store_event(
                                device,
                                StreamClass::Detail,
                                CoreEvent::Usage(usage(&use_, length as u32, items)).to_body(t),
                                Some(t.plus(length * 1000 + 2_000)),
                            );
                        }
                        if days_ago == 0
                            && use_
                                .category
                                .is_some_and(|c| killjoy_model::category_covers("video", c))
                        {
                            if device == DEVICE {
                                video_laptop += length;
                            } else {
                                video_phone += length;
                            }
                        }
                        if days_ago == 0
                            && use_
                                .category
                                .is_some_and(|c| killjoy_model::category_covers("social", c))
                        {
                            if device == DEVICE {
                                social_laptop += length;
                            } else {
                                social_phone += length;
                            }
                        }
                        if device == OTHER_DEVICE && (first || random.chance(30)) {
                            session(
                                &backend,
                                device,
                                t.minus(4_000),
                                SessionKind::Unlock,
                                None,
                                SessionCause::Unknown,
                            );
                        }
                        let cause =
                            if use_.category == Some("social/messaging") || random.chance(25) {
                                SessionCause::Notification
                            } else if random.chance(15) {
                                SessionCause::Link
                            } else {
                                SessionCause::Launcher
                            };
                        session(&backend, device, t, SessionKind::Open, Some(&use_), cause);
                        first = false;
                        t = t.plus(length * 1000);
                    }
                    t = t.plus(random.range(30, 6 * 60) * 1000);
                }
            }
        }
        // Notifications through the waking day.
        for _ in 0..random.range(25, 60) {
            let at =
                midnight.plus(random.range(7 * 60, 23 * 60) * MINUTE + random.range(0, 60) * 1000);
            if at >= now {
                continue;
            }
            let (device, app, service) = *random.pick(&[
                (6, (OTHER_DEVICE, "com.whatsapp", Some("whatsapp"))),
                (
                    4,
                    (OTHER_DEVICE, "com.instagram.android", Some("instagram")),
                ),
                (3, (OTHER_DEVICE, "com.google.android.gm", Some("gmail"))),
                (4, (DEVICE, "Slack", Some("slack"))),
                (2, (DEVICE, "discord", Some("discord"))),
                (1, (OTHER_DEVICE, "com.reddit.frontpage", Some("reddit"))),
            ]);
            backend.store_event(
                device,
                StreamClass::Detail,
                CoreEvent::Notification(Notification {
                    app: app.into(),
                    service: service.map(Into::into),
                })
                .to_body(at),
                Some(at.plus(1_500)),
            );
        }
        // Focus sessions from the focus timer app on weekdays.
        if !weekend {
            for start in [9 * 60 + 30, 14 * 60] {
                let at = midnight.plus(start * MINUTE);
                if at.plus(25 * MINUTE) < now {
                    backend.store_event(
                        FOCUS_APP,
                        StreamClass::Ext,
                        Body {
                            kind: "app.focus/session".into(),
                            time: at.plus(25 * MINUTE),
                            data: json!({ "minutes": 25, "label": "Deep work" }),
                        },
                        Some(at.plus(25 * MINUTE + 3_000)),
                    );
                }
            }
        }
        // A "worth it?" rating most evenings, and context changes.
        let evening = midnight.plus(21 * HOUR + 30 * MINUTE);
        if evening < now && random.chance(70) {
            backend.store_event(
                OTHER_DEVICE,
                StreamClass::Detail,
                CoreEvent::Report(Report {
                    kind: "worth_it".into(),
                    text: None,
                    value: Some(random.range(1, 6) as f64),
                    app: Some("com.instagram.android".into()),
                })
                .to_body(evening),
                Some(evening.plus(2_000)),
            );
        }
        for (minute, value) in [(8 * 60 + 40, "work"), (17 * 60 + 50, "home")] {
            let at = midnight.plus(minute * MINUTE);
            if !weekend && at < now {
                backend.store_event(
                    OTHER_DEVICE,
                    StreamClass::Detail,
                    CoreEvent::Context(killjoy_model::Context {
                        key: "location".into(),
                        value: value.into(),
                    })
                    .to_body(at),
                    Some(at.plus(2_000)),
                );
            }
        }
    }

    // Ensure today's demo has a midday laptop video interval once past lunch
    // so Video budget's explanation shows active and audible pieces alongside
    // Pixel 8's legacy core/usage intervals.
    let lunch_video = today.plus(12 * HOUR + 35 * MINUTE);
    if video_laptop == 0 && lunch_video.plus(12 * MINUTE) < now {
        let active_secs = 8 * 60;
        let idle_secs = 4 * 60;
        let total_secs = active_secs + idle_secs;
        backend.store_event(
            DEVICE,
            StreamClass::Detail,
            CoreEvent::Foreground(Foreground {
                duration_ms: (total_secs * 1000) as u64,
                app: YOUTUBE_WEB.app.map(Into::into),
                domain: YOUTUBE_WEB.domain.map(Into::into),
                service: YOUTUBE_WEB.service.map(Into::into),
                category: YOUTUBE_WEB.category.map(Into::into),
                section: None,
                title: Some("A short talk — YouTube".into()),
                items: None,
                audible: true,
                video: false,
            })
            .to_body(lunch_video),
            Some(lunch_video.plus(total_secs * 1000 + 2_000)),
        );
        backend.store_event(
            DEVICE,
            StreamClass::Detail,
            CoreEvent::Presence(Presence {
                duration_ms: (active_secs * 1000) as u64,
                state: PresenceState::Active,
            })
            .to_body(lunch_video),
            Some(lunch_video.plus(active_secs * 1000 + 1_000)),
        );
        backend.store_event(
            DEVICE,
            StreamClass::Detail,
            CoreEvent::Presence(Presence {
                duration_ms: (idle_secs * 1000) as u64,
                state: PresenceState::Idle,
            })
            .to_body(lunch_video.plus(active_secs * 1000)),
            Some(lunch_video.plus(total_secs * 1000 + 1_000)),
        );
        video_laptop += total_secs;
    }

    // Heartbeats: the latest from each device.
    for (device, ago, platform) in [
        (DEVICE, 40_000, "linux"),
        (OTHER_DEVICE, 3 * MINUTE + 12_000, "android"),
    ] {
        backend.store_event(
            device,
            StreamClass::State,
            CoreEvent::Heartbeat(Heartbeat {
                wants_keys: Vec::new(),
                version: 1,
                clock: now.minus(ago),
                platform: platform.into(),
                rules: None,
            })
            .to_body(now.minus(ago)),
            Some(now.minus(ago)),
        );
    }

    // Mappings: two additions made on this account.
    for (days_ago, member, label) in [
        (
            6,
            Matcher::Domain("github.com".into()),
            Label::Category("work".into()),
        ),
        (
            2,
            Matcher::Domain("nebula.tv".into()),
            Label::Category("video".into()),
        ),
    ] {
        let at = now.minus(days_ago * DAY + 3 * HOUR);
        backend.store_event(
            DEVICE,
            StreamClass::Rules,
            CoreEvent::Mapping(Mapping {
                op: MappingOp::Add,
                member,
                label,
            })
            .to_body(at),
            Some(at.plus(1_000)),
        );
    }

    rules(
        &backend,
        now,
        today,
        (video_laptop, video_phone),
        (social_laptop, social_phone),
    );
    backend
}

/// Switches a demo backend into the revoked-device state: the relay confirmed
/// this device was removed from the account, syncing stopped, and existing
/// rules continue to apply until the device rejoins.
pub fn set_revoked(backend: &FakeBackend, now: TimeMs) {
    backend.set_account(Some(AccountStatus {
        account: AccountId::new_unchecked("a_demoaccountaaaaaaaaaaaaaa"),
        relay: "https://killjoy-relay.example.workers.dev".into(),
        connected: false,
        last_heard: Some(now.minus(12 * MINUTE)),
        revoked: true,
    }));
    backend.set_relay_error(Some("this device was removed from the account".into()));
    backend.update_device(DEVICE, |d| d.valid = false);
}

fn session(
    backend: &FakeBackend,
    device: &str,
    at: TimeMs,
    kind: SessionKind,
    use_: Option<&Use>,
    cause: SessionCause,
) {
    backend.store_event(
        device,
        StreamClass::Detail,
        CoreEvent::Session(Session {
            kind,
            app: use_.and_then(|u| u.app).map(Into::into),
            service: use_.and_then(|u| u.service).map(Into::into),
            category: use_.and_then(|u| u.category).map(Into::into),
            domain: None,
            section: None,
            from: None,
            cause,
        })
        .to_body(at),
        Some(at.plus(2_000)),
    );
}

/// ISO weekday (1 Monday to 7 Sunday) of a local midnight in the demo zone.
fn weekday_of(midnight: TimeMs) -> i64 {
    // 1970-01-01 was a Thursday. Adding a few hours keeps a local midnight
    // (which is the previous UTC day in zones east of UTC) on its local date.
    let local_days = (midnight.0 + 12 * HOUR).div_euclid(DAY);
    (local_days + 3).rem_euclid(7) + 1
}

fn next_day_reset(today: TimeMs, now: TimeMs, reset_min: i64) -> TimeMs {
    let candidate = today.plus(reset_min * MINUTE);
    if candidate > now {
        candidate
    } else {
        local_midnight(today.plus(26 * HOUR)).plus(reset_min * MINUTE)
    }
}

fn next_schedule_edge(
    today: TimeMs,
    now: TimeMs,
    days: &[i64],
    start_min: i64,
    end_min: i64,
) -> (bool, Option<TimeMs>, Option<TimeMs>) {
    let crosses = end_min <= start_min;
    let mut in_force = false;
    let mut until: Option<TimeMs> = None;
    let mut next_start: Option<TimeMs> = None;
    for offset in -1..=8i64 {
        let day = local_midnight(today.plus(offset * DAY + 2 * HOUR));
        let wd = weekday_of(day);
        if !days.is_empty() && !days.contains(&wd) {
            continue;
        }
        let start = day.plus(start_min * MINUTE);
        let end = if crosses {
            local_midnight(day.plus(26 * HOUR)).plus(end_min * MINUTE)
        } else {
            day.plus(end_min * MINUTE)
        };
        if start <= now && now < end {
            in_force = true;
            until = Some(until.map_or(end, |u| u.min(end)));
        } else if start > now {
            next_start = Some(next_start.map_or(start, |n| n.min(start)));
        }
    }
    if in_force {
        (true, until, None)
    } else {
        (false, None, next_start)
    }
}

fn shared_progress(laptop: i64, phone: i64, limit: f64) -> RuleProgress {
    let mut by_device = Vec::new();
    if laptop > 0 {
        by_device.push(DeviceContribution {
            device: ClientId::new_unchecked(DEVICE),
            name: Some("laptop".into()),
            this_device: true,
            value: laptop as f64,
        });
    }
    if phone > 0 {
        by_device.push(DeviceContribution {
            device: ClientId::new_unchecked(OTHER_DEVICE),
            name: Some("Pixel 8".into()),
            this_device: false,
            value: phone as f64,
        });
    }
    by_device.sort_by(|a, b| b.value.total_cmp(&a.value));
    RuleProgress {
        value: (laptop + phone) as f64,
        limit,
        shared: true,
        by_device,
    }
}

fn rules(
    backend: &FakeBackend,
    now: TimeMs,
    today: TimeMs,
    video_by_device: (i64, i64),
    social_by_device: (i64, i64),
) {
    let (video_laptop, video_phone) = video_by_device;
    let (social_laptop, social_phone) = social_by_device;
    let video_today = video_laptop + video_phone;
    let social_today = social_laptop + social_phone;

    let video = rule_id("videobudget");
    let bedtime = rule_id("bedtime");
    let loop_ = rule_id("reelsloop");
    let earn = rule_id("earnsocial");
    let work = rule_id("workhoursnewssocial");
    let always = rule_id("phoneandmaps");
    let hn = rule_id("hnallow");
    let focus = rule_id("focusnow");
    let evening_reddit = rule_id("eveningreddit");
    let lock = rule_id("lockweekend");
    let games = rule_id("gameslimit");
    let future = rule_id("futurerule");

    // Allows first: the oldest rule on the account.
    backend.insert_rule(
        rule(json!({
            "id": always, "kind": "allow", "name": "Phone and maps, always",
            "target": { "any": [{ "service": "phone" }, { "service": "maps" }, { "category": "essential" }] },
        })),
        now.minus(13 * DAY + 5 * HOUR),
        |s| {
            s.wins_against = vec![bedtime.clone(), focus.clone()];
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": video, "kind": "block", "name": "Video budget",
            "target": { "any": [{ "category": "video" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 2700.0 } },
            "action": [{ "do": "slow_network", "kbps": 150 }, { "do": "block" }],
            "on_silence": { "policy": "count_as_usage", "after_ms": 900_000 },
            "retire": { "delay_ms": 86_400_000 }
        })),
        now.minus(11 * DAY + 2 * HOUR),
        |s| {
            s.in_force = video_today > 2700;
            if s.in_force {
                s.in_force_until = Some(next_day_reset(today, now, 240));
            }
            s.progress = Some(shared_progress(video_laptop, video_phone, 2700.0));
        },
    );

    let (bed_in, bed_until, bed_next) = next_schedule_edge(today, now, &[], 23 * 60, 6 * 60 + 30);
    backend.insert_rule(
        rule(json!({
            "id": bedtime, "kind": "block", "name": "Bedtime",
            "target": { "all_except": [] },
            "when": { "schedule": { "start": 23 * 60, "end": 6 * 60 + 30 } },
            "action": [{ "do": "lock_out", "allow": [{ "service": "phone" }, { "service": "clock" }] }, { "do": "block", "close": true }],
            "retire": { "delay_ms": 86_400_000 }
        })),
        now.minus(12 * DAY + 7 * HOUR),
        |s| {
            s.sender = Some(ClientId::new_unchecked(OTHER_DEVICE));
            s.in_force = bed_in;
            s.in_force_until = bed_until;
            s.next_start = bed_next;
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": loop_, "kind": "block", "name": "Break the Reels loop",
            "target": { "any": [{ "section": { "service": "instagram", "section": "reels" } }, { "section": { "service": "youtube", "section": "shorts" } }] },
            "when": { "aggregate": { "source": "target_opens", "window": { "rolling_ms": 600_000 }, "scope": "local", "cmp": "at_least", "value": 4.0 } },
            "action": [{ "do": "hide_section" }, { "do": "wait", "seconds": 30 }, { "do": "block" }],
            "retire": { "delay_ms": 86_400_000 }
        })),
        now.minus(8 * DAY),
        |s| {
            s.sender = Some(ClientId::new_unchecked(OTHER_DEVICE));
            s.in_force = false;
            s.progress = Some(RuleProgress {
                value: 2.0,
                limit: 4.0,
                shared: false,
                by_device: Vec::new(),
            });
            s.retiring = vec![Retirement {
                event: killjoy_model::EventId::new_unchecked("01JDEM0RET1RE0000000000000"),
                requested: Some(now.minus(6 * HOUR)),
                at: Some(now.minus(6 * HOUR).plus(DAY)),
                needs_approval: false,
            }];
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": earn, "kind": "block", "name": "Earn your social time",
            "target": { "any": [{ "category": "social" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 1800.0 } },
            "unless": {
                "when": { "aggregate": { "source": { "events": { "type": "app.focus/session", "field": "minutes", "from": FOCUS_APP } }, "window": "day", "scope": "shared", "cmp": "at_least", "value": 50.0 } },
                "grants_ms": 1_800_000
            },
            "action": [{ "do": "intent" }, { "do": "block" }],
            "retire": { "delay_ms": 86_400_000 }
        })),
        now.minus(9 * DAY + 4 * HOUR),
        |s| {
            s.in_force = false;
            s.progress = Some(shared_progress(social_laptop, social_phone, 1800.0));
            if social_today > 1800 {
                s.lifted = true;
                s.lifted_until = Some(now.plus(19 * MINUTE));
            }
        },
    );

    let (work_in, work_until, work_next) =
        next_schedule_edge(today, now, &[1, 2, 3, 4, 5], 9 * 60, 17 * 60);
    backend.insert_rule(
        rule(json!({
            "id": work, "kind": "block", "name": "Work hours: no news or social",
            "target": { "any": [{ "category": "news" }, { "category": "social" }] },
            "when": { "all": [
                { "schedule": { "days": [1, 2, 3, 4, 5], "start": 9 * 60, "end": 17 * 60 } },
                { "not": { "context": { "key": "focus_mode", "is": "off" } } },
                { "any": [
                    { "context": { "key": "location", "is": "work" } },
                    { "aggregate": { "source": "target_seconds", "window": "hour", "scope": "shared", "cmp": "over", "value": 600.0 } }
                ] }
            ] },
            "action": [{ "do": "intent" }, { "do": "wait", "seconds": 60 }, { "do": "block" }],
            "time": { "zone": ZONE, "day_resets": 240 },
            "on_silence": { "policy": "enforce", "after_ms": 1_800_000 },
            "retire": { "delay_ms": 10_800_000, "approver": "p_partneraaaaaaaaaaaaaaaaaa" }
        })),
        now.minus(10 * DAY + 6 * HOUR),
        |s| {
            s.in_force = work_in;
            s.in_force_until = work_until;
            s.next_start = work_next;
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": hn, "kind": "allow", "name": "Hacker News at lunch",
            "target": { "any": [{ "domain": "news.ycombinator.com" }] },
            "when": { "schedule": { "start": 12 * 60, "end": 13 * 60 } }
        })),
        now.minus(HOUR + 10 * MINUTE),
        |_| {},
    );

    backend.insert_rule(
        rule(json!({
            "id": focus, "kind": "block", "name": "Focus session",
            "target": { "any": [{ "category": "social" }, { "category": "video" }, { "category": "news" }] },
            "when": { "between": { "from": now.minus(20 * MINUTE).0, "to": now.plus(30 * MINUTE).0 } },
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 0, "not_before": now.plus(30 * MINUTE).0 }
        })),
        now.minus(20 * MINUTE),
        |s| {
            s.in_force = true;
            s.in_force_until = Some(now.plus(30 * MINUTE));
        },
    );

    let (reddit_in, reddit_until, reddit_next) =
        next_schedule_edge(today, now, &[], 21 * 60, 23 * 60);
    backend.insert_rule(
        rule(json!({
            "id": evening_reddit, "kind": "block", "name": "Evening Reddit pause",
            "target": { "any": [{ "service": "reddit" }] },
            "when": { "schedule": { "start": 21 * 60, "end": 23 * 60 } },
            "action": [{ "do": "wait", "seconds": 30 }, { "do": "block" }],
            "retire": { "delay_ms": 43_200_000 }
        })),
        now.minus(2 * DAY + 3 * HOUR),
        |s| {
            s.sender = Some(ClientId::new_unchecked(AGENT));
            s.in_force = reddit_in;
            s.in_force_until = reddit_until;
            s.next_start = reddit_next;
        },
    );

    let lock_from = now.minus(5 * DAY + 3 * HOUR);
    backend.insert_rule(
        rule(json!({
            "id": lock, "kind": "block", "name": "Lock now",
            "target": { "all_except": [] },
            "when": { "between": { "from": lock_from.0, "to": lock_from.plus(2 * HOUR).0 } },
            "action": [{ "do": "lock_out", "allow": [{ "service": "phone" }] }, { "do": "block", "close": true }],
            "retire": { "delay_ms": 0, "not_before": lock_from.plus(2 * HOUR).0 }
        })),
        lock_from,
        |s| {
            s.in_force = false;
            s.retired = Some(lock_from.plus(2 * HOUR));
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": games, "kind": "block", "name": "Games: two hours a week",
            "target": { "any": [{ "category": "games" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "week", "scope": "shared", "cmp": "over", "value": 7200.0 } },
            "action": [{ "do": "inform" }, { "do": "block" }],
            "retire": { "delay_ms": 3_600_000 }
        })),
        now.minus(14 * DAY),
        |s| {
            s.in_force = false;
            s.retired = Some(now.minus(3 * DAY + 2 * HOUR));
        },
    );

    // A block with a way through, as the phone app makes one: two passes a
    // day, one of them used.
    let passes = rule_id("chesspasses");
    let pass_uses = json!({ "events": { "type": "core/attestation",
        "matching": { "kind": "pass", "subject": passes.as_str() } } });
    backend.insert_rule(
        rule(json!({
            "id": passes, "kind": "block", "name": "Chess, with passes",
            "target": { "any": [{ "service": "chess_com" }, { "service": "lichess" }] },
            "action": [{ "do": "block" }],
            "unless": {
                "when": { "all": [
                    { "aggregate": { "source": pass_uses, "window": { "rolling_ms": 60_000 }, "scope": "local", "cmp": "at_least", "value": 1.0 } },
                    { "aggregate": { "source": pass_uses, "window": "day", "scope": "local", "cmp": "under", "value": 3.0 } }
                ] },
                "grants_ms": 600_000
            },
            "retire": { "delay_ms": 86_400_000 }
        })),
        now.minus(5 * DAY),
        |s| {
            s.way_through = Some(crate::WayState {
                way: crate::WayThrough {
                    how: crate::WayHow::Ask { wait_minutes: 0 },
                    opens_minutes: 10,
                    cap: Some(crate::WayCap {
                        count: 2,
                        per: crate::WayPer::Day,
                    }),
                },
                used: Some(1),
                opens_at: None,
                earned_seconds: None,
                arrived_late: false,
                waiting_for_relay: None,
                open_request: None,
                last_answer: None,
                approver_valid: None,
                retry_after: None,
            });
        },
    );

    backend.insert_rule(
        rule(json!({
            "id": future, "kind": "block", "name": "Shared with a newer phone app",
            "target": { "any": [{ "service": "tiktok" }] },
            "action": [{ "do": "block" }],
            "min_version": killjoy_model::MODEL_VERSION + 1,
            "retire": { "delay_ms": 604_800_000 }
        })),
        now.minus(DAY + 5 * HOUR),
        |s| s.unreadable = true,
    );

    // A rule a partner made about this person, waiting for them to accept
    // it on a device (`docs/protocol.md`, "Accepting a rule about you").
    let mut dinner = rule(json!({
        "id": rule_id("dinnerphones"), "kind": "block", "name": "Phones away at dinner",
        "target": { "all_except": [{ "service": "phone" }] },
        "when": { "schedule": { "start": 18 * 60 + 30, "end": 19 * 60 + 30 } },
        "action": [{ "do": "lock_out", "allow": [{ "service": "phone" }] }],
        "time": { "zone": ZONE, "day_resets": 240 },
        "retire": { "delay_ms": 86_400_000 }
    }));
    dinner.owner = PersonId::new_unchecked(PARTNER);
    backend.add_device(PARTNER_PHONE, "Sam’s phone");
    backend.update_device(PARTNER_PHONE, |d| {
        d.person = PersonId::new_unchecked(PARTNER);
        d.last_heartbeat = Some(now.minus(40 * MINUTE));
    });
    backend.insert_rule(dinner, now.minus(3 * HOUR), |s| {
        s.sender = Some(ClientId::new_unchecked(PARTNER_PHONE));
        s.in_force = false;
        s.awaiting_acceptance = true;
    });

    // What enforcement did today.
    let at = now.minus(2 * HOUR);
    backend.store_event(
        OTHER_DEVICE,
        StreamClass::Detail,
        CoreEvent::Receipt(Receipt {
            kind: ReceiptKind::Enforced,
            rule: Some(loop_.clone()),
            action: Some("hide_section".into()),
            app: Some("com.instagram.android".into()),
            detail: None,
        })
        .to_body(at),
        Some(at.plus(2_000)),
    );
    let at = now.minus(25 * MINUTE);
    backend.store_event(
        DEVICE,
        StreamClass::Detail,
        CoreEvent::Receipt(Receipt {
            kind: ReceiptKind::Attempt,
            rule: Some(focus),
            action: Some("block".into()),
            app: Some("firefox".into()),
            detail: Some("youtube.com".into()),
        })
        .to_body(at.plus(6 * MINUTE)),
        Some(at.plus(6 * MINUTE + 1_000)),
    );
    let weekend_allow = rule_id("weekendhnallow");
    backend.store_event(
        AGENT,
        StreamClass::Ext,
        Body {
            kind: "core/proposal".into(),
            time: now.minus(26 * HOUR),
            data: json!({
                "retire": video,
                "reason": "You have stayed under the video budget for a week."
            }),
        },
        Some(now.minus(26 * HOUR).plus(1_000)),
    );
    backend.store_event(
        AGENT,
        StreamClass::Ext,
        Body {
            kind: "core/proposal".into(),
            time: now.minus(5 * HOUR),
            data: json!({
                "add": rule(json!({
                    "id": weekend_allow,
                    "kind": "allow",
                    "name": "Weekend morning reading",
                    "target": { "any": [{ "domain": "news.ycombinator.com" }] },
                    "when": { "schedule": { "days": [6, 7], "start": 8 * 60, "end": 11 * 60 } }
                })),
                "reason": "You only browse Hacker News briefly on weekend mornings; this lets it through without changing your weekday blocks."
            }),
        },
        Some(now.minus(5 * HOUR).plus(1_000)),
    );
    backend.store_event(
        AGENT,
        StreamClass::Ext,
        Body {
            kind: "core/proposal".into(),
            time: now.minus(2 * HOUR),
            data: json!({
                "mapping": {
                    "op": "add",
                    "member": { "domain": "nebula.tv" },
                    "label": { "category": "video" }
                },
                "reason": "nebula.tv is a video site you started watching this week."
            }),
        },
        Some(now.minus(2 * HOUR).plus(1_000)),
    );
}

/// One live step for the demo server: a short interval of what is in front
/// on the laptop, and the decision about it, as the node would report them.
pub fn tick(backend: &FakeBackend, now: TimeMs, step: u64) {
    let use_ = [CODE, GITHUB, YOUTUBE_WEB, CODE, SLACK, HN][(step % 6) as usize];
    backend.store_event(
        DEVICE,
        StreamClass::Detail,
        CoreEvent::Usage(usage(&use_, 20, None)).to_body(now.minus(20_000)),
        Some(now),
    );
    let activity = Activity {
        app: use_.app.map(Into::into),
        domain: use_.domain.map(Into::into),
        service: use_.service.map(Into::into),
        category: use_.category.map(Into::into),
        section: None,
        local: None,
    };
    let blocked = use_.category.is_some_and(|c| {
        killjoy_model::category_covers("video", c) || killjoy_model::category_covers("news", c)
    });
    let restrictions = if blocked {
        vec![killjoy_engine::Restriction {
            rule: rule_id("focusnow"),
            action: vec![killjoy_model::Action::Block { close: true }],
        }]
    } else {
        Vec::new()
    };
    backend.notify(WatchMessage::Decision {
        activity: activity.clone(),
        decision: Decision {
            allowed: !blocked,
            activity,
            restrictions,
        },
    });
}

/// Parses a `--now` value: Unix milliseconds (e.g. `1796617800000`) or an
/// RFC 3339 timestamp (`2026-12-07T15:30:00+11:00` or `2026-12-07T04:30:00Z`).
pub fn parse_now(input: &str) -> Result<TimeMs, String> {
    let s = input.trim();
    if let Ok(ms) = s.parse::<i64>() {
        return Ok(TimeMs(ms));
    }
    parse_rfc3339(s).ok_or_else(|| {
        format!("--now expects Unix milliseconds or RFC 3339 (e.g. 2026-12-07T15:30:00+11:00), got {input:?}")
    })
}

fn parse_rfc3339(s: &str) -> Option<TimeMs> {
    let (date, rest) = s.split_once('T').or_else(|| s.split_once('t'))?;
    let mut d = date.split('-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (time_part, offset_ms) =
        if let Some(t) = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z')) {
            (t, 0i64)
        } else {
            let sign_pos = rest.rfind(['+', '-'])?;
            let (t, off) = rest.split_at(sign_pos);
            let sign = if off.starts_with('-') { -1i64 } else { 1i64 };
            let (oh, om) = off[1..].split_once(':')?;
            let oh: i64 = oh.parse().ok()?;
            let om: i64 = om.parse().ok()?;
            if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
                return None;
            }
            (t, sign * (oh * HOUR + om * MINUTE))
        };

    let (hms, frac_ms) = match time_part.split_once('.') {
        Some((hms, frac)) if !frac.is_empty() && frac.chars().all(|c| c.is_ascii_digit()) => {
            let mut padded = frac.chars().take(3).collect::<String>();
            while padded.len() < 3 {
                padded.push('0');
            }
            (hms, padded.parse::<i64>().ok()?)
        }
        Some(_) => return None,
        None => (time_part, 0),
    };
    let mut t = hms.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = match t.next() {
        Some(sec) => sec.parse().ok()?,
        None => 0,
    };
    if t.next().is_some()
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return None;
    }

    let days = days_from_civil(year, month, day);
    let utc_ms = days
        .checked_mul(DAY)?
        .checked_add(hour * HOUR + minute * MINUTE + second * 1_000 + frac_ms)?
        .checked_sub(offset_ms)?;
    Some(TimeMs(utc_ms))
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u32;
    let m = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::from(doe) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Backend;

    #[test]
    fn parse_now_accepts_unix_ms_and_rfc3339() {
        assert_eq!(parse_now("0").unwrap(), TimeMs(0));
        assert_eq!(parse_now("1970-01-01T00:00:00Z").unwrap(), TimeMs(0));
        assert_eq!(
            parse_now("2026-12-07T15:30:00+11:00").unwrap(),
            parse_now("2026-12-07T04:30:00Z").unwrap()
        );
        assert_eq!(
            parse_now("2026-12-07T04:30:00.250Z").unwrap().0
                - parse_now("2026-12-07T04:30:00Z").unwrap().0,
            250
        );
        assert!(parse_now("not-a-time").is_err());
        assert!(parse_now("2026-13-01T00:00:00Z").is_err());
    }

    #[tokio::test]
    async fn pinned_clock_is_reported_by_status() {
        let at = parse_now("2026-12-07T15:30:00+11:00").unwrap();
        let backend = fortnight(at);
        backend.set_now(Some(at));
        let status = backend.status().await.unwrap();
        assert_eq!(status.now, at);
    }

    #[tokio::test]
    async fn video_budget_explanation_agrees_with_progress_and_has_all_bases() {
        let at = parse_now("2026-12-07T15:30:00+11:00").unwrap();
        let backend = fortnight(at);
        backend.set_now(Some(at));
        let id = rule_id("videobudget");
        let rules = backend.rules().await.unwrap().rules;
        let progress = rules
            .iter()
            .find(|r| r.rule.id == id)
            .and_then(|r| r.progress.as_ref())
            .expect("video budget progress");
        let explained = backend.explain_rule(id).await.unwrap();
        let agg = &explained.aggregates[0];
        assert_eq!(agg.value, progress.value);
        assert!(agg
            .counted
            .iter()
            .any(|p| p.basis == Some(killjoy_model::observe::Basis::Active)));
        assert!(agg
            .counted
            .iter()
            .any(|p| p.basis == Some(killjoy_model::observe::Basis::Audible)));
        assert!(agg.other_counted.iter().any(|p| p.basis.is_none()));
    }
}

//! What a directive means on Windows: the steps to carry out, or why it
//! can't be enforced here.
//!
//! This is the whole decision. The Windows-only code carries the steps out
//! without making choices of its own, and a dry run records them instead.
//! Being plain data, the plan is tested on every platform.

use std::sync::{Arc, Mutex};

use killjoy_model::{Action, Capabilities, Matcher, TimeMs};
use killjoy_platform::{observe_signal, DeviceState, Directive, DirectiveKind, Outcome};
use serde::{Deserialize, Serialize};

use crate::notice::{self, NoticeText};

/// What this process can do on this machine, found out once at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Support {
    /// Running in the signed-in person's desktop (window station `WinSta0`).
    /// A process started by a service or over SSH is not: it sees no
    /// windows and no input, and can show nothing.
    pub interactive: bool,
    /// The Magnification API could be started, which is what turns the
    /// screen grey.
    pub magnification: bool,
}

/// One thing to do to the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Step {
    /// Show the notice window, unless one for this rule and app was shown
    /// in the last minute.
    Notice {
        rule: String,
        app: String,
        heading: String,
        body: String,
    },
    /// Close (`close`) or minimise every window of `app`; only the one
    /// titled `title` when that is given. A window that won't close, for
    /// instance because it is asking whether to save, is minimised.
    BlockWindows {
        app: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        close: bool,
    },
    /// Keep every window minimised except those of the apps in `allow`,
    /// until [`Step::EndLockOut`]. The notice is shown when a window is put
    /// away, at most once a minute.
    LockOut {
        allow: Vec<String>,
        heading: String,
        body: String,
    },
    EndLockOut,
    /// Lock the workstation, as Win+L does.
    LockWorkstation,
    /// Turn the displays off or back on.
    ScreenPower {
        off: bool,
    },
    /// Show the whole screen in grey, or stop.
    Grayscale {
        on: bool,
    },
}

const NOT_INTERACTIVE: &str =
    "Killjoy is not running in the signed-in desktop session, so it can't see or change windows";
const NO_PROMPT: &str = "needs an on-screen prompt, which killjoy-windows doesn't have yet";
const NO_HOLD: &str = "Windows gives programs no supported way to turn on Do Not Disturb \
     (focus assist) or to hold other apps' notifications";
const NO_SLOW_NETWORK: &str =
    "slow_network needs an administrator-installed network filter, which Killjoy doesn't have";
const NO_GRAYSCALE: &str = "the Magnification API, which turns the screen grey, is unavailable";

/// The steps that carry out `directive`, or the outcome to report when it
/// can't be enforced on this machine.
pub fn plan(directive: &Directive, support: &Support, now: TimeMs) -> Result<Vec<Step>, Outcome> {
    if !support.interactive {
        return Err(Outcome::unsupported(NOT_INTERACTIVE));
    }
    let label = directive.rule_label();
    let rule = directive.rule.as_str().to_owned();
    let lock_out = |allow: &[Matcher], screen_off: bool| {
        let text = notice::lock_out_notice(label, directive.until, now);
        let mut steps = vec![
            Step::LockOut {
                allow: allowed_apps(allow),
                heading: text.heading,
                body: text.body,
            },
            Step::LockWorkstation,
        ];
        if screen_off {
            steps.push(Step::ScreenPower { off: true });
        }
        steps
    };
    let grayscale = |on: bool| {
        if support.magnification {
            Ok(vec![Step::Grayscale { on }])
        } else {
            Err(Outcome::unsupported(NO_GRAYSCALE))
        }
    };
    let notice_step = |app: &str, text: NoticeText| Step::Notice {
        rule: rule.clone(),
        app: app.to_owned(),
        heading: text.heading,
        body: text.body,
    };

    match &directive.kind {
        DirectiveKind::App { app, title, action } => match action {
            Action::Inform => Ok(vec![notice_step(
                app,
                notice::inform_notice(label, app, directive.until, now),
            )]),
            Action::Block { close } => Ok(vec![
                Step::BlockWindows {
                    app: app.clone(),
                    title: title.clone(),
                    close: *close,
                },
                notice_step(app, notice::block_notice(label, app, directive.until, now)),
            ]),
            Action::Wait { .. } => Err(Outcome::unsupported(format!("wait {NO_PROMPT}"))),
            Action::Intent => Err(Outcome::unsupported(format!("intent {NO_PROMPT}"))),
            Action::Task { .. } => Err(Outcome::unsupported(format!("task {NO_PROMPT}"))),
            Action::HideSection => Err(Outcome::unsupported(
                "Windows can't hide a section inside another program's window",
            )),
            Action::HoldNotifications => Err(Outcome::unsupported(NO_HOLD)),
            Action::SlowNetwork { .. } => Err(Outcome::unsupported(NO_SLOW_NETWORK)),
            Action::Grayscale => grayscale(true),
            Action::LockOut { allow, screen_off } => Ok(lock_out(allow, *screen_off)),
        },
        DirectiveKind::Device(state) => match state {
            DeviceState::LockOut {
                active: true,
                allow,
                screen_off,
            } => Ok(lock_out(allow, *screen_off)),
            DeviceState::LockOut { active: false, .. } => Ok(vec![Step::EndLockOut]),
            DeviceState::ScreenOff(off) => Ok(vec![Step::ScreenPower { off: *off }]),
            DeviceState::Grayscale(on) => grayscale(*on),
            DeviceState::HoldNotifications(_) => Err(Outcome::unsupported(NO_HOLD)),
            DeviceState::SlowNetwork { .. } => Err(Outcome::unsupported(NO_SLOW_NETWORK)),
            DeviceState::BlockDomains { .. } => Err(Outcome::unsupported(
                "network domain blocking is not supported on Windows",
            )),
        },
    }
}

/// The app ids a lock-out leaves alone. Only explicit app matchers count:
/// the node resolves categories, services and domains to apps before it
/// sends a directive, and anything it couldn't resolve stays locked out.
pub fn allowed_apps(allow: &[Matcher]) -> Vec<String> {
    allow
        .iter()
        .filter_map(|matcher| match matcher {
            Matcher::App(app) => Some(app.clone()),
            _ => None,
        })
        .collect()
}

/// Whether a window is one a block on `target_app` (and, if given, exactly
/// `target_title`) applies to.
pub fn matches_window(
    window_app: &str,
    window_title: &str,
    target_app: &str,
    target_title: Option<&str>,
) -> bool {
    window_app == target_app && target_title.is_none_or(|title| title == window_title)
}

/// What Killjoy on Windows can observe and enforce, given what this process
/// can do. Notifications from other apps can't be observed: the only API for
/// it is for packaged apps the person has granted access.
pub fn capabilities(support: &Support) -> Capabilities {
    let mut observe = Vec::new();
    let mut enforce = Vec::new();
    if support.interactive {
        observe.extend(
            [
                observe_signal::FOREGROUND,
                observe_signal::IDLE,
                observe_signal::SESSION,
            ]
            .map(str::to_owned),
        );
        enforce.push(Action::Inform.name().to_owned());
        enforce.push(Action::Block { close: false }.name().to_owned());
        enforce.push(
            Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            }
            .name()
            .to_owned(),
        );
        if support.magnification {
            enforce.push(Action::Grayscale.name().to_owned());
        }
    }
    Capabilities {
        platform: "windows".to_owned(),
        observe,
        enforce,
    }
}

/// The steps a dry run would have carried out, in order.
#[derive(Debug, Clone, Default)]
pub struct DryRunLog {
    entries: Arc<Mutex<Vec<Step>>>,
}

impl DryRunLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, step: Step) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.push(step);
        }
    }

    pub fn snapshot(&self) -> Vec<Step> {
        self.entries.lock().map(|e| e.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use killjoy_model::RuleId;

    use super::*;

    const FULL: Support = Support {
        interactive: true,
        magnification: true,
    };
    const NOW: TimeMs = TimeMs(1_796_500_000_000);

    fn rule() -> RuleId {
        RuleId::parse("r_abcdefghijklmnopqrstuvwxyz").unwrap()
    }

    fn unsupported(result: Result<Vec<Step>, Outcome>) -> String {
        match result {
            Err(Outcome::Unsupported { reason }) => reason,
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    #[test]
    fn a_block_puts_the_windows_away_then_says_why() {
        let directive = Directive::app(rule(), "notepad", Action::Block { close: true })
            .with_rule_name("No notes")
            .with_title("killjoy-throwaway - Notepad");
        let steps = plan(&directive, &FULL, NOW).unwrap();
        assert_eq!(
            steps,
            vec![
                Step::BlockWindows {
                    app: "notepad".into(),
                    title: Some("killjoy-throwaway - Notepad".into()),
                    close: true,
                },
                Step::Notice {
                    rule: rule().as_str().into(),
                    app: "notepad".into(),
                    heading: "notepad is blocked".into(),
                    body: "Killjoy rule \"No notes\" is in force until it is retired.".into(),
                },
            ]
        );
    }

    #[test]
    fn a_block_without_close_minimises() {
        let directive = Directive::app(rule(), "notepad", Action::Block { close: false });
        let steps = plan(&directive, &FULL, NOW).unwrap();
        assert!(matches!(
            steps[0],
            Step::BlockWindows {
                close: false,
                title: None,
                ..
            }
        ));
    }

    #[test]
    fn inform_is_only_a_notice() {
        let directive = Directive::app(rule(), "notepad", Action::Inform);
        let steps = plan(&directive, &FULL, NOW).unwrap();
        assert!(matches!(steps.as_slice(), [Step::Notice { .. }]));
    }

    #[test]
    fn a_lock_out_keeps_the_allowlist_locks_and_can_darken_the_screen() {
        let allow = vec![
            Matcher::App("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into()),
            Matcher::Category("work".into()),
            Matcher::App("notepad".into()),
        ];
        let directive = Directive::device(
            rule(),
            DeviceState::LockOut {
                active: true,
                allow,
                screen_off: true,
            },
        );
        let steps = plan(&directive, &FULL, NOW).unwrap();
        assert_eq!(steps.len(), 3);
        match &steps[0] {
            Step::LockOut { allow, heading, .. } => {
                // A category is not an app: it stays locked out.
                assert_eq!(
                    allow,
                    &vec![
                        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_owned(),
                        "notepad".to_owned()
                    ]
                );
                assert_eq!(heading, "This device is locked out");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(steps[1], Step::LockWorkstation);
        assert_eq!(steps[2], Step::ScreenPower { off: true });

        let lifted = Directive::device(
            rule(),
            DeviceState::LockOut {
                active: false,
                allow: vec![],
                screen_off: false,
            },
        );
        assert_eq!(plan(&lifted, &FULL, NOW).unwrap(), vec![Step::EndLockOut]);
    }

    #[test]
    fn the_lock_out_action_on_an_app_is_the_device_lock_out() {
        let directive = Directive::app(
            rule(),
            "notepad",
            Action::LockOut {
                allow: vec![],
                screen_off: false,
            },
        );
        let steps = plan(&directive, &FULL, NOW).unwrap();
        assert!(matches!(
            steps.as_slice(),
            [Step::LockOut { .. }, Step::LockWorkstation]
        ));
    }

    #[test]
    fn screen_and_grayscale_states_map_to_one_step() {
        for (state, step) in [
            (
                DeviceState::ScreenOff(true),
                Step::ScreenPower { off: true },
            ),
            (
                DeviceState::ScreenOff(false),
                Step::ScreenPower { off: false },
            ),
            (DeviceState::Grayscale(true), Step::Grayscale { on: true }),
            (DeviceState::Grayscale(false), Step::Grayscale { on: false }),
        ] {
            let directive = Directive::device(rule(), state);
            assert_eq!(plan(&directive, &FULL, NOW).unwrap(), vec![step]);
        }
    }

    #[test]
    fn what_windows_cannot_do_is_unsupported_with_a_reason() {
        let app = |action| Directive::app(rule(), "notepad", action);
        assert!(
            unsupported(plan(&app(Action::Wait { seconds: 5 }), &FULL, NOW)).contains("prompt")
        );
        assert!(unsupported(plan(&app(Action::Intent), &FULL, NOW)).contains("prompt"));
        assert!(unsupported(plan(
            &app(Action::Task {
                kind: "math".into()
            }),
            &FULL,
            NOW
        ))
        .contains("prompt"));
        assert!(unsupported(plan(&app(Action::HideSection), &FULL, NOW)).contains("section"));
        assert!(
            unsupported(plan(&app(Action::HoldNotifications), &FULL, NOW))
                .contains("Do Not Disturb")
        );
        assert!(
            unsupported(plan(&app(Action::SlowNetwork { kbps: 64 }), &FULL, NOW))
                .contains("network")
        );
        let device = |state| Directive::device(rule(), state);
        assert!(unsupported(plan(
            &device(DeviceState::HoldNotifications(true)),
            &FULL,
            NOW
        ))
        .contains("Do Not Disturb"));
        assert!(unsupported(plan(
            &device(DeviceState::SlowNetwork { kbps: None }),
            &FULL,
            NOW
        ))
        .contains("network"));
    }

    #[test]
    fn grayscale_needs_the_magnification_api() {
        let support = Support {
            interactive: true,
            magnification: false,
        };
        let directive = Directive::device(rule(), DeviceState::Grayscale(true));
        assert!(unsupported(plan(&directive, &support, NOW)).contains("Magnification"));
        assert!(!capabilities(&support)
            .enforce
            .contains(&"grayscale".to_owned()));
    }

    #[test]
    fn outside_the_desktop_session_nothing_is_claimed_or_done() {
        let support = Support {
            interactive: false,
            magnification: true,
        };
        let caps = capabilities(&support);
        assert_eq!(caps.platform, "windows");
        assert!(caps.observe.is_empty());
        assert!(caps.enforce.is_empty());
        for directive in [
            Directive::app(rule(), "notepad", Action::Block { close: true }),
            Directive::app(rule(), "notepad", Action::Inform),
            Directive::device(rule(), DeviceState::ScreenOff(true)),
            Directive::device(
                rule(),
                DeviceState::LockOut {
                    active: false,
                    allow: vec![],
                    screen_off: false,
                },
            ),
        ] {
            assert!(unsupported(plan(&directive, &support, NOW)).contains("desktop session"));
        }
    }

    #[test]
    fn capabilities_in_the_desktop_session() {
        let caps = capabilities(&FULL);
        assert_eq!(caps.observe, vec!["foreground", "idle", "session"]);
        assert_eq!(
            caps.enforce,
            vec!["inform", "block", "lock_out", "grayscale"]
        );
        // Every action claimed has a plan, and every action not claimed doesn't.
        let actions = [
            Action::Inform,
            Action::Wait { seconds: 1 },
            Action::Intent,
            Action::Task {
                kind: "math".into(),
            },
            Action::Grayscale,
            Action::SlowNetwork { kbps: 1 },
            Action::HideSection,
            Action::HoldNotifications,
            Action::Block { close: false },
            Action::LockOut {
                allow: vec![],
                screen_off: false,
            },
        ];
        for action in actions {
            let claimed = caps.enforce.contains(&action.name().to_owned());
            let planned = plan(&Directive::app(rule(), "x", action.clone()), &FULL, NOW).is_ok();
            assert_eq!(claimed, planned, "{action:?}");
        }
    }

    #[test]
    fn window_matching_is_exact() {
        assert!(matches_window(
            "notepad",
            "a.txt - Notepad",
            "notepad",
            None
        ));
        assert!(matches_window(
            "notepad",
            "a.txt - Notepad",
            "notepad",
            Some("a.txt - Notepad")
        ));
        assert!(!matches_window(
            "notepad",
            "b.txt - Notepad",
            "notepad",
            Some("a.txt - Notepad")
        ));
        assert!(!matches_window("notepad2", "x", "notepad", None));
    }

    #[test]
    fn steps_round_trip_as_json() {
        let step = Step::BlockWindows {
            app: "notepad".into(),
            title: None,
            close: true,
        };
        let json = serde_json::to_string(&step).unwrap();
        assert_eq!(
            json,
            r#"{"op":"block_windows","app":"notepad","close":true}"#
        );
        assert_eq!(serde_json::from_str::<Step>(&json).unwrap(), step);
    }
}

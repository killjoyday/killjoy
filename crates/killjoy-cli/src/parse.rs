//! Parsing what people type: durations, times, targets, actions and days.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use killjoy_model::{Action, ClientId, Matcher, TimeMs};

/// `90s`, `45m`, `1h20m`, `1h 20m`, `2d`. A unit is required.
pub fn duration_ms(text: &str) -> Result<u64> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        bail!("empty duration");
    }
    let mut total: u64 = 0;
    let mut number = String::new();
    for c in compact.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let unit: u64 = match c {
            's' => 1_000,
            'm' => 60_000,
            'h' => 3_600_000,
            'd' => 86_400_000,
            _ => bail!("{text:?} is not a duration such as 45m or 1h30m"),
        };
        let value: u64 = number
            .parse()
            .map_err(|_| anyhow!("{text:?} is not a duration such as 45m or 1h30m"))?;
        total = total.saturating_add(value.saturating_mul(unit));
        number.clear();
    }
    if !number.is_empty() {
        bail!("{text:?} needs a unit: s, m, h or d");
    }
    Ok(total)
}

pub fn duration_seconds(text: &str) -> Result<u32> {
    let ms = duration_ms(text)?;
    u32::try_from(ms / 1000).context("duration too long")
}

/// `HH:MM` as a minute of the day.
pub fn minute_of_day(text: &str) -> Result<u16> {
    let time = NaiveTime::parse_from_str(text, "%H:%M")
        .map_err(|_| anyhow!("{text:?} is not a time of day such as 22:30"))?;
    Ok((chrono::Timelike::hour(&time) * 60 + chrono::Timelike::minute(&time)) as u16)
}

fn local_ms(time: NaiveDateTime) -> Result<TimeMs> {
    let local = Local
        .from_local_datetime(&time)
        .earliest()
        .ok_or_else(|| anyhow!("{time} doesn't exist in the local time zone"))?;
    Ok(TimeMs(local.timestamp_millis()))
}

/// The start of the local day containing `now`.
pub fn start_of_day(now: DateTime<Local>) -> Result<TimeMs> {
    local_ms(now.date_naive().and_time(NaiveTime::MIN))
}

/// A point in time: `now`, `today`, `yesterday`, `-2h` (that long ago),
/// `HH:MM` (today), `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` (or with a `T`), or
/// milliseconds since the epoch.
pub fn time(text: &str, now: DateTime<Local>) -> Result<TimeMs> {
    let text = text.trim();
    let now_ms = TimeMs(now.timestamp_millis());
    match text {
        "now" => return Ok(now_ms),
        "today" => return start_of_day(now),
        "yesterday" => {
            let today = now.date_naive();
            let yesterday = today
                .pred_opt()
                .ok_or_else(|| anyhow!("date out of range"))?;
            return local_ms(yesterday.and_time(NaiveTime::MIN));
        }
        _ => {}
    }
    if let Some(ago) = text.strip_prefix('-') {
        let ms = i64::try_from(duration_ms(ago)?).context("duration too long")?;
        return Ok(now_ms.minus(ms));
    }
    if text.len() >= 10 && text.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(TimeMs(text.parse()?));
    }
    if let Ok(t) = NaiveTime::parse_from_str(text, "%H:%M") {
        return local_ms(now.date_naive().and_time(t));
    }
    if let Ok(d) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return local_ms(d.and_time(NaiveTime::MIN));
    }
    for format in [
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(t) = NaiveDateTime::parse_from_str(text, format) {
            return local_ms(t);
        }
    }
    bail!("{text:?} is not a time: use now, today, yesterday, -2h, HH:MM, YYYY-MM-DD or YYYY-MM-DD HH:MM")
}

/// `category:video`, `service:youtube`, `app:org.mozilla.firefox`,
/// `domain:youtube.com`, `section:youtube/shorts`, `device:c_…`.
pub fn matcher(text: &str) -> Result<Matcher> {
    let (kind, value) = text
        .split_once(':')
        .filter(|(_, v)| !v.is_empty())
        .ok_or_else(|| anyhow!("{text:?} should look like category:video or app:firefox"))?;
    Ok(match kind {
        "category" => Matcher::Category(value.into()),
        "service" => Matcher::Service(value.into()),
        "app" => Matcher::App(value.into()),
        "domain" => Matcher::Domain(value.into()),
        "section" => {
            let (service, section) = value
                .split_once('/')
                .ok_or_else(|| anyhow!("a section is service/section, such as youtube/shorts"))?;
            Matcher::Section {
                service: service.into(),
                section: section.into(),
            }
        }
        "device" => Matcher::Device(ClientId::parse(value)?),
        _ => bail!("unknown kind {kind:?}: use category, service, app, domain, section or device"),
    })
}

/// `block`, `block-close`, `inform`, `intent`, `grayscale`, `hide-section`,
/// `hold-notifications`, `lock-out`, `wait:30s`, `slow:150` (kbps), `task:math`.
pub fn action(text: &str) -> Result<Action> {
    let (name, arg) = match text.split_once(':') {
        Some((name, arg)) => (name, Some(arg)),
        None => (text, None),
    };
    let need = |what: &str| arg.ok_or_else(|| anyhow!("{name} needs {what}, as in {name}:…"));
    Ok(match name {
        "block" => Action::Block { close: false },
        "block-close" => Action::Block { close: true },
        "inform" => Action::Inform,
        "intent" => Action::Intent,
        "grayscale" => Action::Grayscale,
        "hide-section" => Action::HideSection,
        "hold-notifications" => Action::HoldNotifications,
        "lock-out" => Action::LockOut {
            allow: Vec::new(),
            screen_off: false,
        },
        "wait" => Action::Wait {
            seconds: duration_seconds(need("a duration")?)?,
        },
        "slow" | "slow-network" => Action::SlowNetwork {
            kbps: need("a speed in kbps")?
                .parse()
                .context("the speed is a number of kbps")?,
        },
        "task" => Action::Task {
            kind: need("a task kind")?.into(),
        },
        _ => bail!(
            "unknown action {name:?}: use block, block-close, inform, intent, grayscale, \
             hide-section, hold-notifications, lock-out, wait:30s, slow:150 or task:math"
        ),
    })
}

/// `mon,wed,fri`, `1,3,5`, `weekdays`, `weekends`. ISO weekdays, Monday = 1.
pub fn days(text: &str) -> Result<Vec<u8>> {
    match text {
        "weekdays" => return Ok(vec![1, 2, 3, 4, 5]),
        "weekends" => return Ok(vec![6, 7]),
        "every" | "daily" => return Ok(Vec::new()),
        _ => {}
    }
    const NAMES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
    text.split(',')
        .map(|day| {
            let day = day.trim().to_ascii_lowercase();
            if let Some(i) = NAMES.iter().position(|n| day.starts_with(n)) {
                return Ok(i as u8 + 1);
            }
            match day.parse::<u8>() {
                Ok(n) if (1..=7).contains(&n) => Ok(n),
                _ => Err(anyhow!("{day:?} is not a day: use mon…sun or 1…7")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_ms("45m").unwrap(), 45 * 60_000);
        assert_eq!(duration_ms("1h20m").unwrap(), 80 * 60_000);
        assert_eq!(duration_ms("1h 20m").unwrap(), 80 * 60_000);
        assert_eq!(duration_ms("2d").unwrap(), 2 * 86_400_000);
        assert!(duration_ms("45").is_err());
        assert!(duration_ms("4x").is_err());
        assert!(duration_ms("").is_err());
    }

    #[test]
    fn times() {
        let now = Local.with_ymd_and_hms(2026, 12, 6, 15, 30, 0).unwrap();
        let today = start_of_day(now).unwrap();
        assert_eq!(time("today", now).unwrap(), today);
        assert_eq!(time("now", now).unwrap().0, now.timestamp_millis());
        assert_eq!(
            time("-30m", now).unwrap().0,
            now.timestamp_millis() - 1_800_000
        );
        assert_eq!(time("2026-12-06", now).unwrap(), today);
        assert_eq!(time("00:00", now).unwrap(), today);
        assert_eq!(
            time("2026-12-06 01:00", now).unwrap(),
            time("01:00", now).unwrap()
        );
        assert_eq!(
            time("1800000000000", now).unwrap(),
            TimeMs(1_800_000_000_000)
        );
        assert!(time("soon", now).is_err());
    }

    #[test]
    fn matchers_actions_and_days() {
        assert_eq!(
            matcher("category:video").unwrap(),
            Matcher::Category("video".into())
        );
        assert_eq!(
            matcher("section:youtube/shorts").unwrap(),
            Matcher::Section {
                service: "youtube".into(),
                section: "shorts".into()
            }
        );
        assert!(matcher("video").is_err());
        assert_eq!(action("wait:30s").unwrap(), Action::Wait { seconds: 30 });
        assert_eq!(
            action("slow:150").unwrap(),
            Action::SlowNetwork { kbps: 150 }
        );
        assert!(action("wait").is_err());
        assert_eq!(days("mon,wed").unwrap(), vec![1, 3]);
        assert_eq!(days("weekends").unwrap(), vec![6, 7]);
        assert!(days("8").is_err());
        assert_eq!(minute_of_day("22:30").unwrap(), 22 * 60 + 30);
    }
}

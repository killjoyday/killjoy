//! Human-readable output: durations, local times, targets, actions and tables.

use chrono::{Local, TimeZone};
use mast_model::{Action, Matcher, RetireTerms, Target, TimeMs};

/// `1h 20m`, `45m`, `30s`, `2d 3h`.
pub fn duration_secs(seconds: u64) -> String {
    let (d, h, m, s) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
        seconds % 60,
    );
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

pub fn duration_ms(ms: u64) -> String {
    duration_secs(ms / 1000)
}

/// A local time: `14:05` today, `2026-12-07 14:05` otherwise.
pub fn time(t: TimeMs) -> String {
    match Local.timestamp_millis_opt(t.0).single() {
        Some(local) if local.date_naive() == Local::now().date_naive() => {
            local.format("%H:%M").to_string()
        }
        Some(local) => local.format("%Y-%m-%d %H:%M").to_string(),
        None => t.0.to_string(),
    }
}

/// A local time with seconds, for streams.
pub fn clock(t: TimeMs) -> String {
    match Local.timestamp_millis_opt(t.0).single() {
        Some(local) => local.format("%H:%M:%S").to_string(),
        None => t.0.to_string(),
    }
}

pub fn matcher(m: &Matcher) -> String {
    match m {
        Matcher::Category(v) => format!("category:{v}"),
        Matcher::Service(v) => format!("service:{v}"),
        Matcher::App(v) => format!("app:{v}"),
        Matcher::Domain(v) => format!("domain:{v}"),
        Matcher::Section { service, section } => format!("section:{service}/{section}"),
        Matcher::Device(c) => format!("device:{c}"),
        Matcher::Local { device, .. } => format!("local selection on {device}"),
    }
}

pub fn matchers(ms: &[Matcher]) -> String {
    ms.iter().map(matcher).collect::<Vec<_>>().join(", ")
}

pub fn target(t: &Target) -> String {
    match t {
        Target::Any(ms) if ms.is_empty() => "nothing".into(),
        Target::Any(ms) => matchers(ms),
        Target::AllExcept(ms) if ms.is_empty() => "everything".into(),
        Target::AllExcept(ms) => format!("everything except {}", matchers(ms)),
    }
}

pub fn action(a: &Action) -> String {
    match a {
        Action::Wait { seconds } => format!("wait {}", duration_secs(u64::from(*seconds))),
        Action::Task { kind } => format!("task {kind}"),
        Action::SlowNetwork { kbps } => format!("slow network to {kbps} kbps"),
        Action::Block { close: true } => "block and close".into(),
        Action::LockOut { allow, .. } if !allow.is_empty() => {
            format!("lock out except {}", matchers(allow))
        }
        other => other.name().replace('_', " "),
    }
}

pub fn actions(a: &[Action]) -> String {
    a.iter().map(action).collect::<Vec<_>>().join(", then ")
}

pub fn retire_terms(t: &RetireTerms) -> String {
    let mut parts = vec![if t.delay_ms == 0 {
        "no delay".to_owned()
    } else {
        format!("{} delay", duration_ms(t.delay_ms))
    }];
    if let Some(at) = t.not_before {
        parts.push(format!("not before {}", time(at)));
    }
    if let Some(p) = &t.approver {
        parts.push(format!("approval by {p}"));
    }
    parts.join(", ")
}

/// Columns separated by two spaces, each as wide as its widest cell.
pub struct Table {
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(header: &[&str]) -> Self {
        Self {
            rows: vec![header.iter().map(|h| h.to_string()).collect()],
        }
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    pub fn print(&self) {
        self.print_from(0);
    }

    /// Prints without the header row.
    pub fn print_body(&self) {
        self.print_from(1);
    }

    fn print_from(&self, first: usize) {
        let columns = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        let widths: Vec<usize> = (0..columns)
            .map(|c| {
                self.rows[first..]
                    .iter()
                    .filter_map(|r| r.get(c))
                    .map(|cell| cell.chars().count())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for row in &self.rows[first..] {
            let mut line = String::new();
            for (c, cell) in row.iter().enumerate() {
                if c + 1 == row.len() {
                    line.push_str(cell);
                } else {
                    line.push_str(&format!("{cell:<width$}  ", width = widths[c]));
                }
            }
            println!("{}", line.trim_end());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_secs(0), "0s");
        assert_eq!(duration_secs(30), "30s");
        assert_eq!(duration_secs(45 * 60), "45m");
        assert_eq!(duration_secs(80 * 60), "1h 20m");
        assert_eq!(duration_secs(2 * 3600), "2h");
        assert_eq!(duration_secs(86_400 + 3 * 3600), "1d 3h");
    }

    #[test]
    fn targets() {
        assert_eq!(target(&Target::AllExcept(vec![])), "everything");
        assert_eq!(
            target(&Target::Any(vec![Matcher::Category("video".into())])),
            "category:video"
        );
    }
}

//! The status bar's usage meter: how much of the Claude plan is used, as
//! the daemon reports it ([`WireUsage`]). The daemon chooses the windows,
//! their labels, order and status; this only words them, against the time
//! the view hands in (it never reads the clock).

use oneiric_protocol::usage::{WireUsage, WireUsageStatus, WireUsageWindow};

use super::Tone;

/// What the tooltip and the meter's accessible name start with. Never
/// "Claude Code": ADR 0008 keeps it out of feature names.
pub const USAGE_TITLE: &str = "Claude usage";

/// At or above this much used, the meter turns to [`Tone::Warning`].
const WARNING_PERCENT: f32 = 75.;
/// At or above this much used, the meter turns to [`Tone::Error`].
const ERROR_PERCENT: f32 = 90.;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// The usage meter as the status bar draws it: the headline window's fill
/// and label, and what its tooltip says about every window.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageMeter {
    /// How much of the headline window is used, from 0 to 100: the fill.
    pub percent: f32,
    /// The fill's colour as a state; `None` while the values are stale,
    /// which draws it muted (no state's hue).
    pub tone: Option<Tone>,
    /// What follows the meter: `38%`, or `Limited · 2h 14m` while the
    /// headline is limited until a reset ahead (`Limited` with none ahead).
    pub label: String,
    pub tooltip_title: &'static str,
    /// One line per window, then when the values were read.
    pub tooltip_lines: Vec<String>,
    /// What assistive technology announces: the title and the lines.
    pub accessibility_label: String,
}

impl UsageMeter {
    /// The meter for `usage` at `now_ms` (milliseconds since the Unix
    /// epoch), or `None`, which hides it, while there is no usage, its
    /// limits do not apply or it has no windows.
    pub fn new(usage: Option<&WireUsage>, now_ms: u64) -> Option<Self> {
        let usage = usage.filter(|usage| usage.available)?;
        let headline = usage.windows.first()?;
        let percent = headline.used_percent.clamp(0., 100.);
        // The tone follows the share as the label shows it, so `75%` is
        // never drawn in the normal colour.
        let shown = shown_percent(percent);
        let limited = headline.status == WireUsageStatus::Limited;
        let tone = if usage.stale {
            None
        } else if limited || shown >= ERROR_PERCENT {
            Some(Tone::Error)
        } else if headline.status == WireUsageStatus::Warning || shown >= WARNING_PERCENT {
            Some(Tone::Warning)
        } else {
            Some(Tone::Info)
        };
        let reset_ahead = headline
            .resets_at_ms
            .filter(|resets_at| *resets_at > now_ms);
        let label = match reset_ahead {
            Some(resets_at) if limited => {
                format!("Limited · {}", format_duration(resets_at - now_ms))
            }
            // Passed (waiting for new data) or unknown: still limited.
            None if limited => "Limited".to_owned(),
            _ => percent_text(percent),
        };
        let mut tooltip_lines: Vec<String> = usage
            .windows
            .iter()
            .map(|window| window_line(window, now_ms))
            .collect();
        tooltip_lines.push(checked_line(usage, now_ms));
        let accessibility_label = std::iter::once(USAGE_TITLE)
            .chain(tooltip_lines.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(". ");
        Some(Self {
            percent,
            tone,
            label,
            tooltip_title: USAGE_TITLE,
            tooltip_lines,
            accessibility_label,
        })
    }
}

/// A share of a limit to the whole percent, halves up, as it is shown.
fn shown_percent(percent: f32) -> f32 {
    percent.clamp(0., 100.).round()
}

/// `38%`: a share of a limit, to the whole percent.
fn percent_text(percent: f32) -> String {
    format!("{:.0}%", shown_percent(percent))
}

impl UsageMeter {
    /// The meter, its tooltip also saying how many threads wait for a
    /// usage limit to reset (Claude's own wait, ADR 0012) when any do:
    /// before when the values were read.
    pub fn with_waiting_threads(mut self, threads: usize) -> Self {
        if threads == 0 {
            return self;
        }
        let line = if threads == 1 {
            "1 thread waiting for the limit".to_owned()
        } else {
            format!("{threads} threads waiting for the limit")
        };
        let at = self.tooltip_lines.len().saturating_sub(1);
        self.tooltip_lines.insert(at, line);
        self.accessibility_label = std::iter::once(self.tooltip_title)
            .chain(self.tooltip_lines.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(". ");
        self
    }
}

/// The tooltip's line for one window: `Session · 38% used · resets in 2h
/// 14m`, without the reset when it is unknown, or `Session · reset,
/// waiting for new data` once it has passed.
fn window_line(window: &WireUsageWindow, now_ms: u64) -> String {
    let label = &window.label;
    match window.resets_at_ms {
        Some(resets_at) if resets_at <= now_ms => {
            format!("{label} · reset, waiting for new data")
        }
        Some(resets_at) => format!(
            "{label} · {} used · resets in {}",
            percent_text(window.used_percent),
            format_duration(resets_at - now_ms)
        ),
        None => format!("{label} · {} used", percent_text(window.used_percent)),
    }
}

/// The tooltip's last line: `Claude Pro · checked 3 min ago`, the plan
/// left out when unknown, and ` · couldn't refresh` while stale.
fn checked_line(usage: &WireUsage, now_ms: u64) -> String {
    let mut parts: Vec<String> = usage.plan.iter().cloned().collect();
    parts.push(checked_ago(usage.checked_at_ms, now_ms));
    if usage.stale {
        parts.push("couldn't refresh".to_owned());
    }
    parts.join(" · ")
}

/// When values read at `checked_at_ms` were read, as of `now_ms`:
/// `checked just now` under a minute (or in the future, a clock that
/// disagrees with the daemon's), `checked 3 min ago` under an hour, then
/// `checked 2h 14m ago`.
pub fn checked_ago(checked_at_ms: u64, now_ms: u64) -> String {
    let elapsed = now_ms.saturating_sub(checked_at_ms);
    if elapsed < MINUTE {
        "checked just now".to_owned()
    } else if elapsed < HOUR {
        format!("checked {} min ago", elapsed / MINUTE)
    } else {
        format!("checked {} ago", format_duration(elapsed))
    }
}

/// A span of `ms` milliseconds in its two largest whole units, as Zed's
/// usage indicator says it: `1d 3h`, `2h 14m`, `9m`, or `less than 1m`.
pub fn format_duration(ms: u64) -> String {
    let days = ms / DAY;
    let hours = ms % DAY / HOUR;
    let minutes = ms % HOUR / MINUTE;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        "less than 1m".to_owned()
    }
}

/// Plan usage for the gallery and tests, read at `now_ms`, three minutes
/// before it: a session window `headline_percent` used with `status`,
/// resetting in 2h 14m, then the weekly windows. The plan is Claude Pro.
pub fn fixture(headline_percent: f32, status: WireUsageStatus, now_ms: u64) -> WireUsage {
    use oneiric_protocol::usage::WireProvider;
    let window =
        |id: &str, label: &str, used_percent, resets_in: Option<u64>, status| WireUsageWindow {
            id: id.into(),
            label: label.into(),
            used_percent,
            resets_at_ms: resets_in.map(|span| now_ms + span),
            status,
        };
    WireUsage {
        provider: WireProvider::Claude,
        available: true,
        plan: Some("Claude Pro".into()),
        windows: vec![
            window(
                "five_hour",
                "Session",
                headline_percent,
                Some(2 * HOUR + 14 * MINUTE + 30_000),
                status,
            ),
            window(
                "seven_day",
                "Weekly",
                41.,
                Some(3 * DAY + 4 * HOUR),
                WireUsageStatus::Allowed,
            ),
            window(
                "seven_day_opus",
                "Weekly · Opus",
                12.,
                None,
                WireUsageStatus::Allowed,
            ),
        ],
        checked_at_ms: now_ms.saturating_sub(3 * MINUTE),
        stale: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000 * DAY;

    fn meter(usage: &WireUsage) -> UsageMeter {
        UsageMeter::new(Some(usage), NOW).expect("a meter")
    }

    fn allowed(percent: f32) -> WireUsage {
        fixture(percent, WireUsageStatus::Allowed, NOW)
    }

    /// Nothing to show hides the meter: no usage yet, limits that do not
    /// apply (an API key), or no windows.
    #[test]
    fn no_usage_hides_the_meter() {
        assert_eq!(UsageMeter::new(None, NOW), None);
        let mut unavailable = allowed(38.);
        unavailable.available = false;
        assert_eq!(UsageMeter::new(Some(&unavailable), NOW), None);
        let mut empty = allowed(38.);
        empty.windows.clear();
        assert_eq!(UsageMeter::new(Some(&empty), NOW), None);
    }

    /// The headline is the first window, as the daemon ordered them.
    #[test]
    fn the_headline_is_the_first_window() {
        let meter = meter(&allowed(38.));
        assert_eq!(meter.percent, 38.);
        assert_eq!(meter.label, "38%");
        assert_eq!(meter.tooltip_title, "Claude usage");
    }

    /// The share used, as the label shows it (to the whole percent), sets
    /// the tone: info, warning from 75, error from 90. So a label never
    /// says 75% in the normal colour.
    #[test]
    fn the_tone_follows_the_share_shown() {
        let cases = [
            (0., "0%", Tone::Info),
            (74.4, "74%", Tone::Info),
            (74.5, "75%", Tone::Warning),
            (75., "75%", Tone::Warning),
            (89.4, "89%", Tone::Warning),
            (89.5, "90%", Tone::Error),
            (100., "100%", Tone::Error),
        ];
        for (percent, label, tone) in cases {
            let meter = meter(&allowed(percent));
            assert_eq!(meter.label, label, "{percent}%");
            assert_eq!(meter.tone, Some(tone), "{percent}%");
        }
    }

    /// The daemon's status raises the tone even below the thresholds.
    #[test]
    fn the_status_raises_the_tone() {
        let warning = fixture(10., WireUsageStatus::Warning, NOW);
        assert_eq!(meter(&warning).tone, Some(Tone::Warning));
        let limited = fixture(10., WireUsageStatus::Limited, NOW);
        assert_eq!(meter(&limited).tone, Some(Tone::Error));
        // A warning from the daemon does not lower a share that is an error.
        let warning = fixture(95., WireUsageStatus::Warning, NOW);
        assert_eq!(meter(&warning).tone, Some(Tone::Error));
    }

    /// Stale values are drawn muted, whatever they say.
    #[test]
    fn stale_usage_is_muted() {
        let mut usage = fixture(95., WireUsageStatus::Limited, NOW);
        usage.stale = true;
        assert_eq!(meter(&usage).tone, None);
    }

    /// A share outside 0..=100 is drawn at the nearest end.
    #[test]
    fn the_share_is_clamped() {
        assert_eq!(meter(&allowed(140.)).percent, 100.);
        assert_eq!(meter(&allowed(140.)).label, "100%");
        assert_eq!(meter(&allowed(-3.)).percent, 0.);
    }

    /// A limited headline says how long until it resets, while that is
    /// ahead; with no reset ahead (passed, waiting for new data, or
    /// unknown) it still says it is limited, not its share.
    #[test]
    fn a_limited_headline_counts_down_to_its_reset() {
        let mut usage = fixture(100., WireUsageStatus::Limited, NOW);
        assert_eq!(meter(&usage).label, "Limited · 2h 14m");
        usage.windows[0].resets_at_ms = Some(NOW);
        assert_eq!(meter(&usage).label, "Limited");
        usage.windows[0].resets_at_ms = None;
        assert_eq!(meter(&usage).label, "Limited");
    }

    /// One line per window, then the plan and when it was checked.
    #[test]
    fn the_tooltip_has_a_line_per_window() {
        let meter = meter(&allowed(38.));
        assert_eq!(
            meter.tooltip_lines,
            [
                "Session · 38% used · resets in 2h 14m",
                "Weekly · 41% used · resets in 3d 4h",
                "Weekly · Opus · 12% used",
                "Claude Pro · checked 3 min ago",
            ]
        );
        assert_eq!(
            meter.accessibility_label,
            "Claude usage. Session · 38% used · resets in 2h 14m. \
             Weekly · 41% used · resets in 3d 4h. Weekly · Opus · 12% used. \
             Claude Pro · checked 3 min ago"
        );
    }

    /// A window whose reset has passed waits for the daemon's next values.
    #[test]
    fn a_passed_reset_waits_for_new_data() {
        let mut usage = allowed(38.);
        usage.windows[0].resets_at_ms = Some(NOW);
        usage.windows[1].resets_at_ms = Some(NOW - MINUTE);
        let lines = meter(&usage).tooltip_lines;
        assert_eq!(lines[0], "Session · reset, waiting for new data");
        assert_eq!(lines[1], "Weekly · reset, waiting for new data");
    }

    /// The last line leaves an unknown plan out and says when the last
    /// refresh failed.
    #[test]
    fn the_last_line_names_the_plan_and_a_failed_refresh() {
        let mut usage = allowed(38.);
        usage.stale = true;
        assert_eq!(
            meter(&usage).tooltip_lines.last().map(String::as_str),
            Some("Claude Pro · checked 3 min ago · couldn't refresh")
        );
        usage.plan = None;
        assert_eq!(
            meter(&usage).tooltip_lines.last().map(String::as_str),
            Some("checked 3 min ago · couldn't refresh")
        );
        usage.stale = false;
        assert_eq!(
            meter(&usage).tooltip_lines.last().map(String::as_str),
            Some("checked 3 min ago")
        );
    }

    #[test]
    fn a_duration_is_said_in_its_two_largest_units() {
        let cases = [
            (0, "less than 1m"),
            (MINUTE - 1, "less than 1m"),
            (MINUTE, "1m"),
            (9 * MINUTE + 59_000, "9m"),
            (HOUR - 1, "59m"),
            (HOUR, "1h 0m"),
            (2 * HOUR + 14 * MINUTE, "2h 14m"),
            (DAY - 1, "23h 59m"),
            (DAY, "1d 0h"),
            (DAY + 3 * HOUR + 59 * MINUTE, "1d 3h"),
            (76 * HOUR, "3d 4h"),
        ];
        for (ms, said) in cases {
            assert_eq!(format_duration(ms), said, "{ms} ms");
        }
    }

    #[test]
    fn checked_says_how_long_ago() {
        let cases = [
            (NOW + MINUTE, "checked just now"),
            (NOW, "checked just now"),
            (NOW - MINUTE + 1, "checked just now"),
            (NOW - MINUTE, "checked 1 min ago"),
            (NOW - 59 * MINUTE, "checked 59 min ago"),
            (NOW - HOUR, "checked 1h 0m ago"),
            (NOW - 2 * HOUR - 14 * MINUTE, "checked 2h 14m ago"),
            (NOW - DAY - 3 * HOUR, "checked 1d 3h ago"),
        ];
        for (checked_at, said) in cases {
            assert_eq!(checked_ago(checked_at, NOW), said);
        }
    }
}

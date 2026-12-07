//! Text and time helpers: accent-free matching, Slack timestamps, "7d", "14:30".

use anyhow::{Result, bail};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use unicode_normalization::UnicodeNormalization;

/// Accent- and case-insensitive text for matching names ("Lê Hoàng" -> "le hoang").
pub fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| match c {
            'đ' => 'd',
            'Đ' => 'D',
            c => c,
        })
        .collect::<String>()
        .to_lowercase()
}

/// Slack's "1790000000.000100" as seconds.
pub fn ts_secs(ts: &str) -> Option<f64> {
    ts.parse::<f64>().ok()
}

/// A Slack ts as UTC ISO 8601 with milliseconds, like JavaScript's toISOString.
pub fn ts_to_iso(ts: &str) -> Option<String> {
    let secs = ts_secs(ts)?;
    let t = DateTime::<Utc>::from_timestamp_millis((secs * 1000.0).round() as i64)?;
    Some(t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// "YYYY-MM-DD HH:MM" in local time for an ISO time or a Slack ts; blanks when unknown.
pub fn when(time: Option<&str>) -> String {
    let parsed = time.and_then(|t| {
        DateTime::parse_from_rfc3339(t)
            .ok()
            .map(|d| d.with_timezone(&Local))
            .or_else(|| ts_secs(t).and_then(|s| Local.timestamp_opt(s as i64, 0).single()))
    });
    match parsed {
        Some(d) => d.format("%Y-%m-%d %H:%M").to_string(),
        None => " ".repeat(16),
    }
}

/// Epoch seconds as local "YYYY-MM-DD HH:MM".
pub fn local_time(secs: i64) -> String {
    Local
        .timestamp_opt(secs, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn relative(s: &str) -> Option<Duration> {
    let s = s.trim();
    let unit = s.chars().last()?;
    // whole positive amounts, small enough that adding them to now cannot overflow
    let n: i64 = s[..s.len() - unit.len_utf8()]
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=1_000_000).contains(n))?
        .into();
    match unit {
        'w' => Some(Duration::weeks(n)),
        'd' => Some(Duration::days(n)),
        'h' => Some(Duration::hours(n)),
        'm' => Some(Duration::minutes(n)),
        's' => Some(Duration::seconds(n)),
        _ => None,
    }
}

fn local_date_time(s: &str) -> Option<DateTime<Local>> {
    let s = s.trim();
    let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M"))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .ok()
                .map(|d| d.and_time(NaiveTime::MIN))
        })?;
    Local.from_local_datetime(&naive).earliest()
}

/// A time in the past: "7d", "12h", "30m", "2026-11-10", "2026-11-10 08:00" or RFC 3339.
/// Returns epoch milliseconds.
pub fn parse_since(s: &str) -> Result<i64> {
    if let Some(d) = relative(s) {
        return Ok((Utc::now() - d).timestamp_millis());
    }
    if let Some(t) = local_date_time(s) {
        return Ok(t.timestamp_millis());
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s.trim()) {
        return Ok(t.timestamp_millis());
    }
    bail!("--since: cannot read \"{s}\" (use 2026-11-10, \"2026-11-10 08:00\", 7d or 12h)")
}

/// A time in the future: "30m", "2h", "1d", "14:30" (today, or tomorrow once past),
/// "tomorrow 9:00", "2026-11-10 08:00" or RFC 3339. Returns epoch seconds.
pub fn parse_future(s: &str) -> Result<i64> {
    let now = Local::now();
    let t = s.trim();
    let t = t.strip_prefix("in ").unwrap_or(t);
    if let Some(d) = relative(t) {
        return Ok((now + d).timestamp());
    }
    let (day_offset, clock) = match t.strip_prefix("tomorrow") {
        Some(rest) => (1, rest.trim()),
        None => (0, t),
    };
    if let Ok(time) =
        NaiveTime::parse_from_str(if clock.is_empty() { "09:00" } else { clock }, "%H:%M")
    {
        let day = now.date_naive() + Duration::days(day_offset);
        if let Some(mut at) = Local.from_local_datetime(&day.and_time(time)).earliest() {
            if day_offset == 0 && at <= now {
                at += Duration::days(1);
            }
            return Ok(at.timestamp());
        }
    }
    if let Some(at) = local_date_time(t) {
        return Ok(at.timestamp());
    }
    if let Ok(at) = DateTime::parse_from_rfc3339(t) {
        return Ok(at.timestamp());
    }
    bail!(
        "cannot read the time \"{s}\" (use 30m, 2h, 1d, 14:30, \"tomorrow 9:00\" or \"2026-11-10 08:00\")"
    )
}

/// A duration in minutes: "30m", "2h", "1d" or a bare number of minutes.
pub fn parse_minutes(s: &str) -> Result<i64> {
    if let Ok(n) = s.trim().parse::<i64>()
        && n > 0
    {
        return Ok(n);
    }
    match relative(s) {
        Some(d) if d.num_minutes() > 0 => Ok(d.num_minutes()),
        _ => bail!("cannot read the duration \"{s}\" (use 30m, 2h or 1d)"),
    }
}

/// A message id as Slack writes it: "1790000000.000100". Links carry it as "p1790000000000100".
pub fn normalize_ts(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches('p');
    if s.len() == 16 && s.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format!("{}.{}", &s[..10], &s[10..]));
    }
    let (a, b) = s.split_once('.')?;
    (!a.is_empty()
        && a.bytes().all(|c| c.is_ascii_digit())
        && !b.is_empty()
        && b.bytes().all(|c| c.is_ascii_digit()))
    .then(|| s.to_string())
}

/// Slack's escaping for message text.
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
pub fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_vietnamese() {
        assert_eq!(fold("Lê Hoàng Đức"), "le hoang duc");
    }

    #[test]
    fn ts_round_trips() {
        assert_eq!(
            ts_to_iso("1790000000.000100").unwrap(),
            "2026-09-21T14:13:20.000Z"
        );
        assert_eq!(
            normalize_ts("p1790000000000100").unwrap(),
            "1790000000.000100"
        );
        assert_eq!(
            normalize_ts("1790000000.000100").unwrap(),
            "1790000000.000100"
        );
        assert!(normalize_ts("general").is_none());
    }

    #[test]
    fn times() {
        let now = Utc::now().timestamp();
        assert!((parse_future("30m").unwrap() - (now + 1800)).abs() <= 2);
        let at = parse_future("14:30").unwrap();
        assert!(at > now && at <= now + 86400);
        assert!((parse_since("1d").unwrap() / 1000 - (now - 86400)).abs() <= 2);
        assert!(parse_since("yesterday-ish").is_err());
        assert_eq!(parse_minutes("2h").unwrap(), 120);
        assert_eq!(parse_minutes("45").unwrap(), 45);
    }
}

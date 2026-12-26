//! Local time from a small table of cities, without a time zone database.

use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 is Sunday
    pub weekday: u32,
}

pub const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
    "December",
];
pub const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// (name, POSIX rule), such as ("Europe/Paris", "CET-1CEST,M3.5.0,M10.5.0/3")
pub fn zones() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("../../../assets/zones.tsv").lines().filter_map(|l| l.split_once('\t'))
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil(t: i64) -> Local {
    let days = t.div_euclid(86_400);
    let s = t.rem_euclid(86_400) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    Local {
        year: yoe + era * 400 + (month <= 2) as i64,
        month,
        day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        hour: s / 3600,
        minute: s / 60 % 60,
        second: s % 60,
        weekday: (days + 4).rem_euclid(7) as u32,
    }
}

struct Rule {
    offset: i64,
    dst: Option<(i64, Change, Change)>,
}

#[derive(Clone, Copy)]
struct Change {
    month: i64,
    week: i64,
    day: i64,
    at: i64,
}

impl Change {
    /// Seconds since 1970 of this change in `year`, in the local time before it.
    fn in_year(&self, year: i64) -> i64 {
        let first = days_from_civil(year, self.month, 1);
        let dow = (first + 4).rem_euclid(7);
        let mut d = first + (self.day - dow).rem_euclid(7) + (self.week - 1) * 7;
        let next = if self.month == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, self.month + 1, 1) };
        while d >= next {
            d -= 7;
        }
        d * 86_400 + self.at
    }
}

fn parse(rule: &str) -> Option<Rule> {
    fn name(s: &str) -> &str {
        match s.strip_prefix('<') {
            Some(r) => r.split_once('>').map_or("", |x| x.1),
            None => s.trim_start_matches(|c: char| c.is_ascii_alphabetic()),
        }
    }
    fn hms(s: &str) -> Option<i64> {
        let neg = s.starts_with('-');
        let mut t = 0;
        for (i, p) in s.trim_start_matches(['-', '+']).split(':').enumerate() {
            t += p.parse::<i64>().ok()? * [3600, 60, 1].get(i)?;
        }
        Some(if neg { -t } else { t })
    }
    let mut parts = rule.split(',');
    let head = name(parts.next()?);
    let end = head.find(|c: char| !(c.is_ascii_digit() || "+-:".contains(c))).unwrap_or(head.len());
    let offset = -hms(&head[..end])?;
    let rest = &head[end..];
    if rest.is_empty() {
        return Some(Rule { offset, dst: None });
    }
    let own = name(rest);
    let dst = if own.is_empty() { offset + 3600 } else { -hms(own)? };
    let mut change = || -> Option<Change> {
        let p = parts.next()?;
        let (date, at) = p.split_once('/').unwrap_or((p, "2"));
        let mut n = date.strip_prefix('M')?.split('.').map(|v| v.parse::<i64>());
        Some(Change { month: n.next()?.ok()?, week: n.next()?.ok()?, day: n.next()?.ok()?, at: hms(at)? })
    };
    Some(Rule { offset, dst: Some((dst, change()?, change()?)) })
}

/// Seconds to add to UTC at time `t` in the named zone (UTC if unknown).
pub fn offset(zone: &str, t: i64) -> i64 {
    let Some(r) = zones().find(|z| z.0 == zone).and_then(|z| parse(z.1)) else { return 0 };
    let Some((dst, start, end)) = r.dst else { return r.offset };
    let year = civil(t + r.offset).year;
    let s = start.in_year(year) - r.offset;
    let e = end.in_year(year) - dst;
    let summer = if s < e { t >= s && t < e } else { t >= s || t < e };
    if summer {
        dst
    } else {
        r.offset
    }
}

pub fn local(zone: &str, t: i64) -> Local {
    civil(t + offset(zone, t))
}

impl Local {
    pub fn time(&self, h24: bool) -> String {
        if h24 {
            format!("{:02}:{:02}", self.hour, self.minute)
        } else {
            let h = match self.hour % 12 {
                0 => 12,
                h => h,
            };
            format!("{h}:{:02} {}", self.minute, if self.hour < 12 { "AM" } else { "PM" })
        }
    }
    pub fn date(&self) -> String {
        format!("{} {} {}", self.day, MONTHS[self.month as usize - 1], self.year)
    }
    pub fn short_date(&self) -> String {
        format!("{} {}", self.day, &MONTHS[self.month as usize - 1][..3])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_zone_parses() {
        for (name, rule) in zones() {
            assert!(parse(rule).is_some(), "{name} {rule}");
        }
    }

    #[test]
    fn known_moments() {
        let l = local("Etc/UTC", 1_000_000_000);
        assert_eq!((l.year, l.month, l.day, l.hour, l.minute, l.second, l.weekday), (2001, 9, 9, 1, 46, 40, 0));
        // Paris: UTC+1 in winter, UTC+2 in summer
        assert_eq!(offset("Europe/Paris", 1_767_225_600), 3600); // 1 Jan 2026
        assert_eq!(offset("Europe/Paris", 1_782_864_000), 7200); // 1 Jul 2026
        // The switch itself: 29 March 2026, 01:00 UTC
        assert_eq!(offset("Europe/Paris", 1_774_745_999), 3600);
        assert_eq!(offset("Europe/Paris", 1_774_746_000), 7200);
        // Southern summer time spans the new year
        assert_eq!(offset("Australia/Sydney", 1_767_225_600), 11 * 3600);
        assert_eq!(offset("Australia/Sydney", 1_782_864_000), 10 * 3600);
        assert_eq!(offset("Asia/Kolkata", 0), 19_800);
        assert_eq!(offset("America/New_York", 1_767_225_600), -5 * 3600);
    }

    #[test]
    fn clock_faces() {
        let l = local("Etc/UTC", 0);
        assert_eq!(l.time(true), "00:00");
        assert_eq!(l.time(false), "12:00 AM");
        assert_eq!(l.date(), "1 January 1970");
    }
}

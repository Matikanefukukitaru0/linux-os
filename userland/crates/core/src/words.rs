//! Numbers as people say them.

pub fn size(bytes: u64) -> String {
    const U: [&str; 5] = ["bytes", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        return if bytes == 1 { "1 byte".into() } else { format!("{bytes} bytes") };
    }
    if v < 9.95 && u > 1 {
        format!("{v:.1} {}", U[u])
    } else {
        format!("{v:.0} {}", U[u])
    }
}

pub fn speed(bytes_per_second: f64) -> String {
    format!("{}/s", size(bytes_per_second.max(0.0) as u64))
}

/// A duration, rounded to what someone would say aloud.
pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let plural = |n: u64, w: &str| if n == 1 { format!("1 {w}") } else { format!("{n} {w}s") };
    match s {
        0..=1 => "a second".into(),
        2..=59 => plural(s, "second"),
        60..=89 => "a minute".into(),
        90..=3569 => plural((s + 30) / 60, "minute"),
        _ if s < 86_000 => plural((s + 1800) / 3600, "hour"),
        _ => plural((s + 43_200) / 86_400, "day"),
    }
}

/// "3 minutes ago"
pub fn ago(seconds: f64) -> String {
    if seconds < 5.0 {
        "just now".into()
    } else {
        format!("{} ago", duration(seconds))
    }
}

/// How much of the processor, in words. `share` is 0 to 1 of the whole machine.
pub fn share(share: f32) -> &'static str {
    match share {
        s if s >= 0.9 => "nearly all",
        s if s >= 0.66 => "most",
        s if s >= 0.45 => "about half",
        s if s >= 0.28 => "about a third",
        s if s >= 0.18 => "about a quarter",
        _ => "a little",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(1536), "2 KB");
        assert_eq!(size(1024 * 1024 * 3 / 2), "1.5 MB");
        assert_eq!(size(250 << 20), "250 MB");
        assert_eq!(size(4 << 30), "4.0 GB");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(0.4), "a second");
        assert_eq!(duration(12.0), "12 seconds");
        assert_eq!(duration(65.0), "a minute");
        assert_eq!(duration(125.0), "2 minutes");
        assert_eq!(duration(7200.0), "2 hours");
        assert_eq!(ago(2.0), "just now");
    }
}

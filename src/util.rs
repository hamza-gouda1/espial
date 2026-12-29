// Copyright (C) Hamza Gouda
// SPDX-License-Identifier: GPL-3.0-or-later
//! Small helpers: paths, private file writes, time formatting, lenient JSON numbers.

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => home().join(fallback),
    }
}

pub fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}

pub fn config_dir() -> PathBuf {
    config_home().join("espial")
}

pub fn data_dir() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share").join("espial")
}

pub fn expand(p: &str) -> PathBuf {
    if p == "~" {
        home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// Show a path with the home directory abbreviated to `~`.
pub fn tilde(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

pub fn mkdir_private(p: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(p)?;
    fs::set_permissions(p, Permissions::from_mode(0o700))?;
    // Ensure espial-owned parent directories (e.g. ~/.local/share/espial/accounts) are also 0700.
    let owned_roots = [config_dir(), data_dir(), data_dir().join("accounts")];
    for root in &owned_roots {
        if p.starts_with(root) && root.is_dir() {
            fs::set_permissions(root, Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Atomically replace `path` with `data`, readable only by the owner.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let owned_roots = [config_dir(), data_dir()];
    if let Some(dir) = path.parent() {
        if owned_roots.iter().any(|r| dir.starts_with(r)) {
            mkdir_private(dir)?;
        } else {
            fs::create_dir_all(dir)?;
        }
    }
    let pid = std::process::id();
    let (tmp, mut f) = loop {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut os = path.as_os_str().to_owned();
        os.push(format!(".tmp.{pid}.{seq}"));
        let candidate = PathBuf::from(os);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let write_res = (|| -> io::Result<()> {
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();
    drop(f);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Some(dir) = path.parent() {
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| {
            p.metadata()
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

/// A JSON number that may arrive as a number or as a numeric string. Rejects NaN/Inf.
pub fn num(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n| n.is_finite())
}

fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, mo: i64) -> Option<i64> {
    match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(y) { 29 } else { 28 }),
        _ => None,
    }
}

/// Parse an RFC 3339 timestamp such as `2026-11-06T16:39:59.971547+00:00` to Unix seconds.
pub fn parse_iso8601(s: &str) -> Option<i64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let digits = |a: usize, b: usize| -> Option<i64> {
        let sub = s.get(a..b)?;
        sub.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
        sub.parse::<i64>().ok()
    };
    let (y, mo, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let (h, mi, se) = (digits(11, 13)?, digits(14, 16)?, digits(17, 19)?);
    let max_d = days_in_month(y, mo)?;
    if !(1970..=9999).contains(&y)
        || !(1..=max_d).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&mi)
        || !(0..=60).contains(&se)
    {
        return None;
    }
    let mut rest = s.get(19..)?;
    if let Some(frac) = rest.strip_prefix('.') {
        let count = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        if count == 0 {
            return None;
        }
        rest = &frac[count..];
    }
    let offset = match rest.as_bytes().first().copied() {
        None => 0,
        Some(b'Z' | b'z') => {
            if rest.len() != 1 {
                return None;
            }
            0
        }
        Some(sign @ (b'+' | b'-')) => {
            let tz = &rest[1..];
            let (oh_str, om_str) = if let Some((a, b)) = tz.split_once(':') {
                (a, Some(b))
            } else if tz.len() == 4 {
                (&tz[..2], Some(&tz[2..4]))
            } else if tz.len() == 2 {
                (tz, None)
            } else {
                return None;
            };
            if oh_str.len() != 2 || !oh_str.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let oh: i64 = oh_str.parse().ok()?;
            let om: i64 = match om_str {
                Some(m) => {
                    if m.len() != 2 || !m.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    m.parse().ok()?
                }
                None => 0,
            };
            if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
                return None;
            }
            let off = oh * 3600 + om * 60;
            if sign == b'-' {
                -off
            } else {
                off
            }
        }
        _ => return None,
    };
    Some(
        days_from_civil(y, mo, d)
            .saturating_mul(86_400)
            .saturating_add(h * 3600 + mi * 60 + se)
            .saturating_sub(offset),
    )
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Proleptic Gregorian `(year, month, day)` from days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z.saturating_add(719_468);
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Format a Unix timestamp (seconds) as a UTC `YYYY-MM-DD` date string.
pub fn utc_date_from_ts(ts: i64) -> String {
    let (y, m, d) = civil_from_days(ts.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Strictly parse a `YYYY-MM-DD` calendar date to Unix seconds at 00:00:00 UTC.
pub fn parse_date_ymd(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let digits = |a: usize, b: usize| -> Option<i64> {
        let sub = s.get(a..b)?;
        sub.bytes().all(|c| c.is_ascii_digit()).then_some(())?;
        sub.parse::<i64>().ok()
    };
    let (y, mo, d) = (digits(0, 4)?, digits(5, 7)?, digits(8, 10)?);
    let max_d = days_in_month(y, mo)?;
    if !(1970..=9999).contains(&y) || !(1..=max_d).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, mo, d).saturating_mul(86_400))
}

/// Midnight UTC (`00:00:00Z`) for the day containing `ts`.
pub fn start_of_utc_day(ts: i64) -> i64 {
    ts.div_euclid(86_400).saturating_mul(86_400)
}

/// Midnight UTC `days` calendar days before the UTC day containing `now`.
pub fn utc_days_ago(now: i64, days: i64) -> i64 {
    start_of_utc_day(now).saturating_sub(days.saturating_mul(86_400))
}

pub fn fmt_dur(secs: i64) -> String {
    if secs <= 0 {
        return "now".into();
    }
    let m = secs / 60;
    let h = m / 60;
    let d = h / 24;
    if d >= 1 {
        format!("{}d {}h", d, h % 24)
    } else if h >= 1 {
        format!("{}h {:02}m", h, m % 60)
    } else if m >= 1 {
        format!("{m}m")
    } else {
        "<1m".into()
    }
}

pub fn fmt_ago_at(ts: i64, now_ts: i64) -> String {
    let s = now_ts.saturating_sub(ts);
    if s < 60 {
        "just now".into()
    } else {
        format!("{} ago", fmt_dur(s))
    }
}

pub fn fmt_ago(ts: i64) -> String {
    fmt_ago_at(ts, now())
}

pub fn mask_email(e: &str) -> String {
    match e.split_once('@') {
        Some((user, domain)) => {
            let c: Vec<char> = user.chars().collect();
            match c.len() {
                0 => format!("•••@{domain}"),
                1..=3 => format!("{}•••@{domain}", c[0]),
                n => format!("{}{}•••{}@{domain}", c[0], c[1], c[n - 1]),
            }
        }
        None => e.to_string(),
    }
}

/// One shared HTTP client: 20 s timeout, HTTP errors returned as normal responses.
pub fn http() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build();
    config.into()
}

/// Shared HTTP client with redirects disabled (used for local RPC endpoints carrying CSRF tokens).
pub fn http_no_redirects() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build();
    config.into()
}

/// Read an HTTP response body as JSON, bounded to `max_bytes`.
pub fn read_json_bounded(
    resp: &mut ureq::http::Response<ureq::Body>,
    max_bytes: u64,
) -> Result<serde_json::Value, String> {
    let mut reader = resp.body_mut().as_reader().take(max_bytes + 1);
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("response exceeds {max_bytes} byte limit"));
    }
    serde_json::from_slice(&buf).map_err(|e| e.to_string())
}

pub const USER_AGENT: &str = concat!("espial/", env!("CARGO_PKG_VERSION"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso8601("2026-11-06T16:39:59.971547+00:00"),
            Some(1_793_983_199)
        );
        assert_eq!(
            parse_iso8601("2026-11-06T18:39:59+02:00"),
            Some(1_793_983_199)
        );
        assert_eq!(parse_iso8601("garbage"), None);
        assert_eq!(parse_iso8601("2026-99-99T99:99:99Z"), None);
        assert_eq!(parse_iso8601("2026-02-29T12:00:00Z"), None);
        assert_eq!(parse_iso8601("2024-02-29T12:00:00Z"), Some(1_709_208_000));
        assert_eq!(parse_iso8601("2026/11/06T16:39:59Z"), None);
        assert_eq!(parse_iso8601("2026-11-06T16:39:59Zextra"), None);
    }

    #[test]
    fn finite_numbers_only() {
        assert_eq!(num(&serde_json::json!(42.5)), Some(42.5));
        assert_eq!(num(&serde_json::json!(" 12.25 ")), Some(12.25));
        assert_eq!(num(&serde_json::json!("NaN")), None);
        assert_eq!(num(&serde_json::json!("inf")), None);
        assert_eq!(num(&serde_json::json!("-infinity")), None);
    }

    #[test]
    fn private_dirs_and_writes() {
        let base = std::env::temp_dir().join(format!("espial-util-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let sub = base.join("a/b");
        mkdir_private(&sub).unwrap();
        assert_eq!(
            fs::metadata(&sub).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let target = sub.join("secret.json");
        write_private(&target, b"{\"ok\":1}").unwrap();
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        write_private(&target, b"{\"ok\":2}").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"{\"ok\":2}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_dur(59), "<1m");
        assert_eq!(fmt_dur(37 * 60), "37m");
        assert_eq!(fmt_dur(2 * 3600 + 14 * 60), "2h 14m");
        assert_eq!(fmt_dur(3 * 86_400 + 4 * 3600), "3d 4h");
        assert_eq!(fmt_ago_at(1000, 1045), "just now");
        assert_eq!(fmt_ago_at(1000, 1000 + 3 * 3600 + 12 * 60), "3h 12m ago");
        assert_eq!(
            fmt_ago_at(1000, 1000 + 4 * 86_400 + 15 * 3600),
            "4d 15h ago"
        );
        assert_eq!(fmt_ago_at(2000, 1000), "just now");
    }

    #[test]
    fn utc_dates_and_civil_roundtrip() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(utc_date_from_ts(0), "1970-01-01");
        assert_eq!(utc_date_from_ts(86_399), "1970-01-01");
        assert_eq!(utc_date_from_ts(86_400), "1970-01-02");
        assert_eq!(parse_date_ymd("1970-01-01"), Some(0));
        assert_eq!(parse_date_ymd("2024-02-29"), Some(1_709_164_800));
        assert_eq!(utc_date_from_ts(1_709_164_800), "2024-02-29");
        assert_eq!(parse_date_ymd("2026-02-29"), None);
        assert_eq!(parse_date_ymd("2026-02-30"), None);
        assert_eq!(parse_date_ymd("2026-13-01"), None);
        assert_eq!(parse_date_ymd("2026-00-10"), None);
        assert_eq!(parse_date_ymd("2026-1-01"), None);
        assert_eq!(parse_date_ymd(" 2026-01-01"), None);
        assert_eq!(parse_date_ymd("2026-01-01Z"), None);
        assert_eq!(parse_date_ymd("1969-12-31"), None);
        assert_eq!(start_of_utc_day(86_400 + 3_723), 86_400);
        assert_eq!(utc_days_ago(10 * 86_400 + 500, 6), 4 * 86_400);
        assert_eq!(
            utc_date_from_ts(utc_days_ago(1_709_251_200, 1)),
            "2024-02-29"
        );
    }

    #[test]
    fn masking() {
        assert_eq!(mask_email("someone@example.com"), "so•••e@example.com");
        assert_eq!(mask_email("ab@x.io"), "a•••@x.io");
    }
}

//! Small helpers: paths, private file writes, time formatting, lenient JSON numbers.

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    fs::create_dir_all(p)?;
    fs::set_permissions(p, Permissions::from_mode(0o700))
}

/// Atomically replace `path` with `data`, readable only by the owner.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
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

/// A JSON number that may arrive as a number or as a numeric string.
pub fn num(v: &serde_json::Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Parse an RFC 3339 timestamp such as `2026-11-06T16:39:59.971547+00:00` to Unix seconds.
pub fn parse_iso8601(s: &str) -> Option<i64> {
    let s = s.trim();
    let field = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (h, mi, se) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    let mut rest = s.get(19..)?;
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        rest = &frac[digits..];
    }
    let offset = match rest.chars().next() {
        None | Some('Z') | Some('z') => 0,
        Some(sign @ ('+' | '-')) => {
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest
                .get(3..)
                .map(|r| r.trim_start_matches(':'))
                .and_then(|r| r.get(0..2))
                .and_then(|r| r.parse().ok())
                .unwrap_or(0);
            let off = oh * 3600 + om * 60;
            if sign == '-' {
                -off
            } else {
                off
            }
        }
        _ => return None,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - offset)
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

pub fn fmt_ago(ts: i64) -> String {
    let s = now() - ts;
    if s < 60 {
        "just now".into()
    } else {
        format!("{} ago", fmt_dur(s))
    }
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
    }

    #[test]
    fn durations() {
        assert_eq!(fmt_dur(59), "<1m");
        assert_eq!(fmt_dur(37 * 60), "37m");
        assert_eq!(fmt_dur(2 * 3600 + 14 * 60), "2h 14m");
        assert_eq!(fmt_dur(3 * 86_400 + 4 * 3600), "3d 4h");
    }

    #[test]
    fn masking() {
        assert_eq!(mask_email("someone@example.com"), "so•••e@example.com");
        assert_eq!(mask_email("ab@x.io"), "a•••@x.io");
    }
}

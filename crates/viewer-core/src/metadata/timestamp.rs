//! Timestamp extraction, filename fallback parsing, offline timezone resolution, and dual-time formatting.

use std::path::Path;
use std::sync::OnceLock;

use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;
use tzf_rs::DefaultFinder;

use crate::logging::{event_code, log_warn_event};
use crate::model::{MediaItem, TimelineGrouping, TimestampSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTimestamp {
    pub captured_utc_ms: Option<i64>,
    pub tz_offset_min: Option<i32>,
    pub source: TimestampSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualTimeDisplay {
    /// Primary bold label, e.g. `"2026-10-04  19:42  (UTC+8)"` or `"2026-10-04  19:42 (from filename)"`.
    pub local_line: String,
    /// Secondary muted label converted to home TZ; `None` if identical to local time or no offset.
    pub home_line: Option<String>,
    /// Optional fallback source indicator, e.g. `"(from filename)"` or `"(from file mtime)"`.
    pub fallback_source: Option<&'static str>,
}

fn tz_finder() -> &'static DefaultFinder {
    static FINDER: OnceLock<DefaultFinder> = OnceLock::new();
    FINDER.get_or_init(DefaultFinder::new)
}

/// Resolve an IANA timezone name from GPS coordinates using `tzf-rs`.
/// Note: `tzf-rs` expects `(longitude, latitude)` order!
pub fn timezone_from_gps(lat: f64, lon: f64) -> Option<Tz> {
    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    let name = tz_finder().get_tz_name(lon, lat);
    name.parse::<Tz>().ok()
}

/// Compute the UTC offset (in minutes, DST-aware) for a naive local capture timestamp in `tz`.
pub fn offset_minutes_for_local(naive: NaiveDateTime, tz: Tz) -> Option<i32> {
    match tz.from_local_datetime(&naive) {
        chrono::LocalResult::Single(dt) => Some(dt.offset().fix().local_minus_utc() / 60),
        chrono::LocalResult::Ambiguous(early, _) => {
            Some(early.offset().fix().local_minus_utc() / 60)
        }
        chrono::LocalResult::None => None,
    }
}

/// Compute the UTC offset (in minutes, DST-aware) for a UTC instant in `tz`.
pub fn offset_minutes_for_utc(utc: DateTime<Utc>, tz: Tz) -> i32 {
    tz.from_utc_datetime(&utc.naive_utc())
        .offset()
        .fix()
        .local_minus_utc()
        / 60
}

/// Parse an EXIF offset string like `"+08:00"`, `"-05:00"`, `"+0530"`, or `"Z"` into minutes.
pub fn parse_offset_minutes(raw: &str) -> Option<i32> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("z") || s.eq_ignore_ascii_case("utc") {
        return Some(0);
    }
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1, r)
    } else {
        return None;
    };
    let clean: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
    if clean.len() < 2 {
        return None;
    }
    let hours: i32 = clean.get(0..2)?.parse().ok()?;
    let mins: i32 = clean.get(2..4).unwrap_or("0").parse().ok()?;
    if hours > 18 || mins >= 60 {
        return None;
    }
    Some(sign * (hours * 60 + mins))
}

/// Parse an EXIF datetime string (`"YYYY:MM:DD HH:MM:SS"` or `"YYYY-MM-DD HH:MM:SS"`).
pub fn parse_exif_datetime(raw: &str) -> Option<NaiveDateTime> {
    let s = raw.trim().trim_matches('\0');
    for fmt in [
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y:%m:%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(dt);
        }
    }
    None
}

/// Parse an ISO-8601 datetime string (e.g., QuickTime `com.apple.quicktime.creationdate`:
/// `"2026-10-04T19:42:15+0800"` or `"2026-10-04T11:42:15Z"`).
pub fn parse_iso8601_datetime(raw: &str) -> Option<(NaiveDateTime, Option<i32>)> {
    let s = raw.trim().trim_matches('\0');
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some((dt.naive_local(), Some(dt.offset().local_minus_utc() / 60)));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S%z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(s, fmt) {
            return Some((dt.naive_local(), Some(dt.offset().local_minus_utc() / 60)));
        }
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some((naive, None));
        }
    }
    None
}

/// Extract a local capture timestamp from common camera/phone/messaging filenames.
/// Supports:
/// - WhatsApp: `IMG-20261004-WA0012.jpg`, `VID-20261004-WA0003.mp4`
/// - Pixel / Xiaomi / Android: `PXL_20261004_194215123.jpg`, `IMG_20261004_194215.heic`, `20261004_194215.jpg`
/// - ISO-style: `2026-10-04_19-42-15.png`, `2026-10-04.jpg`
pub fn parse_filename_timestamp(file_name: &str) -> Option<NaiveDateTime> {
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);

    // 1. Scan for `YYYYMMDD[_-]HHMMSS`
    let bytes = stem.as_bytes();
    for i in 0..bytes.len() {
        if i + 15 <= bytes.len()
            && is_digits(&bytes[i..i + 8])
            && (bytes[i + 8] == b'_' || bytes[i + 8] == b'-')
            && is_digits(&bytes[i + 9..i + 15])
        {
            if let Some(dt) = build_naive_datetime(&stem[i..i + 8], &stem[i + 9..i + 15]) {
                return Some(dt);
            }
        }
    }

    // 2. Scan for `YYYY-MM-DD[_ T]HH[-:]MM[-:]SS`
    for i in 0..bytes.len() {
        if i + 19 <= bytes.len()
            && is_digits(&bytes[i..i + 4])
            && bytes[i + 4] == b'-'
            && is_digits(&bytes[i + 5..i + 7])
            && bytes[i + 7] == b'-'
            && is_digits(&bytes[i + 8..i + 10])
            && (bytes[i + 10] == b'_' || bytes[i + 10] == b' ' || bytes[i + 10] == b'T')
            && is_digits(&bytes[i + 11..i + 13])
            && (bytes[i + 13] == b'-' || bytes[i + 13] == b':')
            && is_digits(&bytes[i + 14..i + 16])
            && (bytes[i + 16] == b'-' || bytes[i + 16] == b':')
            && is_digits(&bytes[i + 17..i + 19])
        {
            let date_s = format!(
                "{}{}{}",
                &stem[i..i + 4],
                &stem[i + 5..i + 7],
                &stem[i + 8..i + 10]
            );
            let time_s = format!(
                "{}{}{}",
                &stem[i + 11..i + 13],
                &stem[i + 14..i + 16],
                &stem[i + 17..i + 19]
            );
            if let Some(dt) = build_naive_datetime(&date_s, &time_s) {
                return Some(dt);
            }
        }
    }

    // 3. WhatsApp or date-only `YYYYMMDD` (bounded by non-digits so we don't match random numbers)
    for i in 0..bytes.len() {
        if i + 8 <= bytes.len() && is_digits(&bytes[i..i + 8]) {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let right_ok = i + 8 == bytes.len() || !bytes[i + 8].is_ascii_digit();
            if left_ok && right_ok {
                if let Some(dt) = build_naive_datetime(&stem[i..i + 8], "120000") {
                    return Some(dt);
                }
            }
        }
    }

    // 4. Date-only `YYYY-MM-DD`
    for i in 0..bytes.len() {
        if i + 10 <= bytes.len()
            && is_digits(&bytes[i..i + 4])
            && bytes[i + 4] == b'-'
            && is_digits(&bytes[i + 5..i + 7])
            && bytes[i + 7] == b'-'
            && is_digits(&bytes[i + 8..i + 10])
        {
            let date_s = format!(
                "{}{}{}",
                &stem[i..i + 4],
                &stem[i + 5..i + 7],
                &stem[i + 8..i + 10]
            );
            if let Some(dt) = build_naive_datetime(&date_s, "120000") {
                return Some(dt);
            }
        }
    }

    None
}

fn is_digits(slice: &[u8]) -> bool {
    slice.iter().all(|b| b.is_ascii_digit())
}

fn build_naive_datetime(yyyymmdd: &str, hhmmss: &str) -> Option<NaiveDateTime> {
    let y: i32 = yyyymmdd.get(0..4)?.parse().ok()?;
    let m: u32 = yyyymmdd.get(4..6)?.parse().ok()?;
    let d: u32 = yyyymmdd.get(6..8)?.parse().ok()?;
    if !(1990..=2100).contains(&y) {
        return None;
    }
    let hh: u32 = hhmmss.get(0..2)?.parse().ok()?;
    let mm: u32 = hhmmss.get(2..4)?.parse().ok()?;
    let ss: u32 = hhmmss.get(4..6)?.parse().ok()?;
    let date = NaiveDate::from_ymd_opt(y, m, d)?;
    date.and_hms_opt(hh, mm, ss)
}

/// Resolve final UTC instant, timezone offset, and source per specification §4.2.
pub fn resolve_capture_timestamp(
    file_path: &Path,
    embedded_local: Option<NaiveDateTime>,
    embedded_offset_min: Option<i32>,
    gps: Option<(f64, f64)>,
    mtime_ms: Option<i64>,
) -> ResolvedTimestamp {
    let (naive, source) = if let Some(dt) = embedded_local {
        (Some(dt), TimestampSource::Exif)
    } else if let Some(fname) = file_path.file_name().and_then(|s| s.to_str()) {
        if let Some(dt) = parse_filename_timestamp(fname) {
            log_warn_event(
                event_code::METADATA_TIMESTAMP_FALLBACK,
                file_path,
                "embedded capture timestamp missing; fell back to filename pattern",
            );
            (Some(dt), TimestampSource::Filename)
        } else {
            log_warn_event(
                event_code::METADATA_TIMESTAMP_FALLBACK,
                file_path,
                "embedded capture timestamp and filename pattern missing; fell back to file mtime",
            );
            return ResolvedTimestamp {
                captured_utc_ms: mtime_ms,
                tz_offset_min: None,
                source: TimestampSource::Mtime,
            };
        }
    } else {
        log_warn_event(
            event_code::METADATA_TIMESTAMP_FALLBACK,
            file_path,
            "embedded capture timestamp missing; fell back to file mtime",
        );
        return ResolvedTimestamp {
            captured_utc_ms: mtime_ms,
            tz_offset_min: None,
            source: TimestampSource::Mtime,
        };
    };

    let Some(naive) = naive else {
        return ResolvedTimestamp {
            captured_utc_ms: mtime_ms,
            tz_offset_min: None,
            source: TimestampSource::Mtime,
        };
    };

    let tz_offset_min = embedded_offset_min.or_else(|| {
        let (lat, lon) = gps?;
        let tz = timezone_from_gps(lat, lon)?;
        offset_minutes_for_local(naive, tz)
    });

    // Store UTC instant if we have an offset; otherwise treat naive local wall-clock as UTC for
    // deterministic sorting while preserving `tz_offset_min = None`.
    let captured_utc_ms = match tz_offset_min {
        Some(off_min) => Some(naive.and_utc().timestamp_millis() - (off_min as i64) * 60_000),
        None => Some(naive.and_utc().timestamp_millis()),
    };

    ResolvedTimestamp {
        captured_utc_ms,
        tz_offset_min,
        source,
    }
}

/// Format an offset in minutes as `UTC+8`, `UTC-5`, `UTC+5:30`, or `UTC`.
pub fn format_utc_offset(offset_min: i32) -> String {
    if offset_min == 0 {
        return "UTC".to_string();
    }
    let sign = if offset_min > 0 { '+' } else { '-' };
    let abs = offset_min.abs();
    let h = abs / 60;
    let m = abs % 60;
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// Format an offset in minutes as ISO `+08:00` / `-05:00` (used in CSV export).
pub fn format_iso_offset(offset_min: i32) -> String {
    let sign = if offset_min >= 0 { '+' } else { '-' };
    let abs = offset_min.abs();
    format!("{sign}{:02}:{:02}", abs / 60, abs % 60)
}

/// Build the Inspector dual-time display per §4.2.
/// `home_tz_override`: optional IANA timezone name (e.g. `"Europe/Zurich"`). If `None`, uses the
/// laptop's system timezone.
pub fn format_dual_time(
    captured_utc_ms: Option<i64>,
    tz_offset_min: Option<i32>,
    source: TimestampSource,
    home_tz_override: Option<&str>,
) -> DualTimeDisplay {
    let fallback_source = source.indicator();
    let Some(utc_ms) = captured_utc_ms else {
        return DualTimeDisplay {
            local_line: "Unknown time".to_string(),
            home_line: None,
            fallback_source,
        };
    };
    let Some(utc_dt) = DateTime::from_timestamp_millis(utc_ms) else {
        return DualTimeDisplay {
            local_line: "Unknown time".to_string(),
            home_line: None,
            fallback_source,
        };
    };

    let Some(local_off_min) = tz_offset_min else {
        // Wall-clock time without known offset: no home-time conversion.
        let wall = utc_dt.format("%Y-%m-%d  %H:%M").to_string();
        return DualTimeDisplay {
            local_line: wall,
            home_line: None,
            fallback_source,
        };
    };

    let fixed = FixedOffset::east_opt(local_off_min * 60)
        .unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
    let local_dt = utc_dt.with_timezone(&fixed);
    let local_line = format!(
        "{}  ({})",
        local_dt.format("%Y-%m-%d  %H:%M"),
        format_utc_offset(local_off_min)
    );

    let (home_dt_str, home_off_min, home_label) = match home_tz_override
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<Tz>().ok())
    {
        Some(tz) => {
            let hdt = utc_dt.with_timezone(&tz);
            let off = offset_minutes_for_utc(utc_dt, tz);
            let abbr = hdt.format("%Z").to_string();
            (hdt.format("%Y-%m-%d  %H:%M").to_string(), off, abbr)
        }
        None => {
            let hdt = utc_dt.with_timezone(&Local);
            let off = hdt.offset().local_minus_utc() / 60;
            let abbr = format_utc_offset(off);
            (hdt.format("%Y-%m-%d  %H:%M").to_string(), off, abbr)
        }
    };

    let home_line = if home_off_min == local_off_min {
        None
    } else {
        Some(format!("{home_dt_str}  ({home_label})"))
    };

    DualTimeDisplay {
        local_line,
        home_line,
        fallback_source,
    }
}

/// Format local timestamp string for CSV export (`YYYY-MM-DDTHH:MM:SS`).
pub fn format_local_iso_for_csv(captured_utc_ms: Option<i64>, tz_offset_min: Option<i32>) -> String {
    let Some(utc_ms) = captured_utc_ms else {
        return String::new();
    };
    let Some(utc_dt) = DateTime::from_timestamp_millis(utc_ms) else {
        return String::new();
    };
    let off = tz_offset_min.unwrap_or(0);
    let fixed = FixedOffset::east_opt(off * 60).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
    utc_dt
        .with_timezone(&fixed)
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}

/// Build timeline section key and human header label for `grouping`.
pub fn timeline_bucket(item: &MediaItem, grouping: TimelineGrouping) -> (String, String) {
    let Some(utc_ms) = item.captured_utc_ms else {
        return ("unknown".to_string(), "Unknown Date".to_string());
    };
    let Some(utc_dt) = DateTime::from_timestamp_millis(utc_ms) else {
        return ("unknown".to_string(), "Unknown Date".to_string());
    };
    let off = item.tz_offset_min.unwrap_or(0);
    let fixed = FixedOffset::east_opt(off * 60).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
    let local = utc_dt.with_timezone(&fixed);

    match grouping {
        TimelineGrouping::None => ("all".to_string(), "All Photos".to_string()),
        TimelineGrouping::Day => (
            local.format("%Y-%m-%d").to_string(),
            local.format("%A, %-d %b %Y").to_string(),
        ),
        TimelineGrouping::Week => {
            let d = local.date_naive();
            let key = format!("{}-W{:02}", iso_year(d), iso_week(d));
            let label = format!("Week {}, {}", iso_week(d), iso_year(d));
            (key, label)
        }
        TimelineGrouping::Month => (
            local.format("%Y-%m").to_string(),
            local.format("%B %Y").to_string(),
        ),
        TimelineGrouping::Year => (
            local.format("%Y").to_string(),
            local.format("%Y").to_string(),
        ),
    }
}

fn iso_year(d: NaiveDate) -> i32 {
    chrono::Datelike::iso_week(&d).year()
}

fn iso_week(d: NaiveDate) -> u32 {
    chrono::Datelike::iso_week(&d).week()
}

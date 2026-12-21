//! Dates and times the way the user's own system writes them (region settings on Windows, the locale on
//! Linux and macOS), instead of one fixed layout. Android formats times in Java, which already follows the
//! phone's settings; there the engine only hands over timestamps.
use chrono::{DateTime, Local, NaiveDateTime};

/// Reads a time the way it was stored in the database or `runs.csv`: local time, with or without seconds.
pub fn parse_stored(s: &str) -> Option<DateTime<Local>> {
    let s = s.trim();
    let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M"))
        .ok()?;
    naive.and_local_timezone(Local).earliest()
}

/// A date and time (without seconds) in the system's own format, such as `20/12/2026 14:05` or `12/20/2026 2:05 PM`.
/// Falls back to `2026-12-20 14:05` where the system can't say.
pub fn local_datetime(dt: &DateTime<Local>) -> String {
    sys::datetime(dt).unwrap_or_else(|| dt.format("%Y-%m-%d %H:%M").to_string())
}

/// Same, for a time stored as text. Text that is not a stored time (such as "-") is returned as it is.
pub fn stored_datetime(s: &str) -> String {
    match parse_stored(s) {
        Some(dt) => local_datetime(&dt),
        None => s.to_string(),
    }
}

#[cfg(windows)]
mod sys {
    use chrono::{DateTime, Datelike, Local, Timelike};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};

    pub fn datetime(dt: &DateTime<Local>) -> Option<String> {
        let st = SYSTEMTIME {
            wYear: dt.year() as u16,
            wMonth: dt.month() as u16,
            wDayOfWeek: dt.weekday().num_days_from_sunday() as u16,
            wDay: dt.day() as u16,
            wHour: dt.hour() as u16,
            wMinute: dt.minute() as u16,
            wSecond: dt.second() as u16,
            wMilliseconds: 0,
        };
        let (mut date, mut time) = ([0u16; 80], [0u16; 80]);
        // A null locale name is LOCALE_NAME_USER_DEFAULT: the formats set in the user's Region settings
        let (d, t) = unsafe {
            (
                GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, Some(&st as *const SYSTEMTIME), PCWSTR::null(), Some(&mut date), PCWSTR::null()),
                GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&st as *const SYSTEMTIME), PCWSTR::null(), Some(&mut time)),
            )
        };
        if d <= 1 || t <= 1 {
            return None; // the count includes the closing zero
        }
        let (d, t) = (d as usize - 1, t as usize - 1);
        Some(format!("{} {}", String::from_utf16_lossy(&date[..d]), String::from_utf16_lossy(&time[..t])))
    }
}

#[cfg(all(unix, not(target_os = "android")))]
mod sys {
    use chrono::{DateTime, Datelike, Local, Timelike};
    use std::ffi::{CStr, CString};
    use std::os::raw::c_char;
    use std::sync::Once;

    static LOCALE: Once = Once::new();

    fn langinfo(item: libc::nl_item) -> String {
        unsafe {
            let p = libc::nl_langinfo(item);
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        }
    }

    /// The locale's time layout without the seconds: `%H:%M`, `%I:%M %p` and so on.
    fn short_time_format() -> String {
        let mut f = langinfo(libc::T_FMT).replace("%r", &langinfo(libc::T_FMT_AMPM)).replace("%T", "%H:%M:%S");
        for sep in [":", "."] {
            f = f.replace(&format!("{sep}%S"), ""); // a layout that has the seconds somewhere else keeps them
        }
        if f.trim().is_empty() { "%H:%M".to_string() } else { f }
    }

    pub fn datetime(dt: &DateTime<Local>) -> Option<String> {
        // Programs start in the "C" locale. Taking the user's (LANG / LC_TIME) for date and time layouts only
        // leaves numbers, text and everything else in the program as it was.
        LOCALE.call_once(|| unsafe {
            libc::setlocale(libc::LC_TIME, c"".as_ptr());
        });
        let format = CString::new(format!("%x {}", short_time_format())).ok()?;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = dt.year() - 1900;
        tm.tm_mon = dt.month0() as _;
        tm.tm_mday = dt.day() as _;
        tm.tm_hour = dt.hour() as _;
        tm.tm_min = dt.minute() as _;
        tm.tm_sec = dt.second() as _;
        tm.tm_wday = dt.weekday().num_days_from_sunday() as _;
        tm.tm_yday = dt.ordinal0() as _;
        tm.tm_isdst = -1;
        let mut buf = [0u8; 160];
        let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut c_char, buf.len(), format.as_ptr(), &tm) };
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).trim().to_string())
    }
}

#[cfg(not(any(windows, all(unix, not(target_os = "android")))))]
mod sys {
    use chrono::{DateTime, Local};

    pub fn datetime(_: &DateTime<Local>) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};

    #[test]
    fn stored_times_are_read_with_or_without_seconds() {
        let a = parse_stored("2026-12-20 08:41:07").unwrap();
        assert_eq!((a.year(), a.month(), a.day(), a.hour(), a.minute(), a.second()), (2026, 12, 20, 8, 41, 7));
        let b = parse_stored("2026-12-20 18:05").unwrap();
        assert_eq!((b.hour(), b.minute(), b.second()), (18, 5, 0));
        assert!(parse_stored("-").is_none());
        assert!(parse_stored("").is_none());
    }

    #[test]
    fn text_that_is_not_a_time_is_left_alone() {
        assert_eq!(stored_datetime("-"), "-");
        assert_eq!(stored_datetime("not copied yet"), "not copied yet");
    }

    #[test]
    fn a_time_is_written_in_some_system_format() {
        let dt = parse_stored("2026-12-20 08:41:07").unwrap();
        let out = local_datetime(&dt);
        // The exact layout depends on the machine's settings; the hour and minute are always there, the seconds are not
        assert!(out.contains("41"), "{out}");
        assert!(!out.contains("41:07"), "{out}");
        assert!(out.contains("26"), "{out}"); // the year, in 4 or 2 digits
    }
}

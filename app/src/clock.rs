//! The local date and time as the system keeps it: its time zone and its summer time rules,
//! kept current by the system's own updates. For the names of log files and recordings.
//! (No library: that is all the app asks of a clock, and the system answers it in one call.)

/// A moment on the local clock, to the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    /// Now.
    #[cfg(windows)]
    pub fn now() -> Self {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: GetLocalTime fills in the struct it is given; it cannot fail
        let t = unsafe {
            let mut t: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut t);
            t
        };
        Self {
            year: t.wYear,
            month: t.wMonth as u8,
            day: t.wDay as u8,
            hour: t.wHour as u8,
            minute: t.wMinute as u8,
            second: t.wSecond as u8,
        }
    }

    /// Now.
    #[cfg(unix)]
    pub fn now() -> Self {
        // SAFETY: the C library's thread-safe conversion, into a struct of our own; should it
        // fail (a time it cannot convert), the clock's own time (UTC) instead
        let tm = unsafe {
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&t, &mut tm).is_null() {
                libc::gmtime_r(&t, &mut tm);
            }
            tm
        };
        Self {
            year: (tm.tm_year + 1900) as u16,
            month: (tm.tm_mon + 1) as u8,
            day: tm.tm_mday as u8,
            hour: tm.tm_hour as u8,
            minute: tm.tm_min as u8,
            second: tm.tm_sec as u8,
        }
    }

    /// Now, with the milliseconds into the second (for the log's lines).
    #[cfg(windows)]
    pub fn now_ms() -> (Self, u16) {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        // SAFETY: as in `now`
        let t = unsafe {
            let mut t: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut t);
            t
        };
        let now = Self {
            year: t.wYear,
            month: t.wMonth as u8,
            day: t.wDay as u8,
            hour: t.wHour as u8,
            minute: t.wMinute as u8,
            second: t.wSecond as u8,
        };
        (now, t.wMilliseconds)
    }

    /// Now, with the milliseconds into the second (for the log's lines).
    #[cfg(unix)]
    pub fn now_ms() -> (Self, u16) {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_millis() as u16);
        (Self::now(), ms)
    }

    /// `2026-12-14`
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// `0903`: hours and minutes
    pub fn hhmm(&self) -> String {
        format!("{:02}{:02}", self.hour, self.minute)
    }

    /// `20261214-090327`: date and time in one word
    pub fn stamp(&self) -> String {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

#[cfg(test)]
mod tests {
    use super::LocalTime;

    #[test]
    fn the_names_have_their_digits() {
        let at = LocalTime {
            year: 2026,
            month: 1,
            day: 2,
            hour: 9,
            minute: 3,
            second: 7,
        };
        assert_eq!(
            (at.date(), at.hhmm(), at.stamp()),
            ("2026-01-02".into(), "0903".into(), "20260102-090307".into())
        );
    }

    #[test]
    fn now_is_a_time_that_exists() {
        let t = LocalTime::now();
        println!("now: {} {}:{:02}", t.date(), t.hhmm(), t.second);
        assert!(t.year >= 2026);
        assert!((1..=12).contains(&t.month) && (1..=31).contains(&t.day));
        assert!(t.hour < 24 && t.minute < 60 && t.second < 61);
    }
}

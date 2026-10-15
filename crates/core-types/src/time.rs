use std::{
    error::Error,
    fmt,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Time inputs outside the representable or documented range (CT4–CT6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeError {
    OffsetOutOfRange,
    CivilOutOfRange,
    Overflow,
}

impl fmt::Display for TimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OffsetOutOfRange => "timezone offset out of range",
            Self::CivilOutOfRange => "civil date out of range",
            Self::Overflow => "time overflow",
        })
    }
}

impl Error for TimeError {}

/// Local wall time with the timezone offset captured when it was read (R11).
/// Only local display, conflict names and trash retention may use this type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WallTime {
    unix_ms: i64,
    utc_offset_seconds: i32,
}

impl WallTime {
    /// Offsets must be strictly less than 24 hours in either direction.
    pub const fn new(unix_ms: i64, utc_offset_seconds: i32) -> Result<Self, TimeError> {
        if utc_offset_seconds <= -86_400 || utc_offset_seconds >= 86_400 {
            return Err(TimeError::OffsetOutOfRange);
        }
        Ok(Self {
            unix_ms,
            utc_offset_seconds,
        })
    }

    pub const fn unix_ms(self) -> i64 {
        self.unix_ms
    }
    pub const fn utc_offset_seconds(self) -> i32 {
        self.utc_offset_seconds
    }

    /// Gregorian local date, 1970–9999 inclusive (CT6). Milliseconds are floored.
    pub fn to_local_civil(self) -> Result<CivilDateTime, TimeError> {
        let local = i128::from(self.unix_ms) + i128::from(self.utc_offset_seconds) * 1000;
        if !(0..=253_402_300_799_999).contains(&local) {
            return Err(TimeError::CivilOutOfRange);
        }
        let seconds = (local / 1000) as u64;
        let days = seconds / 86_400;
        let (mut low, mut high) = (1970_u16, 10000_u16);
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            if days_before_year(middle) <= days {
                low = middle;
            } else {
                high = middle;
            }
        }
        let mut day = days - days_before_year(low);
        let mut month = 1;
        while day >= u64::from(days_in_month(low, month)) {
            day -= u64::from(days_in_month(low, month));
            month += 1;
        }
        CivilDateTime::new(
            low,
            month,
            day as u8 + 1,
            (seconds % 86_400 / 3600) as u8,
            (seconds % 3600 / 60) as u8,
            (seconds % 60) as u8,
        )
    }
}

/// Validated Gregorian local date (CT6), with no timezone or subsecond fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CivilDateTime {
    year: u16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

impl CivilDateTime {
    pub fn new(
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Result<Self, TimeError> {
        if !(1970..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || day == 0
            || day > days_in_month(year, month)
            || hour > 23
            || minute > 59
            || second > 59
        {
            return Err(TimeError::CivilOutOfRange);
        }
        Ok(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    pub const fn parts(self) -> (u16, u8, u8, u8, u8, u8) {
        (
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            self.second,
        )
    }

    /// Interpret this local date at an explicit offset; milliseconds are zero.
    pub fn to_wall(self, utc_offset_seconds: i32) -> Result<WallTime, TimeError> {
        let mut days = days_before_year(self.year) + u64::from(self.day - 1);
        for month in 1..self.month {
            days += u64::from(days_in_month(self.year, month));
        }
        let seconds = days * 86_400
            + u64::from(self.hour) * 3600
            + u64::from(self.minute) * 60
            + u64::from(self.second);
        WallTime::new(
            seconds as i64 * 1000 - i64::from(utc_offset_seconds) * 1000,
            utc_offset_seconds,
        )
    }
}

fn days_before_year(year: u16) -> u64 {
    let previous = u64::from(year) - 1;
    let leap_years = previous / 4 - previous / 100 + previous / 400;
    // There were 477 leap years through 1969 in the proleptic Gregorian calendar.
    365 * (previous - 1969) + leap_years - 477
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 31,
    }
}

/// Time reported by another device or Drive (R11). Never orders versions.
///
/// ```compile_fail
/// use cpfs_core_types::PeerWallTime;
/// let _ = PeerWallTime::new(1) > PeerWallTime::new(0);
/// ```
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct PeerWallTime {
    unix_ms: i64,
}

impl PeerWallTime {
    pub const fn new(unix_ms: i64) -> Self {
        Self { unix_ms }
    }
    /// Approximate snapshot age for UI only (D16); a peer ahead of us returns None.
    pub fn approx_age(self, now: WallTime) -> Option<Duration> {
        let millis = i128::from(now.unix_ms) - i128::from(self.unix_ms);
        u64::try_from(millis).map(Duration::from_millis).ok()
    }
}

impl fmt::Display for PeerWallTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match WallTime::new(self.unix_ms, 0).and_then(WallTime::to_local_civil) {
            Ok(civil) => {
                let (year, month, day, hour, minute, second) = civil.parts();
                let millis = self.unix_ms.rem_euclid(1000);
                write!(
                    f,
                    "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
                )
            }
            Err(_) => f.write_str("[peer time outside 1970–9999]"),
        }
    }
}

impl fmt::Debug for PeerWallTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Elapsed monotonic time since this process's clock origin (CT4).
/// Compare only values from the same clock; never serialize or persist them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct MonoTime(Duration);

impl MonoTime {
    pub const fn from_elapsed(elapsed: Duration) -> Self {
        Self(elapsed)
    }
    pub const fn elapsed(self) -> Duration {
        self.0
    }
    pub fn since(self, earlier: Self) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }
    pub fn checked_add(self, duration: Duration) -> Option<Self> {
        self.0.checked_add(duration).map(Self)
    }
}

/// Injected clock boundary. Wall clock failures must be handled by the caller.
pub trait Clock: Send + Sync {
    fn wall(&self) -> Result<WallTime, TimeError>;
    fn mono(&self) -> MonoTime;
}

type OffsetProvider = dyn Fn(i64) -> Result<i32, TimeError> + Send + Sync;

/// The sole system clock reader. Platform code must supply a timezone provider.
pub struct SystemClock {
    origin: Instant,
    offset: Box<OffsetProvider>,
}

impl SystemClock {
    #[allow(clippy::disallowed_methods, reason = "SystemClock boundary (R11)")]
    pub fn new(offset: impl Fn(i64) -> Result<i32, TimeError> + Send + Sync + 'static) -> Self {
        Self {
            origin: Instant::now(),
            offset: Box::new(offset),
        }
    }
}

impl Clock for SystemClock {
    #[allow(clippy::disallowed_methods, reason = "SystemClock boundary (R11)")]
    fn wall(&self) -> Result<WallTime, TimeError> {
        let millis = unix_millis(SystemTime::now())?;
        WallTime::new(millis, (self.offset)(millis)?)
    }

    fn mono(&self) -> MonoTime {
        MonoTime(self.origin.elapsed())
    }
}

// std 1.99 duration_since returns a negative delta as SystemTimeError.
// https://doc.rust-lang.org/1.99.0/std/time/struct.SystemTime.html#method.duration_since
fn unix_millis(time: SystemTime) -> Result<i64, TimeError> {
    let signed = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis() as i128,
        Err(error) => -(error.duration().as_nanos().div_ceil(1_000_000) as i128),
    };
    i64::try_from(signed).map_err(|_| TimeError::Overflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_is_explicit_and_bounded() {
        assert_eq!(WallTime::new(0, 86_400), Err(TimeError::OffsetOutOfRange));
        assert_eq!(WallTime::new(0, -86_400), Err(TimeError::OffsetOutOfRange));
        assert_eq!(WallTime::new(0, i32::MIN), Err(TimeError::OffsetOutOfRange));
        let wall = WallTime::new(-1, -25_200).unwrap();
        assert_eq!(wall.unix_ms(), -1);
        assert_eq!(wall.utc_offset_seconds(), -25_200);
    }

    #[test]
    fn peer_age_handles_both_i64_extremes() {
        let now = WallTime::new(i64::MAX, 0).unwrap();
        let oldest = PeerWallTime::new(i64::MIN);
        assert_eq!(
            oldest.approx_age(now),
            Some(Duration::from_millis(u64::MAX))
        );
        assert_eq!(oldest.to_string(), "[peer time outside 1970–9999]");
        assert_eq!(
            PeerWallTime::new(i64::MAX).approx_age(WallTime::new(0, 0).unwrap()),
            None
        );
        assert_eq!(
            PeerWallTime::new(0).approx_age(WallTime::new(0, 0).unwrap()),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn peer_display_exposes_presentation_without_numeric_accessors() {
        let time = PeerWallTime::new(123);
        assert_eq!(time.to_string(), "1970-01-01T00:00:00.123Z");
        assert_eq!(format!("{time:?}"), time.to_string());
        assert_eq!(
            PeerWallTime::new(i64::MAX).to_string(),
            "[peer time outside 1970–9999]"
        );
    }

    #[test]
    fn monotonic_arithmetic_is_checked() {
        let start = MonoTime::from_elapsed(Duration::from_secs(4));
        let end = start.checked_add(Duration::from_secs(3)).unwrap();
        assert_eq!(end.since(start), Some(Duration::from_secs(3)));
        assert_eq!(start.since(end), None);
        assert_eq!(end.elapsed(), Duration::from_secs(7));
        assert_eq!(
            MonoTime::from_elapsed(Duration::MAX).checked_add(Duration::from_nanos(1)),
            None
        );
    }

    #[test]
    fn system_clock_uses_supplied_timezone_and_monotonic_origin() {
        let clock = SystemClock::new(|_| Ok(25_200));
        let before = clock.mono();
        assert_eq!(clock.wall().unwrap().utc_offset_seconds(), 25_200);
        assert!(clock.mono() >= before);
        assert_eq!(
            SystemClock::new(|_| Err(TimeError::OffsetOutOfRange)).wall(),
            Err(TimeError::OffsetOutOfRange)
        );
    }

    #[test]
    fn system_conversion_floors_before_epoch() {
        assert_eq!(unix_millis(UNIX_EPOCH), Ok(0));
        assert_eq!(unix_millis(UNIX_EPOCH - Duration::from_nanos(1)), Ok(-1));
        assert_eq!(unix_millis(UNIX_EPOCH - Duration::from_millis(1)), Ok(-1));
        assert_eq!(unix_millis(UNIX_EPOCH + Duration::from_millis(1)), Ok(1));
    }

    #[test]
    fn clock_types_are_send_sync() {
        fn check<T: Send + Sync>() {}
        check::<WallTime>();
        check::<PeerWallTime>();
        check::<MonoTime>();
        check::<SystemClock>();
        check::<TimeError>();
    }
}

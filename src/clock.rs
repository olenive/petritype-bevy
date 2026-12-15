//! The wall clock, read one way on every target.
//!
//! A record and an event log note the time of day they began, and the HTTP
//! transport mixes it into its client id. On the desktop that is
//! [`SystemTime::now`]. In a browser the standard library has no clock and
//! panics when asked, so with the `browser` feature on `wasm32` the time is
//! JavaScript's `Date.now()`, the milliseconds since the Unix epoch, as a
//! [`SystemTime`] like any other. A `wasm32` build without the feature reads
//! the standard library's clock, and is not a build for a page.

use std::time::SystemTime;

/// The time of day now, by the wall clock.
#[cfg(not(all(target_arch = "wasm32", feature = "browser")))]
pub(crate) fn now() -> SystemTime {
    SystemTime::now()
}

/// The time of day now, by the wall clock: `Date.now()`, in whole
/// milliseconds.
#[cfg(all(target_arch = "wasm32", feature = "browser"))]
pub(crate) fn now() -> SystemTime {
    use std::time::{Duration, UNIX_EPOCH};

    // Milliseconds since 1970, which a page's clock is past; a fraction is
    // dropped.
    let millis = js_sys::Date::now().max(0.0) as u64;
    UNIX_EPOCH + Duration::from_millis(millis)
}

/// The wall-clock time the library stamps a launch with.
pub(crate) type LaunchTime = petritype::SystemTime;

/// A time as the protocol writes it, in UTC (`2026-12-08T10:00:00.000Z`,
/// or `+00:00` for the `Z`, any number of digits of a fraction or none),
/// as the library's time; `None` for anything else, or a time before the
/// Unix epoch.
pub(crate) fn parse(text: &str) -> Option<LaunchTime> {
    let text = text
        .strip_suffix('Z')
        .or_else(|| text.strip_suffix("+00:00"))?;
    let (date, time) = text.split_once('T')?;
    let mut date = date.splitn(3, '-');
    let year: u64 = whole(date.next()?, 4)?;
    let month: u64 = whole(date.next()?, 2)?;
    let day: u64 = whole(date.next()?, 2)?;
    let (clock, fraction) = match time.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (time, None),
    };
    let mut clock = clock.splitn(3, ':');
    let hour: u64 = whole(clock.next()?, 2)?;
    let minute: u64 = whole(clock.next()?, 2)?;
    let second: u64 = whole(clock.next()?, 2)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    // A leap second reads as the next second's start.
    if second > 60 {
        return None;
    }
    let nanos = match fraction {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            let kept = &digits[..digits.len().min(9)];
            kept.parse::<u32>().ok()? * 10u32.pow(9 - kept.len() as u32)
        }
        Some(_) => return None,
        None => 0,
    };
    let days = days_from_civil(year, month, day)?;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(LaunchTime::UNIX_EPOCH + std::time::Duration::new(seconds, nanos))
}

/// The time of day now, by the wall clock, as the library's time.
pub(crate) fn launch_now() -> LaunchTime {
    LaunchTime::UNIX_EPOCH
        + now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
}

/// The time from `then` to `now`; zero where `now` is the earlier, as a
/// clock set back would give.
pub(crate) fn between(then: LaunchTime, now: LaunchTime) -> std::time::Duration {
    now.duration_since(then).unwrap_or_default()
}

/// A net's clock as the viewer holds it: the reading it was told, the
/// viewer's own time then, the rate of a simulated clock, and the earliest
/// instant anything is due in the net's tree. A net in process is asked
/// afresh each time; a net over the wire tells it in its state and its
/// `clock` notifications, and between them the viewer carries the reading
/// forward by its own time at the rate told, the real clock's at its own
/// rate. Every net inside goes by its tree's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NetClock {
    /// The rate of a simulated clock; `None` for the real clock.
    pub(crate) rate: Option<f64>,
    /// The reading told.
    pub(crate) told: LaunchTime,
    /// The viewer's own time when it was told.
    pub(crate) at: SystemTime,
    /// The earliest instant anything is due in the tree, which may be the
    /// reading or before it; `None` when nothing is.
    pub(crate) next_due: Option<LaunchTime>,
}

impl NetClock {
    /// The clock of a net in process, read at `now`, the viewer's own
    /// time: the library's reading, rate and next due instant.
    pub(crate) fn of_net(net: &petritype::Net, now: SystemTime) -> NetClock {
        NetClock {
            rate: net.clock_rate(),
            told: net.now(),
            at: now,
            next_due: net.next_due(),
        }
    }

    /// The reading at `now`, the viewer's own time: the reading told,
    /// carried forward by the time since at the clock's rate; the reading
    /// told on a clock that stands still, or before it was told.
    pub(crate) fn reading(&self, now: SystemTime) -> LaunchTime {
        let rate = self.rate.unwrap_or(1.0);
        let passed = now.duration_since(self.at).unwrap_or_default();
        if rate == 0.0 || passed.is_zero() {
            return self.told;
        }
        std::time::Duration::try_from_secs_f64(passed.as_secs_f64() * rate)
            .ok()
            .and_then(|moved| self.told.checked_add(moved))
            .unwrap_or(self.told)
    }

    /// Whether the clock is simulated: one a holder moves and gives a rate.
    pub(crate) fn is_simulated(&self) -> bool {
        self.rate.is_some()
    }

    /// Whether the clock stands still: simulated, at rate 0.
    pub(crate) fn stands_still(&self) -> bool {
        self.rate == Some(0.0)
    }

    /// How long, by the viewer's own time from `now`, until the reading
    /// reaches `instant`: zero once it has; `None` on a clock that stands
    /// still, which reaches it only when moved.
    pub(crate) fn until(
        &self,
        instant: LaunchTime,
        now: SystemTime,
    ) -> Option<std::time::Duration> {
        let rate = self.rate.unwrap_or(1.0);
        let left = instant
            .duration_since(self.reading(now))
            .unwrap_or_default();
        if left.is_zero() {
            return Some(left);
        }
        (rate > 0.0)
            .then(|| std::time::Duration::try_from_secs_f64(left.as_secs_f64() / rate).ok())
            .flatten()
    }
}

/// An instant of a net as the viewer writes it: its time of day in UTC,
/// `06:10`, with its seconds where it is not on a whole minute, `06:10:05`,
/// and its milliseconds where it is not on a whole second, `06:10:05.250`;
/// with its date before it, `2026-12-13 06:30`, where that is not the date
/// of `reading`, the net's clock's reading.
pub(crate) fn instant_words(instant: LaunchTime, reading: LaunchTime) -> String {
    let since = |time: LaunchTime| {
        time.duration_since(LaunchTime::UNIX_EPOCH)
            .unwrap_or_default()
    };
    let at = since(instant);
    let seconds = at.as_secs();
    let millis = at.subsec_millis();
    let day = seconds / 86_400;
    let (hour, minute, second) = (seconds / 3_600 % 24, seconds / 60 % 60, seconds % 60);
    let mut words = String::new();
    if day != since(reading).as_secs() / 86_400 {
        let (year, month, date) = civil_from_days(day);
        words.push_str(&format!("{year:04}-{month:02}-{date:02} "));
    }
    words.push_str(&format!("{hour:02}:{minute:02}"));
    if second != 0 || millis != 0 {
        words.push_str(&format!(":{second:02}"));
    }
    if millis != 0 {
        words.push_str(&format!(".{millis:03}"));
    }
    words
}

/// `due 06:30`: when something is due, as the viewer says it against
/// `reading`, the net's clock's reading ([`instant_words`]).
pub(crate) fn due_words(due: LaunchTime, reading: LaunchTime) -> String {
    format!("due {}", instant_words(due, reading))
}

/// `digits`, exactly `width` decimal digits, as a number.
fn whole(digits: &str, width: usize) -> Option<u64> {
    (digits.len() == width && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// The proleptic Gregorian date `days` after 1970-01-01, as year, month
/// and day: Howard Hinnant's `civil_from_days`, the inverse of
/// [`days_from_civil`].
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// The days from 1970-01-01 to the proleptic Gregorian date given, `None`
/// before it: Howard Hinnant's `days_from_civil`, its years counted from
/// 1 March so that the leap day ends one.
fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    let year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = year / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe).checked_sub(719_468)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A time as both runners write it reads as the moment it names, with
    /// or without a fraction and with either way of saying UTC; anything
    /// else is no time.
    #[test]
    fn a_protocol_time_reads_as_the_moment_it_names() {
        let at = |text: &str| {
            parse(text).map(|time| time.duration_since(LaunchTime::UNIX_EPOCH).unwrap())
        };
        assert_eq!(at("1970-01-01T00:00:00Z"), Some(Duration::ZERO));
        assert_eq!(
            at("2026-12-08T10:00:00.413Z"),
            Some(Duration::from_millis(1_796_724_000_413))
        );
        assert_eq!(
            at("2024-02-29T23:59:59.5+00:00"),
            Some(Duration::from_millis(1_709_251_199_500))
        );
        for wrong in [
            "2026-12-08 10:00:00Z",
            "2026-12-08T10:00:00",
            "2026-13-08T10:00:00Z",
            "2026-12-08T10:00:00.Z",
            "1969-12-31T23:59:59Z",
            "<launched_at>",
        ] {
            assert_eq!(at(wrong), None, "{wrong}");
        }
    }
}

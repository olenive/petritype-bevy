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
    if civil_from_days(days) != (year, month, day) {
        return None;
    }
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    LaunchTime::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
}

/// The time of day now, by the wall clock, as the library's time.
pub(crate) fn launch_now() -> LaunchTime {
    as_launch(now())
}

/// A time by the wall clock as the library's time.
pub(crate) fn as_launch(time: SystemTime) -> LaunchTime {
    LaunchTime::UNIX_EPOCH
        + time
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
}

/// A time as the protocol writes it, in UTC to the millisecond,
/// `2026-12-08T10:00:00.000Z`: what [`parse`] reads.
pub(crate) fn written(time: LaunchTime) -> String {
    let since = time
        .duration_since(LaunchTime::UNIX_EPOCH)
        .unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, date) = civil_from_days(seconds / 86_400);
    let (hour, minute, second) = (seconds / 3_600 % 24, seconds / 60 % 60, seconds % 60);
    format!(
        "{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        since.subsec_millis()
    )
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

/// The last instant a net's clock keeps, `9999-12-31T23:59:59.999Z`: the
/// same ceiling `petritype` holds every clock at.
const LAST_INSTANT_MILLIS: u64 = 253_402_300_799_999;

/// The last instant a net's clock keeps, as a [`LaunchTime`].
fn last_instant() -> LaunchTime {
    LaunchTime::UNIX_EPOCH + std::time::Duration::from_millis(LAST_INSTANT_MILLIS)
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
        if !rate.is_finite() || rate <= 0.0 || passed.is_zero() {
            return self.told;
        }
        let cap = last_instant().max(self.told);
        let moved = if rate == 1.0 {
            Some(passed)
        } else {
            std::time::Duration::try_from_secs_f64(passed.as_secs_f64() * rate).ok()
        };
        moved
            .and_then(|moved| self.told.checked_add(moved))
            .map_or(cap, |time| time.min(cap))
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
        if !rate.is_finite() || rate <= 0.0 {
            return None;
        }
        if rate == 1.0 {
            return Some(left);
        }
        std::time::Duration::try_from_secs_f64(left.as_secs_f64() / rate).ok()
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

    use proptest::prelude::*;

    use super::*;

    /// The last day index `days_from_civil` gives for four-digit years:
    /// `9999-12-31`.
    const MAX_DAYS: u64 = 2_932_896;

    fn is_leap_year(year: u64) -> bool {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    }

    fn days_in_month(year: u64, month: u64) -> u64 {
        match month {
            2 if is_leap_year(year) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        }
    }

    fn valid_date_strategy() -> BoxedStrategy<(u64, u64, u64)> {
        let regular = (1970u64..=9999, 1u64..=12).prop_flat_map(|(year, month)| {
            let max_day = days_in_month(year, month);
            (Just(year), Just(month), 1u64..=max_day)
        });
        let leap_day = (1970u64..=9999)
            .prop_filter("leap year", |&y| is_leap_year(y))
            .prop_map(|year| (year, 2u64, 29u64));
        prop_oneof![
            8 => regular,
            2 => leap_day,
        ]
        .boxed()
    }

    fn clock_rate_strategy() -> BoxedStrategy<Option<f64>> {
        prop_oneof![
            2 => Just(None),
            2 => Just(Some(0.0)),
            1 => Just(Some(-0.0)),
            2 => Just(Some(1.0)),
            4 => (0.001_f64..=10_000.0).prop_map(Some),
            2 => prop::sample::select(vec![1e-12, 1e-6, 1e9, 1e15, 1e100, f64::MAX]).prop_map(Some),
            2 => prop::sample::select(vec![-1.0, -1e10, f64::NAN, f64::INFINITY, f64::NEG_INFINITY])
                .prop_map(Some),
        ]
        .boxed()
    }

    fn date_like_string_strategy() -> BoxedStrategy<String> {
        let alphabet: Vec<char> = "0123456789-:T.Z+ ".chars().collect();
        prop::collection::vec(prop::sample::select(alphabet), 0..=40)
            .prop_map(|chars| chars.into_iter().collect())
            .boxed()
    }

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
            "2026-02-29T00:00:00Z",
            "2026-02-31T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "1969-12-31T23:59:59Z",
            "<launched_at>",
        ] {
            assert_eq!(at(wrong), None, "{wrong}");
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn civil_from_days_and_days_from_civil_bijection(
            days in 0u64..=MAX_DAYS,
            (year, month, day) in valid_date_strategy(),
        ) {
            let (cy, cm, cd) = civil_from_days(days);
            prop_assert!((1970..=9999).contains(&cy));
            prop_assert!((1..=12).contains(&cm));
            let month_max = days_in_month(cy, cm);
            prop_assert!((1..=month_max).contains(&cd));
            prop_assert_eq!(days_from_civil(cy, cm, cd), Some(days));

            let computed = days_from_civil(year, month, day);
            prop_assert!(computed.is_some());
            let computed = computed.unwrap();
            prop_assert!(computed <= MAX_DAYS);
            prop_assert_eq!(civil_from_days(computed), (year, month, day));
        }

        #[test]
        fn civil_from_days_is_strictly_increasing(
            d1 in 0u64..MAX_DAYS,
            step in 1u64..=100_000,
        ) {
            let d2 = d1.saturating_add(step).min(MAX_DAYS);
            if d1 < d2 {
                prop_assert!(civil_from_days(d1) < civil_from_days(d2));
            }
        }

        #[test]
        fn parse_round_trips_valid_iso_timestamps(
            (year, month, day) in valid_date_strategy(),
            hour in 0u64..=23,
            minute in 0u64..=59,
            second in 0u64..=60,
            frac in prop::collection::vec(0u8..=9, 0..=12),
            use_z in any::<bool>(),
        ) {
            let suffix = if use_z { "Z" } else { "+00:00" };
            let frac_str: String = frac.iter().map(|d| char::from(b'0' + *d)).collect();
            let base =
                format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}");
            let text = if frac_str.is_empty() {
                format!("{base}{suffix}")
            } else {
                format!("{base}.{frac_str}{suffix}")
            };
            let days = days_from_civil(year, month, day).unwrap();
            let expected_secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
            let expected_nanos = if frac.is_empty() {
                0u32
            } else {
                let kept_len = frac.len().min(9);
                let mut value = 0u32;
                for &digit in &frac[..kept_len] {
                    value = value * 10 + u32::from(digit);
                }
                value * 10u32.pow(9 - kept_len as u32)
            };
            let expected = LaunchTime::UNIX_EPOCH + Duration::new(expected_secs, expected_nanos);
            prop_assert_eq!(parse(&text), Some(expected));
        }

        #[test]
        fn parse_rejects_impossible_calendar_dates(
            year in 1970u64..=9999,
            month in 1u64..=12,
            extra in 1u64..=3,
            hour in 0u64..=23,
            minute in 0u64..=59,
            second in 0u64..=59,
            use_z in any::<bool>(),
        ) {
            let day = days_in_month(year, month) + extra;
            let suffix = if use_z { "Z" } else { "+00:00" };
            let text =
                format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{suffix}");
            prop_assert_eq!(parse(&text), None);
        }

        #[test]
        fn parse_rejects_feb_29_on_non_leap_years(
            year in (1970u64..=9999).prop_filter("non-leap year", |&y| !is_leap_year(y)),
            use_z in any::<bool>(),
        ) {
            let suffix = if use_z { "Z" } else { "+00:00" };
            let text = format!("{year:04}-02-29T12:00:00{suffix}");
            prop_assert_eq!(parse(&text), None);
        }

        #[test]
        fn parse_never_panics_on_arbitrary_or_date_like_strings(
            arbitrary in any::<String>(),
            date_like in date_like_string_strategy(),
        ) {
            for candidate in [&arbitrary, &date_like] {
                if let Some(instant) = parse(candidate) {
                    prop_assert!(instant >= LaunchTime::UNIX_EPOCH);
                }
            }
        }

        #[test]
        fn net_clock_reading_is_monotonic_and_never_below_told(
            told_secs in 0u64..=300_000_000_000,
            at_secs in 0u64..=10_000_000_000,
            now1_secs in 0u64..=20_000_000_000,
            now1_nanos in 0u32..1_000_000_000,
            delta_secs in 0u64..=20_000_000_000,
            delta_nanos in 0u32..1_000_000_000,
            rate in clock_rate_strategy(),
        ) {
            let clock = NetClock {
                rate,
                told: LaunchTime::UNIX_EPOCH + Duration::from_secs(told_secs),
                at: SystemTime::UNIX_EPOCH + Duration::from_secs(at_secs),
                next_due: None,
            };
            let now1 = SystemTime::UNIX_EPOCH + Duration::new(now1_secs, now1_nanos);
            let now2 = now1 + Duration::new(delta_secs, delta_nanos);
            let r1 = clock.reading(now1);
            let r2 = clock.reading(now2);
            prop_assert!(r1 >= clock.told);
            prop_assert!(r2 >= clock.told);
            prop_assert!(r1 <= r2);
            if clock.stands_still() {
                prop_assert_eq!(r1, clock.told);
                prop_assert_eq!(r2, clock.told);
            }
            if let Some(r) = rate
                && (!r.is_finite() || r <= 0.0)
            {
                prop_assert_eq!(r1, clock.told);
                prop_assert_eq!(r2, clock.told);
            }
        }

        #[test]
        fn net_clock_until_matches_reading_and_standing_still(
            told_secs in 0u64..=4_000_000_000,
            at_secs in 0u64..=4_000_000_000,
            passed_ms in 0u64..=10_000_000,
            ahead_ms in 0u64..=10_000_000,
            rate in prop_oneof![
                2 => Just(None),
                2 => Just(Some(1.0)),
                6 => (0.01_f64..=10_000.0).prop_map(Some),
            ],
        ) {
            let clock = NetClock {
                rate,
                told: LaunchTime::UNIX_EPOCH + Duration::from_secs(told_secs),
                at: SystemTime::UNIX_EPOCH + Duration::from_secs(at_secs),
                next_due: None,
            };
            let now = clock.at + Duration::from_millis(passed_ms);
            let current = clock.reading(now);
            let target = current + Duration::from_millis(ahead_ms);
            let wait = clock.until(target, now);
            prop_assert!(wait.is_some());
            let wait = wait.unwrap();
            if ahead_ms == 0 {
                prop_assert_eq!(wait, Duration::ZERO);
            }
            let arrived = clock.reading(now + wait);
            let error = arrived
                .duration_since(target)
                .or_else(|_| target.duration_since(arrived))
                .unwrap();
            if rate.is_none() || rate == Some(1.0) {
                prop_assert_eq!(error, Duration::ZERO);
            } else {
                prop_assert!(error <= Duration::from_millis(1));
            }

            // An instant at or before the current reading needs zero wait.
            let earlier = current
                .checked_sub(Duration::from_millis(ahead_ms))
                .unwrap_or(LaunchTime::UNIX_EPOCH);
            prop_assert_eq!(clock.until(earlier, now), Some(Duration::ZERO));

            // Standing still reaches instants <= told immediately, and later ones never.
            let still = NetClock {
                rate: Some(0.0),
                ..clock
            };
            prop_assert!(still.stands_still());
            prop_assert_eq!(still.reading(now), still.told);
            prop_assert_eq!(still.until(still.told, now), Some(Duration::ZERO));
            if ahead_ms > 0 {
                let after_told = still.told + Duration::from_millis(ahead_ms);
                prop_assert_eq!(still.until(after_told, now), None);
            }
        }

        #[test]
        fn between_and_instant_words_properties(
            a_ms in 0u64..=LAST_INSTANT_MILLIS,
            b_ms in 0u64..=LAST_INSTANT_MILLIS,
            extra_nanos in 0u32..1_000_000,
        ) {
            let a_whole = LaunchTime::UNIX_EPOCH + Duration::from_millis(a_ms);
            let a = a_whole + Duration::from_nanos(u64::from(extra_nanos));
            let b = LaunchTime::UNIX_EPOCH + Duration::from_millis(b_ms);

            prop_assert_eq!(between(a, a), Duration::ZERO);
            if b <= a {
                prop_assert_eq!(between(a, b), Duration::ZERO);
            } else {
                prop_assert_eq!(a + between(a, b), b);
            }

            let same_day = (a_ms / 86_400_000) == (b_ms / 86_400_000);
            let words = instant_words(a, b);
            prop_assert_eq!(words.contains(' '), !same_day);
            prop_assert_eq!(due_words(a, b), format!("due {words}"));

            let (date_part, time_part) = if same_day {
                let (year, month, day) = civil_from_days(a_ms / 86_400_000);
                (format!("{year:04}-{month:02}-{day:02}"), words.as_str())
            } else {
                let (date, time) = words.split_once(' ').unwrap();
                (date.to_string(), time)
            };
            let iso = if time_part.len() == 5 {
                format!("{date_part}T{time_part}:00Z")
            } else {
                format!("{date_part}T{time_part}Z")
            };
            prop_assert_eq!(parse(&iso), Some(a_whole));
        }
    }
}

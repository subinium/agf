//! Clock and timestamp helpers backed by `jiff`.
//!
//! The parsers accept exactly the text agf's earlier `chrono` calls accepted
//! (`DateTime::parse_from_rfc3339` and the `parse_from_str` formats named
//! below), not jiff's broader ISO 8601 grammar, so a timestamp that used to be
//! skipped is still skipped instead of turning into some other time. jiff
//! checks the calendar fields and applies the offset. The tests pin each
//! accepted and rejected form with the value chrono produced.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};

/// The current time as Unix milliseconds.
pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

/// RFC 3339 text as Unix milliseconds: `2026-12-18T09:12:44.250Z`,
/// `2026-12-18T18:12:44+09:00`.
///
/// Date and time are separated by `T`, `t` or a space; the offset is `Z`, `z`
/// or `±HH:MM` within ±23:59. Fraction digits past nanoseconds are ignored and
/// a leap second (`:60`) counts as the next second.
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let field = |at: usize, len: usize| ascii_number(&bytes[at..at + len]);
    let mut fields = Fields {
        year: field(0, 4)?,
        month: field(5, 2)?,
        day: field(8, 2)?,
        hour: field(11, 2)?,
        minute: field(14, 2)?,
        second: field(17, 2)?,
        nanosecond: 0,
    };
    // The first 19 bytes are ASCII, so this is a char boundary.
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        (fields.nanosecond, rest) = nanoseconds(fraction)?;
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ => match numeric_offset(rest, |rest| rest.strip_prefix(':'))? {
            (offset, "") => offset,
            _ => return None,
        },
    };
    fields.to_ms(offset)
}

/// `2026-09-18 05:31:00.884634923+00:00` (Python's `str(datetime)`) as Unix
/// milliseconds.
///
/// This is chrono's `%Y-%m-%d %H:%M:%S%.f%:z` (`%z` parses the same): fields
/// may have fewer digits and leading whitespace, and the offset is `±HH:MM`
/// or `±HHMM` within ±23:59, optionally after whitespace.
pub fn parse_offset_datetime_ms(text: &str) -> Option<i64> {
    let mut scan = Scanner(text);
    let fields = scan.date_time(false)?;
    scan.skip_whitespace();
    let (offset, rest) = numeric_offset(scan.0, |rest| {
        Some(rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace()))
    })?;
    if !rest.is_empty() {
        return None;
    }
    fields.to_ms(offset)
}

/// Offset-free `2026-12-18 09:12:44[.250]` (SQLite `datetime('now')`) or
/// `2026-12-18T09:12:44[.250]`, read as UTC.
///
/// The grammar of chrono's `%Y-%m-%d %H:%M:%S%.f` and `%Y-%m-%dT%H:%M:%S%.f`.
pub fn parse_naive_utc_ms(text: &str) -> Option<i64> {
    let mut scan = Scanner(text);
    let fields = scan.date_time(true)?;
    if !scan.0.is_empty() {
        return None;
    }
    fields.to_ms(0)
}

/// The local time zone: `TZ` if it names a usable zone, otherwise the
/// operating system's setting.
pub fn local_tz() -> TimeZone {
    TimeZone::try_system()
        // An unusable `TZ` makes jiff fall back to UTC; chrono used the
        // system zone instead, so keep showing that.
        .or_else(|_| TimeZone::try_system_with_tz_env(None))
        .unwrap_or(TimeZone::UTC)
}

/// `MM/DD` in `tz`, or `MM/DD/YY` when `ms` falls in a different year than
/// `now_ms` there. `None` if either is outside jiff's range (years ±9999).
pub fn short_date(ms: i64, now_ms: i64, tz: &TimeZone) -> Option<String> {
    let date = tz.to_datetime(Timestamp::from_millisecond(ms).ok()?).date();
    let this_year = tz
        .to_datetime(Timestamp::from_millisecond(now_ms).ok()?)
        .year();
    Some(if date.year() == this_year {
        format!("{:02}/{:02}", date.month(), date.day())
    } else {
        format!(
            "{:02}/{:02}/{:02}",
            date.month(),
            date.day(),
            date.year().rem_euclid(100)
        )
    })
}

/// Parsed civil fields, range-checked by jiff in [`Fields::to_ms`].
struct Fields {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    nanosecond: i32,
}

impl Fields {
    fn to_ms(&self, offset_seconds: i32) -> Option<i64> {
        // chrono kept second 60 as a leap second, one second after :59.
        let (second, leap_ms) = match self.second {
            60 => (59, 1_000),
            second => (second, 0),
        };
        let datetime = DateTime::new(
            i16::try_from(self.year).ok()?,
            i8::try_from(self.month).ok()?,
            i8::try_from(self.day).ok()?,
            i8::try_from(self.hour).ok()?,
            i8::try_from(self.minute).ok()?,
            i8::try_from(second).ok()?,
            self.nanosecond,
        )
        .ok()?;
        let instant = Offset::from_seconds(offset_seconds)
            .ok()?
            .to_timestamp(datetime)
            .ok()?;
        // Floor, like chrono, rather than jiff's truncation toward zero.
        let ms = i64::try_from(instant.as_nanosecond().div_euclid(1_000_000)).ok()?;
        Some(ms + leap_ms)
    }
}

/// chrono's `parse_from_str` field rules: whitespace may precede each number,
/// fields take 1–2 digits (years 1–4, or any number after a sign).
struct Scanner<'a>(&'a str);

impl Scanner<'_> {
    /// `%Y-%m-%d %H:%M:%S%.f`, also with `T` in place of the space if `t_sep`.
    fn date_time(&mut self, t_sep: bool) -> Option<Fields> {
        let year = self.year()?;
        self.literal('-')?;
        let month = self.number(2)?;
        self.literal('-')?;
        let day = self.number(2)?;
        if !(t_sep && self.literal('T').is_some()) {
            self.skip_whitespace();
        }
        let hour = self.number(2)?;
        self.literal(':')?;
        let minute = self.number(2)?;
        self.literal(':')?;
        let second = self.number(2)?;
        let mut nanosecond = 0;
        if let Some(fraction) = self.0.strip_prefix('.') {
            (nanosecond, self.0) = nanoseconds(fraction)?;
        }
        Some(Fields {
            year,
            month,
            day,
            hour,
            minute,
            second,
            nanosecond,
        })
    }

    fn year(&mut self) -> Option<i64> {
        self.skip_whitespace();
        if let Some(rest) = self.0.strip_prefix('-') {
            self.0 = rest;
            self.digits(usize::MAX).map(|year| -year)
        } else if let Some(rest) = self.0.strip_prefix('+') {
            self.0 = rest;
            self.digits(usize::MAX)
        } else {
            self.digits(4)
        }
    }

    fn number(&mut self, max_digits: usize) -> Option<i64> {
        self.skip_whitespace();
        self.digits(max_digits)
    }

    /// One to `max` ASCII digits.
    fn digits(&mut self, max: usize) -> Option<i64> {
        let len = self
            .0
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_digit)
            .count();
        let value = ascii_number(&self.0.as_bytes()[..len])?;
        self.0 = &self.0[len..];
        Some(value)
    }

    fn literal(&mut self, expected: char) -> Option<()> {
        self.0 = self.0.strip_prefix(expected)?;
        Some(())
    }

    fn skip_whitespace(&mut self) {
        self.0 = self.0.trim_start();
    }
}

/// A non-empty run of ASCII digits as a number.
fn ascii_number(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }
    bytes.iter().try_fold(0i64, |value, &byte| {
        let digit = byte.is_ascii_digit().then(|| i64::from(byte - b'0'))?;
        value.checked_mul(10)?.checked_add(digit)
    })
}

/// Fraction digits after the `.`: at least one, the first nine as
/// nanoseconds, any further digits skipped.
fn nanoseconds(text: &str) -> Option<(i32, &str)> {
    let len = text.bytes().take_while(u8::is_ascii_digit).count();
    let kept = len.min(9);
    let value = ascii_number(&text.as_bytes()[..kept])?;
    let scale = 10i64.pow(9 - kept as u32);
    Some((i32::try_from(value * scale).ok()?, &text[len..]))
}

/// `+HH<sep>MM`, `-…` or `−…` (U+2212) below ±24:00, with `separator`
/// consuming what lies between hours and minutes. Returns the offset in
/// seconds and the rest of the text.
fn numeric_offset(text: &str, separator: impl Fn(&str) -> Option<&str>) -> Option<(i32, &str)> {
    let (negative, rest) = match text.strip_prefix('+') {
        Some(rest) => (false, rest),
        None => (true, text.strip_prefix(['-', '\u{2212}'])?),
    };
    let two_digits = |text: &str, max_tens: u8| match text.as_bytes() {
        [tens @ b'0'..=b'9', ones @ b'0'..=b'9', ..] if *tens <= max_tens => {
            Some(i32::from(tens - b'0') * 10 + i32::from(ones - b'0'))
        }
        _ => None,
    };
    let hours = two_digits(rest, b'9')?;
    let rest = separator(&rest[2..])?;
    let minutes = two_digits(rest, b'5')?;
    let seconds = hours * 3600 + minutes * 60;
    if seconds >= 86_400 {
        return None;
    }
    Some((if negative { -seconds } else { seconds }, &rest[2..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(text, parse_rfc3339_ms, parse_offset_datetime_ms, parse_naive_utc_ms)`
    type Row = (&'static str, Option<i64>, Option<i64>, Option<i64>);

    /// What chrono 0.4.46 returned for each text: `parse_from_rfc3339`,
    /// `parse_from_str` with `%Y-%m-%d %H:%M:%S%.f%:z` (and `%z`, which parsed
    /// the same), and `NaiveDateTime::parse_from_str` with
    /// `%Y-%m-%d %H:%M:%S%.f` or `%Y-%m-%dT%H:%M:%S%.f` read as UTC.
    #[rustfmt::skip]
    const CHRONO_RESULTS: &[Row] = &[
        // Forms agents and fixtures write; epoch numbers are store_util's job.
        ("2026-12-18T09:12:44Z", Some(1_797_585_164_000), None, None),
        ("2026-12-18T09:12:44.000Z", Some(1_797_585_164_000), None, None),
        ("2026-04-21T12:34:56.789Z", Some(1_776_774_896_789), None, None),
        ("2026-12-18T09:12:44+00:00", Some(1_797_585_164_000), None, None),
        ("2026-12-18T18:12:44+09:00", Some(1_797_585_164_000), None, None),
        ("2026-12-18T04:12:44-05:00", Some(1_797_585_164_000), None, None),
        ("2026-12-18T09:12:44.123456+00:00", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.123456789Z", Some(1_797_585_164_123), None, None),
        ("2026-09-18 05:31:00.884634923+00:00", Some(1_789_709_460_884), Some(1_789_709_460_884), None),
        ("2026-12-18 09:12:44+00:00", Some(1_797_585_164_000), Some(1_797_585_164_000), None),
        ("2026-12-18 09:12:44", None, None, Some(1_797_585_164_000)),
        ("2026-12-18T09:12:44", None, None, Some(1_797_585_164_000)),
        ("2026-12-18 09:12:44.250", None, None, Some(1_797_585_164_250)),
        ("2026-12-18T09:12:44.123456", None, None, Some(1_797_585_164_123)),
        ("1797585164", None, None, None),
        ("1797585164000", None, None, None),

        // Case and date/time separators.
        ("2026-12-18t09:12:44Z", Some(1_797_585_164_000), None, None),
        ("2026-12-18T09:12:44z", Some(1_797_585_164_000), None, None),
        ("2026-12-18t09:12:44z", Some(1_797_585_164_000), None, None),
        ("2026-12-18 09:12:44Z", Some(1_797_585_164_000), None, None),
        ("2026-12-18t09:12:44", None, None, None),
        ("2026-12-18_09:12:44Z", None, None, None),
        ("2026-12-1809:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18  09:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18\t09:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18\u{3000}09:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18T 09:12:44", None, None, Some(1_797_585_164_000)),
        ("2026-12-18 T09:12:44", None, None, None),

        // Offsets.
        ("2026-12-18T09:12:44+0900", None, None, None),
        ("2026-12-18T09:12:44+09", None, None, None),
        ("2026-12-18T09:12:44 +09:00", None, None, None),
        ("2026-12-18T09:12:44 Z", None, None, None),
        ("2026-12-18T09:12:44\u{2212}05:00", Some(1_797_603_164_000), None, None),
        ("2026-12-18T09:12:44-00:00", Some(1_797_585_164_000), None, None),
        ("2026-12-18T09:12:44+23:59", Some(1_797_498_824_000), None, None),
        ("2026-12-18T09:12:44-23:59", Some(1_797_671_504_000), None, None),
        ("2026-12-18T09:12:44+24:00", None, None, None),
        ("2026-12-18T09:12:44+09:60", None, None, None),
        ("2026-12-18T09:12:44+99:00", None, None, None),
        ("2026-12-18T09:12:44+09:00:00", None, None, None),
        ("2026-12-18T09:12:44UTC", None, None, None),
        ("2026-12-18T09:12:44Z[UTC]", None, None, None),
        ("2026-12-18T09:12:44+09:00[Asia/Seoul]", None, None, None),
        ("2026-12-18 09:12:44+0000", None, Some(1_797_585_164_000), None),
        ("2026-12-18 09:12:44 +00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18 09:12:44 +0000", None, Some(1_797_585_164_000), None),
        ("2026-12-18 09:12:44+09", None, None, None),
        ("2026-12-18 09:12:44+09 00", None, Some(1_797_552_764_000), None),
        ("2026-12-18 09:12:44+09::00", None, Some(1_797_552_764_000), None),
        ("2026-12-18 09:12:44\u{2212}05:00", Some(1_797_603_164_000), Some(1_797_603_164_000), None),
        ("2026-12-18 09:12:44+24:00", None, None, None),
        ("2026-12-18 09:12:44+00:00 UTC", None, None, None),
        ("2026-12-18 09:12:44.123456789 +0000 UTC", None, None, None),
        ("2026-12-18 09:12:44 UTC", None, None, None),

        // Missing offset or fields, other ISO 8601 shapes.
        ("2026-12-18T09:12:44.5", None, None, Some(1_797_585_164_500)),
        ("2026-12-18", None, None, None),
        ("2026-12-18T09:12Z", None, None, None),
        ("2026-12-18T09:12", None, None, None),
        ("2026-12-18 09:12", None, None, None),
        ("2026-12-18T09Z", None, None, None),
        ("20261218T091244Z", None, None, None),
        ("+002026-12-18T09:12:44Z", None, None, None),

        // Fractions of 0 to 15 digits.
        ("2026-12-18T09:12:44.Z", None, None, None),
        ("2026-12-18T09:12:44.1Z", Some(1_797_585_164_100), None, None),
        ("2026-12-18T09:12:44.12Z", Some(1_797_585_164_120), None, None),
        ("2026-12-18T09:12:44.123Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.1234Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.12345Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.123456Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.1234567Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.12345678Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.123456789Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.1234567891Z", Some(1_797_585_164_123), None, None),
        ("2026-12-18T09:12:44.999999999999999Z", Some(1_797_585_164_999), None, None),
        ("2026-12-18T09:12:44,5Z", None, None, None),
        ("2026-12-18 09:12:44.+00:00", None, None, None),
        ("2026-12-18 09:12:44.1234567891+00:00", Some(1_797_585_164_123), Some(1_797_585_164_123), None),
        ("2026-12-18 09:12:44.", None, None, None),
        ("2026-12-18 09:12:44.9999999999", None, None, Some(1_797_585_164_999)),

        // Leap seconds count as the next second.
        ("2026-12-31T23:59:60Z", Some(1_798_761_600_000), None, None),
        ("2026-12-31T23:59:60.5Z", Some(1_798_761_600_500), None, None),
        ("2026-06-30T12:34:60+09:00", Some(1_782_790_500_000), None, None),
        ("2026-12-31T23:59:61Z", None, None, None),
        ("2026-12-31 23:59:60+00:00", Some(1_798_761_600_000), Some(1_798_761_600_000), None),
        ("2026-12-31 23:59:60", None, None, Some(1_798_761_600_000)),
        ("2026-12-31T23:59:60.999999999Z", Some(1_798_761_600_999), None, None),

        // Calendar validity and range; fewer digits.
        ("2026-02-29T00:00:00Z", None, None, None),
        ("2028-02-29T00:00:00Z", Some(1_835_395_200_000), None, None),
        ("2026-13-01T00:00:00Z", None, None, None),
        ("2026-00-10T00:00:00Z", None, None, None),
        ("2026-12-32T00:00:00Z", None, None, None),
        ("2026-04-31T00:00:00Z", None, None, None),
        ("2026-12-18T24:00:00Z", None, None, None),
        ("2026-12-18T23:60:00Z", None, None, None),
        ("0000-01-01T00:00:00Z", Some(-62_167_219_200_000), None, None),
        ("0000-01-01T00:00:00+23:59", Some(-62_167_305_540_000), None, None),
        ("1969-12-31T23:59:59.9995Z", Some(-1), None, None),
        ("1970-01-01T00:00:00Z", Some(0), None, None),
        ("1999-12-31T23:59:59.999Z", Some(946_684_799_999), None, None),
        ("9999-12-30T22:00:00Z", Some(253_402_207_200_000), None, None),
        ("26-12-18 09:12:44+00:00", None, Some(-61_316_318_836_000), None),
        ("+2026-12-18 09:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("-0001-12-18 09:12:44+00:00", None, Some(-62_168_395_636_000), None),
        ("12026-12-18 09:12:44+00:00", None, None, None),
        ("-9999-01-02 02:00:00", None, None, Some(-377_705_023_200_000)),
        ("2026-1-8 9:2:4+00:00", None, Some(1_767_862_924_000), None),
        ("2026-1-8 9:2:4", None, None, Some(1_767_862_924_000)),
        ("2026- 12- 18 09: 12: 44", None, None, Some(1_797_585_164_000)),
        ("2026-12-18T9:12:44Z", None, None, None),
        ("2026-1-08T09:12:44Z", None, None, None),

        // Surrounding whitespace.
        (" 2026-12-18T09:12:44Z", None, None, None),
        ("2026-12-18T09:12:44Z ", None, None, None),
        ("2026-12-18T09:12:44Z\n", None, None, None),
        (" 2026-12-18 09:12:44+00:00", None, Some(1_797_585_164_000), None),
        ("2026-12-18 09:12:44+00:00 ", None, None, None),
        ("\u{a0}2026-12-18 09:12:44", None, None, Some(1_797_585_164_000)),

        // Non-ASCII digits.
        ("\u{ff12}\u{ff10}\u{ff12}\u{ff16}-12-18T09:12:44Z", None, None, None),
        ("2026-12-18T09:12:44.\u{ff15}Z", None, None, None),
        ("2026-12-18 09:12:\u{ff14}4", None, None, None),

        // Empty and garbage.
        ("", None, None, None),
        (" ", None, None, None),
        ("yesterday", None, None, None),
        ("null", None, None, None),
        ("0", None, None, None),
        ("-5", None, None, None),
        ("+1797585164", None, None, None),
        ("1797585164.5", None, None, None),
        ("2026", None, None, None),
        ("T", None, None, None),
        ("Z", None, None, None),
        ("2026-12-18T09:12:44ZZ", None, None, None),
        ("2026-12-18T09:12:44+", None, None, None),
        ("2026-12-18T09:12:44+0", None, None, None),
        ("2026-12-18T09:12:44+09:", None, None, None),
        ("2026-12-18T09:12:44+09:0", None, None, None),
        ("2026-12-18 09:12:44+", None, None, None),
        ("2026-12-18 09:12:44+09:", None, None, None),
        ("2026-12-18 09:12:44+09:0", None, None, None),
        ("\u{e9}026-12-18T09:12:44Z", None, None, None),
        ("2026-12-18T09:12:44\u{e9}", None, None, None),
        ("2026-12-18T09:12:44.\u{e9}", None, None, None),
        ("2026-12-18 09:12:44\u{e9}", None, None, None),
    ];

    /// Instants chrono parsed (to the value in the comment) that lie outside
    /// jiff's range of about years -9999..=9999. They are skipped now; agf
    /// discards timestamps later than now + 5 minutes anyway.
    const OUTSIDE_JIFF_RANGE: &[&str] = &[
        "9999-12-30T22:00:01Z",        // chrono rfc3339: 253_402_207_201_000
        "9999-12-31T23:59:59Z",        // chrono rfc3339: 253_402_300_799_000
        "9999-12-31T23:59:59-23:59",   // chrono rfc3339: 253_402_387_139_000
        "+12026-12-18 09:12:44+00:00", // chrono offset: 317_367_105_164_000
        "-9999-01-01 00:00:00",        // chrono naive: -377_705_116_800_000
    ];

    #[test]
    fn parsers_return_what_chrono_did() {
        for &(text, rfc3339, offset, naive) in CHRONO_RESULTS {
            assert_eq!(parse_rfc3339_ms(text), rfc3339, "rfc3339 {text:?}");
            assert_eq!(parse_offset_datetime_ms(text), offset, "offset {text:?}");
            assert_eq!(parse_naive_utc_ms(text), naive, "naive {text:?}");
        }
    }

    #[test]
    fn instants_outside_jiff_range_are_skipped() {
        for text in OUTSIDE_JIFF_RANGE {
            assert_eq!(parse_rfc3339_ms(text), None, "{text:?}");
            assert_eq!(parse_offset_datetime_ms(text), None, "{text:?}");
            assert_eq!(parse_naive_utc_ms(text), None, "{text:?}");
        }
    }

    /// Expected strings are what chrono's `Local` printed with `TZ` set to
    /// the same rule.
    #[test]
    fn short_date_matches_chrono_in_fixed_zones() {
        let now = 1_797_585_164_000; // 2026-12-18T09:12:44Z
        let instants = [
            1_797_585_164_000, // 2026-12-18T09:12:44Z
            1_798_731_000_000, // 2026-12-31T15:30:00Z
            1_798_772_400_000, // 2027-01-01T03:00:00Z
            1_772_944_200_000, // 2026-03-08T04:30:00Z, before US DST starts
            1_793_507_400_000, // 2026-11-01T04:30:00Z, before US DST ends
            946_684_800_000,   // 2000-01-01T00:00:00Z
        ];
        let zones = [
            (
                TimeZone::UTC,
                ["12/18", "12/31", "01/01/27", "03/08", "11/01", "01/01/00"],
            ),
            (
                TimeZone::posix("KST-9").unwrap(),
                [
                    "12/18", "01/01/27", "01/01/27", "03/08", "11/01", "01/01/00",
                ],
            ),
            (
                TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap(),
                ["12/18", "12/31", "12/31", "03/07", "11/01", "12/31/99"],
            ),
            (
                TimeZone::posix("<+1030>-10:30<+11>-11,M10.1.0,M4.1.0").unwrap(),
                [
                    "12/18", "01/01/27", "01/01/27", "03/08", "11/01", "01/01/00",
                ],
            ),
        ];
        for (tz, expected) in zones {
            for (ms, want) in instants.into_iter().zip(expected) {
                assert_eq!(
                    short_date(ms, now, &tz).as_deref(),
                    Some(want),
                    "{ms} in {tz:?}"
                );
            }
        }
        // chrono printed 12/31/99 for 9999-12-31T23:59:59Z; jiff ends just
        // before it, and the caller shows an empty date as for other failures.
        assert_eq!(short_date(253_402_300_799_000, now, &TimeZone::UTC), None);
        assert_eq!(short_date(now, i64::MAX, &TimeZone::UTC), None);
    }
}

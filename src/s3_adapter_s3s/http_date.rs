// SPDX-License-Identifier: BUSL-1.1

//! The date of `If-Modified-Since` and its three siblings, read as S3 reads
//! it: IMF-fixdate, RFC 850 and asctime. Any other text (ISO 8601, epoch
//! seconds, garbage) is ignored, as on S3. s3s reads only IMF-fixdate, and the
//! signature covers the field, so the adapter reads the raw header.

use s3s::dto::{Timestamp, TimestampFormat};

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The date in the first line of header `name`; `None` when it is absent or not a date.
pub(super) fn aws_http_date(headers: &axum::http::HeaderMap, name: &str) -> Option<Timestamp> {
    parse_aws_http_date(headers.get(name)?.to_str().ok()?.trim())
}

/// The `If-Modified-Since` and `If-Unmodified-Since` pair of one request.
pub(super) struct SinceDates {
    pub modified: Option<Timestamp>,
    pub unmodified: Option<Timestamp>,
}

impl SinceDates {
    pub(super) fn of(headers: &axum::http::HeaderMap, modified: &str, unmodified: &str) -> Self {
        Self {
            modified: aws_http_date(headers, modified),
            unmodified: aws_http_date(headers, unmodified),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.modified.is_none() && self.unmodified.is_none()
    }
}

pub(super) fn parse_aws_http_date(text: &str) -> Option<Timestamp> {
    let fixdate = if text.contains(',') && text.contains('-') {
        rfc850_to_fixdate(text)?
    } else if !text.contains(',') {
        asctime_to_fixdate(text)?
    } else {
        text.to_string()
    };
    Timestamp::parse(TimestampFormat::HttpDate, &fixdate).ok()
}

/// `Sunday, 06-Nov-94 08:49:37 GMT` → `Sun, 06 Nov 1994 08:49:37 GMT`.
/// A two-digit year of 70 or more is 19yy, else 20yy.
fn rfc850_to_fixdate(text: &str) -> Option<String> {
    let rest = text.strip_suffix(" GMT")?;
    let (weekday, rest) = rest.split_once(", ")?;
    let (date, time) = rest.split_once(' ')?;
    let mut parts = date.split('-');
    let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !WEEKDAYS.contains(&weekday) || year.len() != 2 {
        return None;
    }
    let year: u32 = year.parse().ok()?;
    let year = if year >= 70 { 1900 + year } else { 2000 + year };
    Some(format!(
        "{}, {day} {month} {year} {time} GMT",
        &weekday[..3]
    ))
}

/// `Sun Nov  6 08:49:37 1994` → `Sun, 06 Nov 1994 08:49:37 GMT`.
fn asctime_to_fixdate(text: &str) -> Option<String> {
    let mut fields = text.split_ascii_whitespace();
    let (weekday, month, day, time, year) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some() || !(1..=2).contains(&day.len()) {
        return None;
    }
    Some(format!("{weekday}, {day:0>2} {month} {year} {time} GMT"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(text: &str) -> Option<i64> {
        parse_aws_http_date(text).map(|t| {
            let mut out = Vec::new();
            t.format(TimestampFormat::EpochSeconds, &mut out).unwrap();
            String::from_utf8(out).unwrap().parse().unwrap()
        })
    }

    /// The three HTTP date forms name one instant; everything else is no date.
    #[test]
    fn the_three_http_date_forms_are_read_and_the_rest_is_ignored() {
        let want = Some(784_111_777);
        for ok in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "Sun Nov 06 08:49:37 1994",
        ] {
            assert_eq!(secs(ok), want, "{ok}");
        }
        assert_eq!(secs("Sat, 01 Jan 2000 00:00:00 GMT"), Some(946_684_800));
        assert_eq!(secs("Saturday, 01-Jan-00 00:00:00 GMT"), Some(946_684_800));
        assert_eq!(secs("Sat Jan  1 00:00:00 2000"), Some(946_684_800));
        for bad in [
            "",
            "garbage",
            "2000-01-01T00:00:00Z",
            "946684800",
            "Sunday, 06-Nov-1994 08:49:37 GMT",
            "Sun, 06-Nov-94 08:49:37 GMT",
            "Funday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 94",
            "Sun Nov  6 08:49:37 1994 GMT",
            "Sun Nov 6",
            "Sun Nov  6 25:49:37 1994",
        ] {
            assert_eq!(secs(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_the_first_line_of_a_header_counts() {
        let mut h = axum::http::HeaderMap::new();
        h.append("if-modified-since", "garbage".parse().unwrap());
        h.append(
            "if-modified-since",
            "Sat Jan  1 00:00:00 2000".parse().unwrap(),
        );
        assert!(aws_http_date(&h, "if-modified-since").is_none());
        assert!(
            SinceDates::of(&h, "if-modified-since", "if-unmodified-since")
                .unmodified
                .is_none()
        );
    }
}

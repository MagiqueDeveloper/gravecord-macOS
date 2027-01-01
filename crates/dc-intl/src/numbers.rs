//! Numbers as `Intl.NumberFormat` writes them: prices (module 465323 `$g`), percentages (module 118751 `l9`), grouped and
//! compact numbers (`toLocaleString`, module 108089). The digits come from ICU4X, the rest from `number_tables`.

use crate::locale_data::{decimal_of, formatters};
use crate::number_tables::{
    SYMBOLS, compact_units, duration_joins, duration_units, own_symbols,
};
use fixed_decimal::{Decimal, SignedRoundingMode, UnsignedRoundingMode};

const NBSP: char = '\u{a0}';

/// Rounded half away from zero to at most `max` fraction digits, and at least `min` of them written.
fn rounded(mut decimal: Decimal, min: i16, max: i16) -> Decimal {
    decimal.round_with_mode(
        -max,
        SignedRoundingMode::Unsigned(UnsignedRoundingMode::HalfExpand),
    );
    decimal.absolute.trim_end();
    decimal.absolute.pad_end(-min);
    decimal
}

/// The language a code writes its numbers in, without the region where the region changes nothing.
fn language(code: &str) -> &str {
    code.split('-').next().unwrap_or(code)
}

/// A whole number with the language's grouping: `4,820`, `4.820`.
pub fn count_in(code: &str, value: i64) -> String {
    formatters(code).decimal_text(&Decimal::from(value))
}

/// A number with exactly `digits` fraction digits, grouped: `12.50`, `12,50`.
pub fn fixed_in(code: &str, value: f64, digits: u8) -> String {
    let digits = i16::from(digits);
    match decimal_of(value) {
        Some(decimal) => formatters(code).decimal_text(&rounded(decimal, digits, digits)),
        None => crate::format::js_number(value),
    }
}

/// `points` percent (`30.` is thirty percent) with at most `max` fraction digits: `30%`, `30 %`, `%30`.
pub fn percent_in(code: &str, points: f64, max: u8) -> String {
    let Some(decimal) = decimal_of(points) else {
        return format!("{}%", crate::format::js_number(points));
    };
    let decimal = rounded(decimal, 0, i16::from(max));
    let number = formatters(code).decimal_text(&decimal);
    match language(code) {
        "cs" | "da" | "de" | "fi" | "fr" | "hr" | "lt" | "no" | "ro" | "ru" | "sv" => {
            format!("{number}{NBSP}%")
        }
        "es" if code != "es-419" => format!("{number}{NBSP}%"),
        "tr" => {
            let (sign, size) = split_sign(code, &decimal, &number);
            format!("{sign}%{size}")
        }
        _ => format!("{number}%"),
    }
}

/// The sign of a formatted number and the rest of it.
fn split_sign<'a>(code: &str, decimal: &Decimal, text: &'a str) -> (&'a str, String) {
    let mut size = decimal.clone();
    size.sign = fixed_decimal::Sign::None;
    let size = formatters(code).decimal_text(&size);
    let sign = text.strip_suffix(size.as_str()).unwrap_or_default();
    (sign, size)
}

/// The symbol a language writes for a currency code, or the code itself.
pub fn currency_symbol_in<'a>(code: &str, currency: &'a str) -> &'a str {
    let known = |table: &'static str| {
        table
            .split(' ')
            .filter_map(|entry| entry.split_once('='))
            .find(|(name, _)| *name == currency)
            .map(|(_, symbol)| symbol)
    };
    known(own_symbols(code))
        .or_else(|| known(SYMBOLS))
        .unwrap_or(currency)
}

/// `$g(amount, currency)`: `amount` in units of `10^-exponent`, written with `digits` fraction digits. `$9.99`,
/// `9,99 €`, `₺62,99`.
pub fn currency_in(code: &str, amount: i64, exponent: u32, digits: u8, currency: &str) -> String {
    let mut decimal = Decimal::from(amount);
    // The exponent comes from a billing answer; more than these places are zeros anyway.
    decimal.multiply_pow10(-i16::try_from(exponent.min(100)).unwrap_or(100));
    let decimal = rounded(decimal, i16::from(digits), i16::from(digits));
    let number = formatters(code).decimal_text(&decimal);
    let symbol = currency_symbol_in(code, currency);
    match language(code) {
        "bg" | "cs" | "da" | "de" | "el" | "fi" | "fr" | "hr" | "hu" | "it" | "lt" | "no" | "pl"
        | "ro" | "ru" | "sv" | "uk" | "vi" => format!("{number}{NBSP}{symbol}"),
        "es" if code != "es-419" => format!("{number}{NBSP}{symbol}"),
        "nl" => format!("{symbol}{NBSP}{number}"),
        other => {
            let (sign, size) = split_sign(code, &decimal, &number);
            let spaced = other == "pt" || symbol.ends_with(char::is_alphabetic);
            let space = if spaced { "\u{a0}" } else { "" };
            format!("{sign}{symbol}{space}{size}")
        }
    }
}

/// The unit of a size in compact notation: the power of ten it is divided by, and the text after the number.
pub fn compact_unit(code: &str, value: f64) -> (i32, &'static str) {
    compact_units(code)
        .iter()
        .rev()
        .find(|(from, _, _)| value.abs() >= 10f64.powi(*from))
        .map_or((0, ""), |(_, divide, text)| (*divide, *text))
}

/// `notation: "compact"`, `compactDisplay: "short"`: `1.2K`, `1,2 Mio.`, `12万`. Without `max` fraction digits the more
/// precise of none and two significant digits, as `Intl` rounds.
pub fn compact_in(code: &str, value: f64, max: Option<u8>) -> String {
    if !value.is_finite() {
        let sign = if value < 0. { "-" } else { "" };
        return if value.is_nan() {
            "NaN".to_owned()
        } else {
            format!("{sign}\u{221e}")
        };
    }
    let round = |power: i32| {
        let mut decimal = decimal_of(value)?;
        decimal.multiply_pow10(-i16::try_from(power).ok()?);
        let max = match max {
            Some(max) => i16::from(max),
            None if decimal.absolute.nonzero_magnitude_start() >= 1 => 0,
            None => 1 - decimal.absolute.nonzero_magnitude_start(),
        };
        Some(rounded(decimal, 0, max))
    };
    let (power, text) = compact_unit(code, value);
    let Some(mut number) = round(power) else {
        return crate::format::js_number(value);
    };
    let mut suffix = text;
    // 999,999 rounds up into the next unit.
    let (next, next_text) = compact_unit(
        code,
        10f64.powi(i32::from(number.absolute.nonzero_magnitude_start()) + power),
    );
    if (next, next_text) != (power, text)
        && value != 0.
        && let Some(carried) = round(next)
    {
        number = carried;
        suffix = next_text;
    }
    format!("{}{suffix}", formatters(code).compact_text(&number))
}

/// `Intl.DurationFormat`, `style: "narrow"`, over hours, minutes, seconds and milliseconds: the ones that are not zero.
pub fn narrow_duration_in(code: &str, ms: u64) -> String {
    let values = [ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60, ms % 1_000];
    let parts: Vec<String> = values
        .into_iter()
        .zip(duration_units(code))
        .filter(|(value, _)| *value > 0)
        .map(|(value, unit)| {
            let (one, other) = unit.split_once('|').unwrap_or((unit, unit));
            let unit = if value == 1 { one } else { other };
            format!("{}{unit}", count_in(code, value.try_into().unwrap_or(i64::MAX)))
        })
        .collect();
    let [middle, pair, last] = duration_joins(code);
    let count = parts.len();
    let mut out = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push_str(match (count, index + 1 == count) {
                (2, _) => pair,
                (_, true) => last,
                _ => middle,
            });
        }
        out.push_str(part);
    }
    out
}

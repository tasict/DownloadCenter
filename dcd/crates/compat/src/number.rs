//! Conversions of floating point numbers.

/// The whole part of a number, as the 1.x daemon got it on x86-64: numbers
/// that do not fit, and NaN, become the smallest `i64`. A cast in Rust would
/// give the nearest number instead.
pub fn truncate(number: f64) -> i64 {
    // 2^63; every number below it that a double can hold fits
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&number) {
        number as i64
    } else {
        i64::MIN
    }
}

/// Rounds a number that is not negative to one decimal, for `progress`.
pub fn round1(number: f64) -> f64 {
    truncate(number * 10.0 + 0.5) as f64 / 10.0
}

/// Rounds a number that is not negative to two decimals, for `ratio`.
pub fn round2(number: f64) -> f64 {
    truncate(number * 100.0 + 0.5) as f64 / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_toward_zero() {
        for (number, whole) in [
            (0.0, 0),
            (-0.0, 0),
            (1.9, 1),
            (-1.9, -1),
            (100.0, 100),
            (9_007_199_254_740_993.0, 9_007_199_254_740_992),
            (-9_223_372_036_854_775_808.0, i64::MIN),
            (9_223_372_036_854_774_784.0, 9_223_372_036_854_774_784),
            (9_223_372_036_854_775_808.0, i64::MIN),
            (1e300, i64::MIN),
            (-1e300, i64::MIN),
            (f64::INFINITY, i64::MIN),
            (f64::NAN, i64::MIN),
        ] {
            assert_eq!(truncate(number), whole, "{number}");
        }
    }

    #[test]
    fn rounds_half_up() {
        assert_eq!(round1(33.333_333), 33.3);
        assert_eq!(round1(99.95), 100.0);
        assert_eq!(round1(0.04), 0.0);
        assert_eq!(round2(3.33), 3.33);
        assert_eq!(round2(1.005), 1.0);
        assert_eq!(round2(0.125), 0.13);
    }
}

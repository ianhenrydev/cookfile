//! Linear scaling with per-unit rounding (spec §7.4).
//!
//! A factor of exactly 1 returns the value untouched, so a recipe shown at its
//! own servings reads exactly as written.

use super::ingredients::{UnitKind, unit_kind};

/// Scale `value` (in normalized `unit`) by `factor` and round to a sensible precision.
pub fn scale(value: f64, unit: Option<&str>, factor: f64) -> f64 {
    if factor == 1.0 {
        return value;
    }
    round_for_unit(value * factor, unit)
}

/// Round a scaled amount for display and shopping.
///
/// * counts (no unit, clove, can...): whole or ½ (¼ below ½), whole from 10 up
/// * tsp/tbsp: nearest ¼ (⅛ below ¼)
/// * cup: nearest ⅛ or ⅓, whichever is closer
/// * lb/kg/l/qt/gal: nearest 0.05 below 5, else 0.25
/// * oz/fl oz/pt: nearest ½ below 10, else whole
/// * g/ml: whole below 10, nearest 5 below 100, else nearest 10
/// * anything else: nearest ¼ below 10, else whole
///
/// A positive amount never rounds down to zero.
pub fn round_for_unit(value: f64, unit: Option<&str>) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return value;
    }
    let rounded = match unit_kind(unit) {
        UnitKind::Count => match value {
            v if v < 0.5 => step(v, 0.25),
            v if v < 10.0 => step(v, 0.5),
            v => step(v, 1.0),
        },
        UnitKind::Spoon => match value {
            v if v < 0.25 => step(v, 0.125),
            v => step(v, 0.25),
        },
        UnitKind::Cup => {
            let eighths = step(value, 0.125);
            let thirds = (value * 3.0).round().max(1.0) / 3.0;
            if (thirds - value).abs() < (eighths - value).abs() {
                thirds
            } else {
                eighths
            }
        }
        UnitKind::LargeMeasure => match value {
            v if v < 5.0 => step(v, 0.05),
            v => step(v, 0.25),
        },
        UnitKind::Ounce => match value {
            v if v < 10.0 => step(v, 0.5),
            v => step(v, 1.0),
        },
        UnitKind::Metric => match value {
            v if v < 10.0 => step(v, 1.0),
            v if v < 100.0 => step(v, 5.0),
            v => step(v, 10.0),
        },
        UnitKind::Other => match value {
            v if v < 10.0 => step(v, 0.25),
            v => step(v, 1.0),
        },
    };
    tidy(rounded)
}

/// Nearest multiple of `increment`, but at least one increment.
fn step(value: f64, increment: f64) -> f64 {
    ((value / increment).round() * increment).max(increment)
}

/// Trim float noise for JSON output (0.30000000000000004 -> 0.3).
pub fn tidy(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factor_one_is_exact() {
        assert_eq!(scale(0.333, Some("cup"), 1.0), 0.333);
        assert_eq!(scale(3.0, None, 1.0), 3.0);
    }

    #[test]
    fn table() {
        let cases: &[(f64, Option<&str>, f64, f64)] = &[
            // value, unit, factor, expected
            (1.5, Some("lb"), 0.5, 0.75),    // spec example
            (1.0, Some("tsp"), 0.5, 0.5),    // spec example
            (0.5, Some("tsp"), 1.5, 0.75),   // ½ tsp × 1.5
            (0.25, Some("tsp"), 0.5, 0.125), // never below ⅛ tsp
            (1.0, Some("tsp"), 0.1, 0.125),  // tiny rounds up to ⅛
            (2.0, Some("tbsp"), 0.75, 1.5),
            (3.0, None, 0.5, 1.5), // counts to ½
            (1.0, None, 0.5, 0.5),
            (1.0, None, 0.33, 0.25), // under ½ goes to ¼
            (8.0, None, 1.5, 12.0),
            (7.0, None, 1.5, 11.0), // 10.5 rounds to whole from 10 up
            (2.0, Some("clove"), 0.75, 1.5),
            (1.0, Some("cup"), 1.0 / 3.0, 0.333), // thirds win when closer
            (1.0, Some("cup"), 0.5, 0.5),
            (0.75, Some("cup"), 0.5, 0.375), // ⅜ cup
            (8.0, Some("oz"), 1.0 / 3.0, 2.5),
            (16.0, Some("oz"), 0.75, 12.0),
            (250.0, Some("g"), 0.5, 130.0),
            (40.0, Some("g"), 0.5, 20.0),
            (5.0, Some("g"), 0.5, 3.0),
            (2.0, Some("splash"), 0.5, 1.0),
        ];
        for &(value, unit, factor, expected) in cases {
            assert_eq!(
                scale(value, unit, factor),
                expected,
                "{value} {unit:?} × {factor}"
            );
        }
    }
}

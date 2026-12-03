//! Carbon's `CarbonInterval::seconds($seconds)->cascade()->forHumans(['parts' => 2])`, which
//! `GetLibraryStats` and `GetListeningStats` print durations with.
//!
//! The seconds are truncated to an integer, then cascaded with Carbon's factors (60 seconds,
//! 60 minutes, 24 hours, 7 days, 4 weeks, 12 months). `parts => 2` keeps the first two non-zero
//! units from the largest down, skipping zeros; when everything is zero, it answers
//! `0 seconds`. One unit is singular, more are plural with an `s`.

use crate::helpers::php;

/// The cascade factors, largest unit first.
const FACTORS: [(i64, &str); 6] = [
    (12, "year"),
    (4, "week"),
    (7, "day"),
    (24, "hour"),
    (60, "minute"),
    (60, "second"),
];

pub fn for_humans(seconds: f64) -> String {
    // Carbon prints the absolute span; `(int)` truncates toward zero, so -0.5 is `0 seconds`.
    let mut units = [0i64; 7];
    units[6] = php::int(&seconds.into()).abs();

    for (index, (factor, _)) in FACTORS.iter().enumerate().rev() {
        // `index + 1` holds the unit `factor` of these converts into.
        units[index] += units[index + 1] / factor;
        units[index + 1] %= factor;
    }

    let names: [&str; 7] = ["year", "month", "week", "day", "hour", "minute", "second"];

    let mut parts: Vec<String> = Vec::new();
    for (index, &count) in units.iter().enumerate() {
        if count != 0 {
            parts.push(format!("{count} {}{}", names[index], if count == 1 { "" } else { "s" }));
        }
        if parts.len() == 2 {
            break;
        }
    }

    if parts.is_empty() {
        return "0 seconds".to_owned();
    }

    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations_as_carbon_does() {
        assert_eq!(for_humans(0.0), "0 seconds");
        assert_eq!(for_humans(0.4), "0 seconds");
        assert_eq!(for_humans(1.0), "1 second");
        assert_eq!(for_humans(2.0), "2 seconds");
        assert_eq!(for_humans(59.0), "59 seconds");
        assert_eq!(for_humans(60.0), "1 minute");
        assert_eq!(for_humans(61.0), "1 minute 1 second");
        assert_eq!(for_humans(3600.0), "1 hour");
        assert_eq!(for_humans(86400.0), "1 day");
        assert_eq!(for_humans(604800.0), "1 week");
        assert_eq!(for_humans(2419200.0), "1 month");
        // 365 days cascades into 52 weeks 1 day, 13 months: PHP's factors round 365 days up past
        // the year (the fixture intervals.json has this).
        assert_eq!(for_humans(31536000.0), "1 year 1 month");
        assert_eq!(for_humans(31536000.0 + 2419200.0), "1 year 2 months");
        assert_eq!(for_humans(90.0), "1 minute 30 seconds");
        assert_eq!(for_humans(-90.0), "1 minute 30 seconds");
        assert_eq!(for_humans(-0.5), "0 seconds");
        assert_eq!(for_humans(1e9), "34 years 5 months");
    }
}

//! app/Services/ListeningStreakCalculator.php: how many days in a row the user listened, in their
//! own timezone.

use std::collections::BTreeSet;

use laravel::time::Timestamp;
use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;

/// `ListeningStreak`, in days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListeningStreak {
    pub current_days: i64,
    pub longest_days: i64,
}

/// `calculateStreak`: the days of `played_hours` (UTC hours as ISO 8601 strings, such as
/// `2026-10-09T14:00:00Z`) in `timezone`, then the run ending today (or yesterday, until today
/// ends) and the longest run.
pub fn calculate_streak(played_hours: &[String], timezone: &TimeZone) -> ListeningStreak {
    let active_days: BTreeSet<Date> = played_hours
        .iter()
        .filter_map(|hour| hour.parse::<Timestamp>().ok())
        .map(|hour| hour.to_zoned_datetime(timezone.clone()).date())
        .collect();
    let today = laravel::now().with_time_zone(timezone.clone()).date();

    ListeningStreak {
        current_days: count_current_streak(&active_days, today),
        longest_days: count_longest_streak(&active_days),
    }
}

fn count_current_streak(active_days: &BTreeSet<Date>, today: Date) -> i64 {
    let mut day = Some(today);
    if !active_days.contains(&today) {
        day = today.yesterday().ok();
    }

    let mut streak = 0;
    while let Some(current) = day.filter(|day| active_days.contains(day)) {
        streak += 1;
        day = current.yesterday().ok();
    }

    streak
}

fn count_longest_streak(sorted_active_days: &BTreeSet<Date>) -> i64 {
    let mut longest = 0;
    let mut current = 0;
    let mut previous_day: Option<Date> = None;

    for &day in sorted_active_days {
        current = if previous_day.and_then(|previous| previous.tomorrow().ok()) == Some(day) {
            current + 1
        } else {
            1
        };
        longest = longest.max(current);
        previous_day = Some(day);
    }

    longest
}

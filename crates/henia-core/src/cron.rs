//! Five-field cron expressions: minute, hour, day of the month, month, day of the week.
//! Each field is `*`, a number, a range `a-b`, a list `a,b`, or a step `*/n` or `a-b/n`.
//! Day 0 and 7 of the week are Sunday. When both days are restricted, either one matching
//! is enough, as in classic cron.

use chrono::{Datelike, Duration, NaiveDate, TimeZone};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: Vec<bool>,
    hours: Vec<bool>,
    days: Vec<bool>,
    months: Vec<bool>,
    weekdays: Vec<bool>,
    any_day: bool,
    any_weekday: bool,
}

fn field(text: &str, min: u32, max: u32, name: &str) -> Result<(Vec<bool>, bool), String> {
    let mut set = vec![false; max as usize + 1];
    let bad = || format!("The {name} field \"{text}\" is not valid.");
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().map_err(|_| bad())?),
            None => (part, 1),
        };
        if step == 0 {
            return Err(bad());
        }
        let (from, to) = match range {
            "*" => (min, max),
            _ => match range.split_once('-') {
                Some((a, b)) => (
                    a.parse::<u32>().map_err(|_| bad())?,
                    b.parse::<u32>().map_err(|_| bad())?,
                ),
                None => {
                    let n = range.parse::<u32>().map_err(|_| bad())?;
                    // `5/15` means from 5 to the end, every 15.
                    (n, if part.contains('/') { max } else { n })
                }
            },
        };
        if from < min || to > max || from > to {
            return Err(bad());
        }
        for n in (from..=to).step_by(step as usize) {
            set[n as usize] = true;
        }
    }
    Ok((set, text == "*"))
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let parts: Vec<&str> = expr.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(
                "A cron schedule has five fields: minute, hour, day, month, weekday.".into(),
            );
        }
        let (minutes, _) = field(parts[0], 0, 59, "minute")?;
        let (hours, _) = field(parts[1], 0, 23, "hour")?;
        let (days, any_day) = field(parts[2], 1, 31, "day")?;
        let (months, _) = field(parts[3], 1, 12, "month")?;
        let (mut weekdays, any_weekday) = field(parts[4], 0, 7, "weekday")?;
        if weekdays[7] {
            weekdays[0] = true;
        }
        Ok(Cron {
            minutes,
            hours,
            days,
            months,
            weekdays,
            any_day,
            any_weekday,
        })
    }

    fn day_matches(&self, date: NaiveDate) -> bool {
        if !self.months[date.month() as usize] {
            return false;
        }
        let day = self.days[date.day() as usize];
        let weekday = self.weekdays[date.weekday().num_days_from_sunday() as usize];
        match (self.any_day, self.any_weekday) {
            (true, true) => true,
            (true, false) => weekday,
            (false, true) => day,
            (false, false) => day || weekday,
        }
    }

    /// The shortest time between two runs, in minutes, from the hours and minutes alone:
    /// whatever the days, two runs are never closer than two neighbouring times of one day,
    /// or the last time of a day and the first of the next.
    pub fn shortest_gap_minutes(&self) -> u32 {
        let times: Vec<u32> = (0..24u32)
            .filter(|h| self.hours[*h as usize])
            .flat_map(|h| {
                (0..60u32)
                    .filter(|m| self.minutes[*m as usize])
                    .map(move |m| h * 60 + m)
            })
            .collect();
        let (Some(first), Some(last)) = (times.first(), times.last()) else {
            return u32::MAX;
        };
        let wrap = first + 24 * 60 - last;
        times.windows(2).map(|w| w[1] - w[0]).fold(wrap, u32::min)
    }

    /// The first time after `after` (Unix ms) in the time zone `tz`, within about five
    /// years. `None` for a date that never comes, such as 30 February.
    pub fn next_after<Tz: TimeZone>(&self, after: u64, tz: &Tz) -> Option<u64> {
        let start = tz.timestamp_millis_opt(after as i64).single()?;
        let mut date = start.date_naive();
        for _ in 0..(366 * 5) {
            if self.day_matches(date) {
                for hour in (0..24).filter(|h| self.hours[*h as usize]) {
                    for minute in (0..60).filter(|m| self.minutes[*m as usize]) {
                        let naive = date.and_hms_opt(hour, minute, 0)?;
                        // A time skipped by a clock change does not exist that day.
                        let Some(at) = tz.from_local_datetime(&naive).earliest() else {
                            continue;
                        };
                        let ms = at.timestamp_millis();
                        if ms > after as i64 {
                            return Some(ms as u64);
                        }
                    }
                }
            }
            date += Duration::days(1);
        }
        None
    }
}

/// The next run of `expr` after `after`, in local time.
pub fn next_local(expr: &str, after: u64) -> Result<u64, String> {
    Cron::parse(expr)?
        .next_after(after, &chrono::Local)
        .ok_or_else(|| "This cron schedule never runs.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> u64 {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .timestamp_millis() as u64
    }

    fn next(expr: &str, after: u64) -> Option<u64> {
        Cron::parse(expr).unwrap().next_after(after, &Utc)
    }

    #[test]
    fn fields_and_next_times() {
        // 2026-11-16 is a Monday.
        let monday_8 = at(2026, 11, 16, 8, 0);
        assert_eq!(next("30 9 * * *", monday_8), Some(at(2026, 11, 16, 9, 30)));
        assert_eq!(
            next("30 9 * * *", at(2026, 11, 16, 9, 30)),
            Some(at(2026, 11, 17, 9, 30)),
            "strictly after"
        );
        // Weekdays only, at 9 and 18: Friday evening goes to Monday morning.
        assert_eq!(
            next("0 9,18 * * 1-5", at(2026, 11, 20, 18, 1)),
            Some(at(2026, 11, 23, 9, 0))
        );
        assert_eq!(
            next("*/15 * * * *", at(2026, 11, 16, 8, 7)),
            Some(at(2026, 11, 16, 8, 15))
        );
        assert_eq!(
            next("0 */3 * * *", at(2026, 11, 16, 7, 0)),
            Some(at(2026, 11, 16, 9, 0))
        );
        // Sunday as 7 and as 0.
        assert_eq!(next("0 10 * * 7", monday_8), Some(at(2026, 11, 22, 10, 0)));
        assert_eq!(next("0 10 * * 0", monday_8), Some(at(2026, 11, 22, 10, 0)));
        // Day of the month or weekday: the first of the month or a Friday.
        assert_eq!(next("0 0 1 * 5", monday_8), Some(at(2026, 11, 20, 0, 0)));
        assert_eq!(
            next("0 0 29 2 *", at(2026, 3, 1, 0, 0)),
            Some(at(2028, 2, 29, 0, 0))
        );
        assert_eq!(next("0 0 30 2 *", monday_8), None);
    }

    #[test]
    fn the_shortest_gap_comes_from_hours_and_minutes() {
        let gap = |e: &str| Cron::parse(e).unwrap().shortest_gap_minutes();
        assert_eq!(gap("* * 31 12 *"), 1, "a rare day still runs every minute");
        assert_eq!(gap("*/10 * * * *"), 10);
        assert_eq!(gap("0 9,18 * * 1-5"), 9 * 60);
        assert_eq!(gap("0 9 * * *"), 24 * 60);
        assert_eq!(gap("0 23,0 * * *"), 60, "across midnight");
        assert_eq!(gap("50,5 * * * *"), 15, "across the hour");
    }

    #[test]
    fn bad_expressions_are_refused() {
        for bad in [
            "",
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "*/0 * * * *",
            "a * * * *",
            "5-1 * * * *",
            "* * 0 * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
        assert!(Cron::parse("0 9 * * 1-5").is_ok());
    }
}

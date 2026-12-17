//! The week of the calendar: events in local time and where they go on the grid.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, Utc};
use graph::CalendarEvent;

/// How an event shows on the calendar of its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowAs {
    Free,
    Tentative,
    Busy,
    Oof,
    Elsewhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub title: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub location: String,
    pub show_as: ShowAs,
}

impl Event {
    /// An event in the local time zone; `None` for a cancelled one or one whose times do not
    /// parse.
    // ponytail: cancelled events are left out; Outlook shows them struck through.
    pub fn from_server(event: &CalendarEvent) -> Option<Event> {
        if event.is_cancelled {
            return None;
        }
        let local = |time: &graph::EventTime| {
            time.utc()
                .map(|utc| utc.with_timezone(&Local).naive_local())
        };
        Some(Event {
            title: event
                .subject
                .clone()
                .filter(|subject| !subject.trim().is_empty())
                .unwrap_or_else(|| "(No title)".into()),
            start: local(&event.start)?,
            end: local(&event.end)?,
            all_day: event.is_all_day,
            location: event
                .location
                .as_ref()
                .map(|location| location.display_name.clone())
                .unwrap_or_default(),
            show_as: match event.show_as.as_deref() {
                Some("Free") => ShowAs::Free,
                Some("Tentative") => ShowAs::Tentative,
                Some("Oof") => ShowAs::Oof,
                Some("WorkingElsewhere") => ShowAs::Elsewhere,
                _ => ShowAs::Busy,
            },
        })
    }
}

/// The Monday of the week that holds `date`.
pub fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// The week from `monday` 00:00 to the next Monday 00:00, local time, as instants.
pub fn range(monday: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    let at = |date: NaiveDate| {
        let midnight = date.and_hms_opt(0, 0, 0).unwrap_or_default();
        // A midnight that a clock change skips starts at the next valid time.
        midnight
            .and_local_timezone(Local)
            .earliest()
            .or_else(|| {
                (midnight + Duration::hours(1))
                    .and_local_timezone(Local)
                    .earliest()
            })
            .map_or_else(|| midnight.and_utc(), |time| time.with_timezone(&Utc))
    };
    (at(monday), at(monday + Duration::days(7)))
}

pub const DAY_MINUTES: i64 = 24 * 60;

/// A timed event, or the part of it on one day, placed on the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub event: usize,
    /// 0 is Monday.
    pub day: usize,
    /// Minutes from midnight.
    pub from: i64,
    pub to: i64,
    /// Events that overlap share the width: this one is `lane` of `lanes`.
    pub lane: usize,
    pub lanes: usize,
}

/// The timed events of the week, split at midnight, with overlapping ones side by side.
pub fn blocks(events: &[Event], monday: NaiveDate) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for day in 0..7 {
        let midnight = (monday + Duration::days(day as i64))
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default();
        let mut parts: Vec<(usize, i64, i64)> = events
            .iter()
            .enumerate()
            .filter(|(_, event)| !event.all_day)
            .filter_map(|(index, event)| {
                let start = (event.start - midnight).num_minutes();
                // An event of no length is one minute long, so it still shows.
                let end = if event.end > event.start {
                    (event.end - midnight).num_minutes()
                } else {
                    start + 1
                };
                let (from, to) = (start.max(0), end.min(DAY_MINUTES));
                (from < DAY_MINUTES && to > from).then_some((index, from, to))
            })
            .collect();
        parts.sort_by_key(|&(index, from, to)| (from, to, index));
        let mut lane_ends: Vec<i64> = Vec::new();
        let mut cluster = out.len();
        for (index, from, to) in parts {
            // Every lane free again: the events so far are a cluster of their own.
            if !lane_ends.is_empty() && lane_ends.iter().all(|&end| end <= from) {
                let lanes = lane_ends.len();
                for block in &mut out[cluster..] {
                    block.lanes = lanes;
                }
                cluster = out.len();
                lane_ends.clear();
            }
            let lane = match lane_ends.iter().position(|&end| end <= from) {
                Some(lane) => lane,
                None => {
                    lane_ends.push(0);
                    lane_ends.len() - 1
                }
            };
            lane_ends[lane] = to;
            out.push(Block {
                event: index,
                day,
                from,
                to,
                lane,
                lanes: 1,
            });
        }
        let lanes = lane_ends.len().max(1);
        for block in &mut out[cluster..] {
            block.lanes = lanes;
        }
    }
    out
}

/// An all-day event over the days it covers in the week (0 is Monday).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub event: usize,
    pub first: usize,
    pub last: usize,
}

pub fn spans(events: &[Event], monday: NaiveDate) -> Vec<Span> {
    events
        .iter()
        .enumerate()
        .filter(|(_, event)| event.all_day)
        .filter_map(|(index, event)| {
            let first = (event.start.date() - monday).num_days();
            // The end of an all-day event is the midnight after its last day.
            let mut last_date = event.end.date();
            if event.end.time() == chrono::NaiveTime::MIN {
                last_date -= Duration::days(1);
            }
            let last = (last_date - monday).num_days().max(first);
            (last >= 0 && first <= 6).then_some(Span {
                event: index,
                first: first.max(0) as usize,
                last: last.min(6) as usize,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 14).unwrap() + Duration::days(n)
    }

    fn timed(date: NaiveDate, from: (u32, u32), to: (u32, u32)) -> Event {
        Event {
            title: "x".into(),
            start: date.and_hms_opt(from.0, from.1, 0).unwrap(),
            end: date.and_hms_opt(to.0, to.1, 0).unwrap(),
            all_day: false,
            location: String::new(),
            show_as: ShowAs::Busy,
        }
    }

    #[test]
    fn the_week_starts_on_monday() {
        let monday = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        assert_eq!(monday.weekday(), chrono::Weekday::Mon);
        assert_eq!(monday_of(monday), monday);
        assert_eq!(monday_of(day(6)), monday);
        assert_eq!(monday_of(day(7)), day(7));
    }

    #[test]
    fn overlapping_events_share_the_width_and_a_later_one_gets_all_of_it() {
        let events = [
            timed(day(1), (9, 0), (10, 30)),
            timed(day(1), (10, 0), (11, 0)),
            timed(day(1), (10, 15), (10, 45)),
            timed(day(1), (13, 0), (14, 0)),
        ];
        let placed = blocks(&events, day(0));
        let of = |event: usize| placed.iter().find(|block| block.event == event).unwrap();
        assert_eq!((of(0).lane, of(0).lanes), (0, 3));
        assert_eq!((of(1).lane, of(1).lanes), (1, 3));
        assert_eq!((of(2).lane, of(2).lanes), (2, 3));
        assert_eq!((of(3).lane, of(3).lanes), (0, 1));
        assert!(placed.iter().all(|block| block.day == 1));
    }

    #[test]
    fn an_event_over_midnight_is_cut_in_two_and_all_day_ones_are_not_blocks() {
        let mut over = timed(day(2), (22, 0), (23, 0));
        over.end = day(3).and_hms_opt(1, 0, 0).unwrap();
        let mut all_day = timed(day(0), (0, 0), (0, 0));
        all_day.all_day = true;
        all_day.end = day(1).and_hms_opt(0, 0, 0).unwrap();
        let placed = blocks(&[over, all_day], day(0));
        assert_eq!(placed.len(), 2);
        assert_eq!(
            (placed[0].day, placed[0].from, placed[0].to),
            (2, 22 * 60, DAY_MINUTES)
        );
        assert_eq!((placed[1].day, placed[1].from, placed[1].to), (3, 0, 60));
    }

    #[test]
    fn an_event_of_no_length_still_shows_and_events_outside_the_week_do_not() {
        let mut instant = timed(day(4), (8, 0), (8, 0));
        instant.end = instant.start;
        let before = timed(day(0) - Duration::days(1), (9, 0), (10, 0));
        let after = timed(day(7), (9, 0), (10, 0));
        let placed = blocks(&[instant, before, after], day(0));
        assert_eq!(placed.len(), 1);
        assert_eq!((placed[0].from, placed[0].to), (8 * 60, 8 * 60 + 1));
    }

    #[test]
    fn an_all_day_event_covers_its_days_and_the_end_midnight_is_not_one_of_them() {
        let mut trip = timed(day(0), (0, 0), (0, 0));
        trip.all_day = true;
        trip.start = day(2).and_hms_opt(0, 0, 0).unwrap();
        trip.end = day(5).and_hms_opt(0, 0, 0).unwrap();
        let mut long = trip.clone();
        long.start = (day(0) - Duration::days(3)).and_hms_opt(0, 0, 0).unwrap();
        long.end = day(30).and_hms_opt(0, 0, 0).unwrap();
        let found = spans(&[trip, long], day(0));
        assert_eq!(
            found[0],
            Span {
                event: 0,
                first: 2,
                last: 4
            }
        );
        assert_eq!(
            found[1],
            Span {
                event: 1,
                first: 0,
                last: 6
            }
        );
    }

    #[test]
    fn the_range_of_a_week_is_seven_days_of_local_time() {
        let (from, to) = range(day(0));
        let days = (to - from).num_hours();
        // A clock change inside the week makes it 167 or 169 hours.
        assert!((167..=169).contains(&days), "{days}");
    }
}

//! Desktop notifications, through `notify-send`, and the event reminders that are due.

use std::collections::HashSet;
use std::process::Command;

use chrono::{DateTime, Duration, Local, Utc};
use graph::CalendarEvent;

/// Shows a notification. Without `notify-send` (or without a notification service) nothing shows.
// ponytail: a child process per notification, not a D-Bus client; enough for one a minute.
pub fn show(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["--app-name=Rusty Outlook", "--", title, body])
        .spawn();
}

/// The reminders that ring at `now`: those of events that start within their reminder time and have
/// not rung yet. Each rings once, so `seen` keeps the ones that did. Returns title and text.
pub fn due_reminders(
    events: &[CalendarEvent],
    now: DateTime<Utc>,
    seen: &mut HashSet<String>,
) -> Vec<(String, String)> {
    let mut due = Vec::new();
    for event in events {
        let (Some(minutes), Some(start)) = (event.reminder_minutes_before_start, event.start.utc())
        else {
            continue;
        };
        if !event.is_reminder_on || event.is_cancelled || event.is_all_day {
            continue;
        }
        let rings = start - Duration::minutes(minutes);
        // The occurrence of a series has its own id, so a series rings once per occurrence.
        if rings <= now && now < start && seen.insert(event.id.clone()) {
            let title = event
                .subject
                .clone()
                .filter(|subject| !subject.trim().is_empty())
                .unwrap_or_else(|| "(No title)".into());
            let at = start.with_timezone(&Local).format("%H:%M");
            due.push((title, format!("Starts at {at}")));
        }
    }
    due
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use graph::EventTime;

    use super::*;

    fn event(id: &str, start: DateTime<Utc>, minutes: Option<i64>) -> CalendarEvent {
        let time = |time: DateTime<Utc>| EventTime {
            date_time: time.format("%Y-%m-%dT%H:%M:%S.0000000").to_string(),
            time_zone: "UTC".into(),
        };
        CalendarEvent {
            id: id.into(),
            subject: Some(format!("Event {id}")),
            start: time(start),
            end: time(start + Duration::hours(1)),
            is_all_day: false,
            is_cancelled: false,
            location: None,
            organizer: None,
            show_as: None,
            series_master_id: None,
            is_reminder_on: minutes.is_some(),
            reminder_minutes_before_start: minutes,
            calendar: 0,
        }
    }

    #[test]
    fn a_reminder_rings_once_inside_its_window_and_not_before_or_after() {
        let start = Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap();
        let events = [
            event("a", start, Some(15)),
            event("none", start, None),
            event("late", start - Duration::hours(1), Some(15)),
        ];
        let mut seen = HashSet::new();
        // 16 minutes before: not yet. 14 minutes before: "a" rings, "late" started long ago.
        assert!(due_reminders(&events, start - Duration::minutes(16), &mut seen).is_empty());
        let due = due_reminders(&events, start - Duration::minutes(14), &mut seen);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, "Event a");
        // A minute later it does not ring again.
        assert!(due_reminders(&events, start - Duration::minutes(13), &mut seen).is_empty());
        // Once started, a reminder that never rang does not ring.
        assert!(
            due_reminders(&events, start + Duration::minutes(1), &mut HashSet::new()).is_empty()
        );
        // Cancelled and whole-day events never ring.
        let mut cancelled = event("c", start, Some(15));
        cancelled.is_cancelled = true;
        let mut all_day = event("d", start, Some(15));
        all_day.is_all_day = true;
        assert!(
            due_reminders(
                &[cancelled, all_day],
                start - Duration::minutes(5),
                &mut HashSet::new()
            )
            .is_empty()
        );
    }
}

//! The week of the calendar: events in local time and where they go on the grid.

use chrono::{
    DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike,
    Utc,
};
use graph::{CalendarCatalog, CalendarEvent, CalendarSource, EventDetail, Guest, NewEvent};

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
    /// The server's id, to ask for the event in full.
    pub id: String,
    pub title: String,
    pub start: NaiveDateTime,
    pub end: NaiveDateTime,
    pub all_day: bool,
    pub location: String,
    pub show_as: ShowAs,
    /// Index into the list of calendars shown.
    pub calendar: usize,
    /// The organizer cancelled it: it shows struck through and takes no answer.
    pub cancelled: bool,
    /// An occurrence of a recurring event: the id of the series.
    pub series: Option<String>,
    /// Minutes before the start at which a reminder rings; `None` without one.
    pub reminder: Option<i64>,
}

impl Event {
    /// An event in the local time zone; `None` for one whose times do not parse.
    pub fn from_server(event: &CalendarEvent) -> Option<Event> {
        // Checked live: a whole-day event comes back as midnight UTC of its dates, whatever the
        // owner's zone, so its dates are read as they are; converting them would move the event
        // to the day before for anyone west of Greenwich.
        let local = |time: &graph::EventTime| {
            time.utc().map(|utc| {
                if event.is_all_day {
                    utc.naive_utc()
                } else {
                    utc.with_timezone(&Local).naive_local()
                }
            })
        };
        Some(Event {
            id: event.id.clone(),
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
            calendar: event.calendar,
            cancelled: event.is_cancelled,
            series: event.series_master_id.clone(),
            reminder: event
                .is_reminder_on
                .then_some(event.reminder_minutes_before_start)
                .flatten(),
        })
    }
}

/// Where a calendar of the list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The mailbox's own calendars.
    Mine,
    /// Calendars other people shared with the mailbox.
    Shared,
    /// The calendars of the Microsoft 365 groups the owner joined.
    Organization,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Mine => "My calendars",
            Kind::Shared => "Shared calendars",
            Kind::Organization => "Organization",
        }
    }
}

/// One calendar of the list on the left, and whether its events show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// `0xrrggbb`.
    pub color: u32,
    pub section: Kind,
    pub source: CalendarSource,
    pub checked: bool,
    /// Events can be added to it.
    pub can_edit: bool,
}

/// Colours for a calendar the server gave none, by position in the list.
const PALETTE: [u32; 6] = [0x479ef5, 0x6bb700, 0xb146c2, 0xe08a00, 0x00a7a7, 0xd13438];

fn parse_color(hex: Option<&str>, index: usize) -> u32 {
    hex.and_then(|hex| u32::from_str_radix(hex.trim_start_matches('#'), 16).ok())
        .filter(|color| *color <= 0xffffff)
        .unwrap_or(PALETTE[index % PALETTE.len()])
}

/// The list before the server has answered: the default calendar, shown.
pub fn placeholder() -> Vec<Entry> {
    vec![Entry {
        name: "Calendar".into(),
        color: PALETTE[0],
        section: Kind::Mine,
        source: CalendarSource::Default,
        checked: true,
        can_edit: true,
    }]
}

/// The list the server gave, in the order it shows: the default calendar first (and shown), then
/// the other own calendars, the shared ones and the groups, all hidden until picked.
// ponytail: only the default calendar is read until the owner picks another; a mailbox with
// dozens of shared calendars would otherwise read dozens of them for every week.
pub fn entries(catalog: &CalendarCatalog) -> Vec<Entry> {
    let mut list: Vec<Entry> = Vec::new();
    let mut calendars: Vec<_> = catalog.calendars.iter().collect();
    // Stable: the default calendar first, then own, then shared; the server's order within each.
    calendars.sort_by_key(|calendar| (!calendar.is_default, !calendar.mine));
    for calendar in calendars {
        let index = list.len();
        list.push(Entry {
            name: calendar.name.clone(),
            color: parse_color(calendar.color.as_deref(), index),
            section: if calendar.mine {
                Kind::Mine
            } else {
                Kind::Shared
            },
            source: if calendar.is_default {
                CalendarSource::Default
            } else {
                CalendarSource::Calendar(calendar.id.clone())
            },
            checked: calendar.is_default,
            can_edit: calendar.can_edit,
        });
    }
    for group in &catalog.groups {
        let index = list.len();
        list.push(Entry {
            name: group.name.clone(),
            color: parse_color(None, index),
            section: Kind::Organization,
            source: CalendarSource::Group(group.id.clone()),
            checked: false,
            // ponytail: the REST path of a group's calendar (`/groups/{id}/calendar/events`) is a
            // guess that no test account could confirm: if the server refuses, the form says so.
            can_edit: true,
        });
    }
    // A mailbox without a default calendar in the answer still shows its first calendar.
    if !list.is_empty() && !list.iter().any(|entry| entry.checked) && !catalog.calendars.is_empty()
    {
        list[0].checked = true;
    }
    if list.is_empty() {
        return placeholder();
    }
    list
}

/// What to read for the entries that are shown, each with its index in the list.
pub fn sources(entries: &[Entry]) -> Vec<(usize, CalendarSource)> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.checked)
        .map(|(index, entry)| (index, entry.source.clone()))
        .collect()
}

/// One invitee with the answer, as a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitee {
    pub name: String,
    /// Empty when the server gave none.
    pub address: String,
    /// What the server calls the guest: `Required`, `Optional` or `Resource`.
    pub kind: String,
    pub response: &'static str,
    pub optional: bool,
}

/// An event in full, as the detail panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detail {
    pub organizer: String,
    /// The answer of the mailbox owner.
    pub response: &'static str,
    pub attendees: Vec<Invitee>,
    pub body: String,
    /// The link that joins the online meeting, when the text holds one.
    pub link: Option<String>,
    /// An invitation from someone else: the owner can accept, try or decline it.
    pub can_respond: bool,
    /// The owner organized it and invited people: deleting it sends them a cancellation.
    pub notifies: bool,
    /// The description can be edited from the form: its text is whole (not cut) and holds no
    /// online-meeting link, whose join block would be flattened by a rewrite.
    pub body_editable: bool,
}

/// Longest body shown; the rest is cut.
const BODY_LIMIT: usize = 3000;

fn response_word(response: Option<&str>) -> &'static str {
    match response {
        Some("Accepted") => "Accepted",
        Some("TentativelyAccepted") => "Tentative",
        Some("Declined") => "Declined",
        Some("Organizer") => "Organizer",
        _ => "No response",
    }
}

impl Detail {
    pub fn from_server(event: &EventDetail) -> Detail {
        let name = |address: &graph::MailAddress| {
            address
                .name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| address.address.clone())
                .unwrap_or_default()
        };
        let raw = event.body.as_ref().map_or("", |body| body.content.as_str());
        let text = event
            .body
            .as_ref()
            .map(|body| crate::body::to_text(&body.content_type, &body.content))
            .unwrap_or_default();
        Detail {
            organizer: event
                .organizer
                .as_ref()
                .map(|organizer| name(&organizer.email_address))
                .unwrap_or_default(),
            response: response_word(
                event
                    .response_status
                    .as_ref()
                    .and_then(|status| status.response.as_deref()),
            ),
            attendees: event
                .attendees
                .iter()
                .map(|attendee| Invitee {
                    name: name(&attendee.email_address),
                    address: attendee.email_address.address.clone().unwrap_or_default(),
                    kind: attendee.kind.clone().unwrap_or_else(|| "Required".into()),
                    response: response_word(
                        attendee
                            .status
                            .as_ref()
                            .and_then(|status| status.response.as_deref()),
                    ),
                    optional: attendee.kind.as_deref() == Some("Optional"),
                })
                .collect(),
            body: text.trim().chars().take(BODY_LIMIT).collect(),
            body_editable: text.trim().chars().count() <= BODY_LIMIT && meeting_link(raw).is_none(),
            link: meeting_link(raw),
            can_respond: event.is_organizer != Some(true),
            notifies: event.is_organizer == Some(true) && !event.attendees.is_empty(),
        }
    }
}

/// The first link of `text` that joins an online meeting (Teams or Zoom), if any. The text may be
/// HTML, so a link ends at a quote, an angle bracket or a space, and `&amp;` is one `&`.
pub fn meeting_link(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(start) = rest.find("https://") {
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| c == '"' || c == '\'' || c == '<' || c == '>' || c.is_whitespace())
            .unwrap_or(tail.len());
        let link = tail[..end].replace("&amp;", "&");
        let after = &link["https://".len()..];
        let (host, path) = after.split_once('/').unwrap_or((after, ""));
        let zoom = (host == "zoom.us" || host.ends_with(".zoom.us")) && path.starts_with("j/");
        let teams = (host == "teams.microsoft.com"
            && (path.starts_with("l/meetup-join/") || path.starts_with("meet/")))
            || (host == "teams.live.com" && path.starts_with("meet/"));
        if zoom || teams {
            return Some(link);
        }
        rest = &tail["https://".len()..];
    }
    None
}

/// What the form of a new event starts with: `date`, and the next full hour for an hour (the
/// next full hour of today, 09:00 on another day).
// ponytail: dates and times are typed as text (2026-12-18, 09:30), there is no picker yet.
pub fn form_defaults(today: NaiveDateTime, date: NaiveDate) -> (String, String, String) {
    let hour = if date == today.date() {
        (today.hour() + 1).min(22)
    } else {
        9
    };
    (
        date.format("%Y-%m-%d").to_string(),
        format!("{hour:02}:00"),
        format!("{:02}:00", hour + 1),
    )
}

/// The fields of the new-event form, as typed, checked and turned into a request.
pub struct FormText<'a> {
    pub title: &'a str,
    pub date: &'a str,
    pub start: &'a str,
    pub end: &'a str,
    pub location: &'a str,
    pub attendees: &'a str,
    pub body: &'a str,
    /// A whole-day event: only the dates count, `date` to `until` (as typed, inclusive).
    pub all_day: bool,
    pub until: &'a str,
    /// A new event that comes back, and the day it stops on (as typed; `None` for no end).
    pub repeat: Option<graph::Every>,
    pub repeat_until: Option<&'a str>,
    /// Minutes before the start of the reminder; `None` for none.
    pub reminder: Option<u32>,
}

pub fn new_event(form: &FormText) -> Result<NewEvent, String> {
    let title = form.title.trim();
    if title.is_empty() {
        return Err("Add a title".into());
    }
    let date = NaiveDate::parse_from_str(form.date.trim(), "%Y-%m-%d")
        .map_err(|_| "The date must look like 2026-12-18".to_owned())?;
    let time = |text: &str, what: &str| {
        NaiveTime::parse_from_str(text.trim(), "%H:%M")
            .map_err(|_| format!("The {what} time must look like 09:30"))
    };
    let at = |day: NaiveDate, time: NaiveTime| {
        Local
            .from_local_datetime(&day.and_time(time))
            .earliest()
            .map(|local| local.with_timezone(&Utc))
            .ok_or_else(|| "That time does not exist on that day".to_owned())
    };
    let (start, end) = if form.all_day {
        // The days from `date` to `until`, both included: from the first midnight to the one
        // after the last.
        let until = NaiveDate::parse_from_str(form.until.trim(), "%Y-%m-%d")
            .map_err(|_| "The last day must look like 2026-12-18".to_owned())?;
        if until < date {
            return Err("The last day must not be before the first".into());
        }
        let midnight = NaiveTime::MIN;
        (
            at(date, midnight)?,
            at(until + Duration::days(1), midnight)?,
        )
    } else {
        let start = at(date, time(form.start, "start")?)?;
        let end = at(date, time(form.end, "end")?)?;
        if end <= start {
            return Err("The end must be after the start".into());
        }
        (start, end)
    };
    let repeat = match form.repeat {
        Some(every) => {
            let until = match form.repeat_until {
                Some(text) => {
                    let until = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
                        .map_err(|_| "The day the series stops must look like 2026-12-18")?;
                    if until < date {
                        return Err("The series must not stop before it starts".into());
                    }
                    Some(until)
                }
                None => None,
            };
            Some(graph::Repeat { every, until })
        }
        None => None,
    };
    Ok(NewEvent {
        subject: title.to_owned(),
        start,
        end,
        location: form.location.trim().to_owned(),
        attendees: crate::compose::optional_recipients(form.attendees)?,
        body: form.body.trim().to_owned(),
        all_day: form.all_day,
        body_changed: false,
        repeat,
        reminder: form.reminder,
    })
}

/// The guest list to send after an edit: `None` when `now` holds the same addresses as `before`
/// (nothing to say to anyone), else `now` with each kept guest's kind and a new one `Required`.
pub fn guest_changes(before: &[Guest], now: &[String]) -> Option<Vec<Guest>> {
    let key = |address: &str| address.trim().to_lowercase();
    let mut was: Vec<String> = before.iter().map(|guest| key(&guest.address)).collect();
    let mut is: Vec<String> = now.iter().map(|address| key(address)).collect();
    was.sort();
    was.dedup();
    is.sort();
    is.dedup();
    if was == is {
        return None;
    }
    let mut seen = Vec::new();
    let mut list = Vec::new();
    for address in now {
        if seen.contains(&key(address)) {
            continue;
        }
        seen.push(key(address));
        let kind = before
            .iter()
            .find(|guest| key(&guest.address) == key(address))
            .map_or("Required", |guest| guest.kind.as_str());
        list.push(Guest {
            address: address.trim().to_owned(),
            kind: kind.to_owned(),
        });
    }
    Some(list)
}

/// The Monday of the week that holds `date`.
pub fn monday_of(date: NaiveDate) -> NaiveDate {
    date - Duration::days(i64::from(date.weekday().num_days_from_monday()))
}

/// The week from `monday` 00:00 to the next Monday 00:00, local time, as instants.
pub fn range(monday: NaiveDate) -> (DateTime<Utc>, DateTime<Utc>) {
    range_days(monday, 7)
}

/// `days` days from `first` 00:00, local time, as instants.
pub fn range_days(first: NaiveDate, days: i64) -> (DateTime<Utc>, DateTime<Utc>) {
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
    (at(first), at(first + Duration::days(days)))
}

/// The weeks a month view shows: six, so every month fits.
pub const MONTH_WEEKS: i64 = 6;

/// The Monday the month of `day` starts its grid on.
pub fn month_grid_start(day: NaiveDate) -> NaiveDate {
    monday_of(day.with_day(1).unwrap_or(day))
}

/// `day` moved by whole months, to the same day of the month or the last of a shorter one.
pub fn add_months(day: NaiveDate, months: i32) -> NaiveDate {
    let step = chrono::Months::new(months.unsigned_abs());
    let moved = if months >= 0 {
        day.checked_add_months(step)
    } else {
        day.checked_sub_months(step)
    };
    moved.unwrap_or(day)
}

/// The events that touch `date`, whole-day ones first, then by start; indexes into `events`.
pub fn on_day(events: &[Event], date: NaiveDate) -> Vec<usize> {
    let from = date.and_hms_opt(0, 0, 0).unwrap_or_default();
    let to = from + Duration::days(1);
    let mut found: Vec<usize> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            // An event of no length still shows on its day.
            (event.start < to && event.end > from)
                || (event.start == event.end && event.start >= from && event.start < to)
        })
        .map(|(index, _)| index)
        .collect();
    found.sort_by_key(|&index| (!events[index].all_day, events[index].start));
    found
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
            id: "e".into(),
            title: "x".into(),
            start: date.and_hms_opt(from.0, from.1, 0).unwrap(),
            end: date.and_hms_opt(to.0, to.1, 0).unwrap(),
            all_day: false,
            location: String::new(),
            show_as: ShowAs::Busy,
            calendar: 0,
            cancelled: false,
            series: None,
            reminder: None,
        }
    }

    #[test]
    fn a_month_grid_starts_on_the_monday_of_the_first_and_months_step_by_whole_months() {
        // 1 December 2026 is a Tuesday: the grid starts on Monday 30 November.
        let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();
        assert_eq!(
            month_grid_start(day),
            NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()
        );
        let end_of_january = NaiveDate::from_ymd_opt(2027, 1, 31).unwrap();
        assert_eq!(
            add_months(end_of_january, 1),
            NaiveDate::from_ymd_opt(2027, 2, 28).unwrap()
        );
        assert_eq!(
            add_months(day, -12),
            NaiveDate::from_ymd_opt(2025, 12, 17).unwrap()
        );
        // Six weeks from the grid start.
        let (from, to) = range_days(month_grid_start(day), MONTH_WEEKS * 7);
        assert_eq!((to - from).num_days(), 42);
    }

    #[test]
    fn the_events_of_a_day_come_whole_day_first_and_include_those_that_cross_it() {
        let friday = day(4);
        let mut overnight = timed(day(3), (22, 0), (23, 0));
        overnight.end = day(4).and_hms_opt(2, 0, 0).unwrap();
        let mut all_day = timed(friday, (0, 0), (0, 0));
        all_day.all_day = true;
        all_day.end = day(5).and_hms_opt(0, 0, 0).unwrap();
        let events = vec![
            timed(friday, (9, 0), (10, 0)),
            overnight,
            all_day,
            timed(day(5), (9, 0), (10, 0)),
        ];
        // The whole-day event, the one that crosses midnight, then the 09:00 one.
        assert_eq!(on_day(&events, friday), [2, 1, 0]);
        assert_eq!(on_day(&events, day(5)), [3]);
        assert!(on_day(&events, day(6)).is_empty());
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
    fn a_whole_day_event_keeps_the_dates_the_server_gives_in_any_zone() {
        let server: CalendarEvent = serde_json::from_value(serde_json::json!({
            "Id": "w", "Subject": "Holiday", "IsAllDay": true,
            "Start": {"DateTime": "2026-12-21T00:00:00.0000000", "TimeZone": "UTC"},
            "End": {"DateTime": "2026-12-22T00:00:00.0000000", "TimeZone": "UTC"}
        }))
        .unwrap();
        let event = Event::from_server(&server).unwrap();
        // Midnight to midnight on the very dates, not shifted by the zone of the machine.
        assert_eq!(event.start.to_string(), "2026-12-21 00:00:00");
        assert_eq!(event.end.to_string(), "2026-12-22 00:00:00");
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

    #[test]
    fn a_meeting_link_is_found_in_html_and_other_links_are_not_one() {
        let html = r#"<p>Hi <a href="https://example.test/x">site</a></p>
            <a href="https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0?context=%7b%22Tid%22%7d&amp;x=1">Join</a>"#;
        assert_eq!(
            meeting_link(html).as_deref(),
            Some(
                "https://teams.microsoft.com/l/meetup-join/19%3ameeting_abc/0?context=%7b%22Tid%22%7d&x=1"
            )
        );
        assert_eq!(
            meeting_link("call https://us02web.zoom.us/j/12345?pwd=a now").as_deref(),
            Some("https://us02web.zoom.us/j/12345?pwd=a")
        );
        assert_eq!(
            meeting_link("https://teams.live.com/meet/9 ok").as_deref(),
            Some("https://teams.live.com/meet/9")
        );
        // The right path on the wrong host, a look-alike host, and no link at all.
        assert_eq!(meeting_link("https://evil.test/l/meetup-join/x"), None);
        assert_eq!(
            meeting_link("https://teams.microsoft.com.evil.test/l/meetup-join/x"),
            None
        );
        assert_eq!(
            meeting_link("Join: https://teams.microsoft.com/meet/123?p=a\nID").as_deref(),
            Some("https://teams.microsoft.com/meet/123?p=a")
        );
        assert_eq!(meeting_link("https://teams.microsoft.com/other"), None);
        assert_eq!(meeting_link("nothing here"), None);
    }

    #[test]
    fn a_detail_names_people_by_name_or_address_and_words_the_answers() {
        let detail: EventDetail = serde_json::from_value(serde_json::json!({
            "Id": "e1", "Subject": "Plan",
            "Start": {"DateTime": "2026-12-17T09:00:00.0000000", "TimeZone": "UTC"},
            "End": {"DateTime": "2026-12-17T10:00:00.0000000", "TimeZone": "UTC"},
            "Organizer": {"EmailAddress": {"Name": "Ann", "Address": "ann@example.test"}},
            "ResponseStatus": {"Response": "TentativelyAccepted"},
            "Attendees": [
                {"Type": "Required", "Status": {"Response": "Declined"},
                 "EmailAddress": {"Name": "Bob", "Address": "bob@example.test"}},
                {"Type": "Optional", "EmailAddress": {"Address": "cy@example.test"}}
            ],
            "Body": {"ContentType": "HTML",
                     "Content": "<p>Agenda</p><a href=\"https://us02web.zoom.us/j/1\">z</a>"}
        }))
        .unwrap();
        let detail = Detail::from_server(&detail);
        assert_eq!(detail.organizer, "Ann");
        assert_eq!(detail.response, "Tentative");
        assert_eq!(
            detail.attendees[0],
            Invitee {
                name: "Bob".into(),
                address: "bob@example.test".into(),
                kind: "Required".into(),
                response: "Declined",
                optional: false
            }
        );
        assert_eq!(
            detail.attendees[1],
            Invitee {
                name: "cy@example.test".into(),
                address: "cy@example.test".into(),
                kind: "Optional".into(),
                response: "No response",
                optional: true
            }
        );
        assert!(detail.body.starts_with("Agenda"));
        assert_eq!(detail.link.as_deref(), Some("https://us02web.zoom.us/j/1"));
    }

    fn form<'a>() -> FormText<'a> {
        FormText {
            title: " Planning ",
            date: "2026-12-18",
            start: "09:30",
            end: "10:15",
            location: " Room 1 ",
            attendees: "ann@example.test; bob@example.test",
            body: "Agenda\n",
            all_day: false,
            until: "",
            repeat: None,
            repeat_until: None,
            reminder: None,
        }
    }

    #[test]
    fn a_form_becomes_an_event_with_utc_times_and_trimmed_text() {
        let event = new_event(&form()).unwrap();
        assert_eq!(event.subject, "Planning");
        assert_eq!(event.location, "Room 1");
        assert_eq!(event.body, "Agenda");
        assert_eq!(event.attendees, ["ann@example.test", "bob@example.test"]);
        // The times are the typed local ones, so they go back to the same text.
        let back = |time: DateTime<Utc>| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        };
        assert_eq!(back(event.start), "2026-12-18 09:30");
        assert_eq!(back(event.end), "2026-12-18 10:15");
        // Nobody to invite is fine.
        let alone = new_event(&FormText {
            attendees: "  ",
            ..form()
        })
        .unwrap();
        assert!(alone.attendees.is_empty());
    }

    #[test]
    fn a_form_with_a_problem_says_what_it_is() {
        let problem = |form: FormText| new_event(&form).unwrap_err();
        assert_eq!(
            problem(FormText {
                title: "  ",
                ..form()
            }),
            "Add a title"
        );
        assert!(
            problem(FormText {
                date: "18/12/2026",
                ..form()
            })
            .contains("date")
        );
        assert!(
            problem(FormText {
                start: "9.30",
                ..form()
            })
            .contains("start")
        );
        assert!(
            problem(FormText {
                end: "25:00",
                ..form()
            })
            .contains("end")
        );
        assert!(
            problem(FormText {
                end: "09:30",
                ..form()
            })
            .contains("after the start")
        );
        assert!(
            problem(FormText {
                end: "08:00",
                ..form()
            })
            .contains("after the start")
        );
        assert!(
            problem(FormText {
                attendees: "ann",
                ..form()
            })
            .contains("not an email")
        );
    }

    #[test]
    fn the_form_starts_at_the_next_hour_today_and_at_nine_on_another_day() {
        let now = NaiveDate::from_ymd_opt(2026, 12, 17)
            .unwrap()
            .and_hms_opt(14, 20, 0)
            .unwrap();
        let today = now.date();
        assert_eq!(
            form_defaults(now, today),
            ("2026-12-17".into(), "15:00".into(), "16:00".into())
        );
        let tomorrow = today + Duration::days(1);
        assert_eq!(
            form_defaults(now, tomorrow),
            ("2026-12-18".into(), "09:00".into(), "10:00".into())
        );
        // Late in the evening the end still falls on the same day.
        let late = today.and_hms_opt(23, 30, 0).unwrap();
        assert_eq!(
            form_defaults(late, today),
            ("2026-12-17".into(), "22:00".into(), "23:00".into())
        );
    }

    fn info(
        id: &str,
        name: &str,
        default: bool,
        mine: bool,
        color: Option<&str>,
    ) -> graph::CalendarInfo {
        graph::CalendarInfo {
            id: id.into(),
            name: name.into(),
            color: color.map(str::to_owned),
            can_edit: mine,
            is_default: default,
            mine,
        }
    }

    #[test]
    fn the_list_has_the_default_first_then_own_shared_and_groups_and_only_the_default_shows() {
        let catalog = CalendarCatalog {
            calendars: vec![
                info("s", "Shared by Ann", false, false, Some("#112233")),
                info("o", "Projects", false, true, None),
                info("d", "Calendar", true, true, Some("#0078d4")),
            ],
            groups: vec![graph::GroupInfo {
                id: "g".into(),
                name: "Product".into(),
            }],
        };
        let list = entries(&catalog);
        let names: Vec<&str> = list.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Calendar", "Projects", "Shared by Ann", "Product"]);
        let sections: Vec<Kind> = list.iter().map(|entry| entry.section).collect();
        assert_eq!(
            sections,
            [Kind::Mine, Kind::Mine, Kind::Shared, Kind::Organization]
        );
        assert_eq!(list[0].source, CalendarSource::Default);
        assert_eq!(list[1].source, CalendarSource::Calendar("o".into()));
        assert_eq!(list[3].source, CalendarSource::Group("g".into()));
        assert_eq!(
            list.iter().map(|entry| entry.checked).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        // The server's colour is used; without one the palette gives each position its own.
        assert_eq!(list[0].color, 0x0078d4);
        assert_eq!(list[2].color, 0x112233);
        assert_ne!(list[1].color, list[3].color);
        // Only what is shown is read, with its place in the list.
        assert_eq!(sources(&list), [(0, CalendarSource::Default)]);
    }

    #[test]
    fn an_empty_answer_leaves_the_default_calendar_and_a_bad_colour_falls_back() {
        assert_eq!(entries(&CalendarCatalog::default()), placeholder());
        assert_eq!(parse_color(Some("#zzzzzz"), 1), PALETTE[1]);
        assert_eq!(parse_color(Some("#ffffff"), 1), 0xffffff);
        assert_eq!(parse_color(None, PALETTE.len()), PALETTE[0]);
        // No default calendar in the answer: the first one still shows.
        let list = entries(&CalendarCatalog {
            calendars: vec![
                info("a", "A", false, true, None),
                info("b", "B", false, false, None),
            ],
            groups: Vec::new(),
        });
        assert_eq!(list.iter().filter(|entry| entry.checked).count(), 1);
        assert!(list[0].checked);
    }

    #[test]
    fn deleting_warns_only_when_the_owner_organized_a_meeting_with_people() {
        let detail = |organizer: bool, attendees: usize| {
            let people: Vec<_> = (0..attendees)
                .map(|n| serde_json::json!({"EmailAddress": {"Address": format!("p{n}@example.test")}}))
                .collect();
            let event: EventDetail = serde_json::from_value(serde_json::json!({
                "Id": "e", "IsOrganizer": organizer, "Attendees": people,
                "Start": {"DateTime": "2026-12-17T09:00:00.0000000", "TimeZone": "UTC"},
                "End": {"DateTime": "2026-12-17T10:00:00.0000000", "TimeZone": "UTC"},
            }))
            .unwrap();
            Detail::from_server(&event)
        };
        assert!(detail(true, 2).notifies);
        assert!(
            !detail(true, 0).notifies,
            "an event of one's own invites nobody"
        );
        assert!(
            !detail(false, 2).notifies,
            "an invitation from someone else tells nobody"
        );
        assert!(detail(false, 2).can_respond && !detail(true, 2).can_respond);
    }

    #[test]
    fn a_whole_day_form_runs_from_midnight_to_the_midnight_after_its_last_day() {
        let back = |time: DateTime<Utc>| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        };
        let event = new_event(&FormText {
            all_day: true,
            until: "2026-12-20",
            // The times are ignored for a whole-day event.
            start: "nonsense",
            ..form()
        })
        .unwrap();
        assert!(event.all_day);
        assert_eq!(back(event.start), "2026-12-18 00:00");
        assert_eq!(back(event.end), "2026-12-21 00:00");
        let one = new_event(&FormText {
            all_day: true,
            until: "2026-12-18",
            ..form()
        })
        .unwrap();
        assert_eq!(back(one.end), "2026-12-19 00:00");
        for (until, message) in [
            ("2026-12-17", "The last day must not be before the first"),
            ("soon", "The last day must look like 2026-12-18"),
        ] {
            let error = new_event(&FormText {
                all_day: true,
                until,
                ..form()
            })
            .unwrap_err();
            assert_eq!(error, message);
        }
    }

    #[test]
    fn the_guest_list_goes_only_when_the_addresses_changed_and_keeps_the_kinds() {
        let guest = |address: &str, kind: &str| Guest {
            address: address.into(),
            kind: kind.into(),
        };
        let before = [
            guest("ann@example.test", "Required"),
            guest("bob@example.test", "Optional"),
        ];
        let same = [
            "BOB@example.test".to_owned(),
            " ann@example.test".to_owned(),
        ];
        assert_eq!(
            guest_changes(&before, &same),
            None,
            "order and case do not count"
        );
        let now = [
            "ann@example.test".to_owned(),
            "cy@example.test".to_owned(),
            "cy@example.test".to_owned(),
        ];
        assert_eq!(
            guest_changes(&before, &now),
            Some(vec![
                guest("ann@example.test", "Required"),
                guest("cy@example.test", "Required")
            ])
        );
        let optional = ["bob@example.test".to_owned(), "dee@example.test".to_owned()];
        assert_eq!(
            guest_changes(&before, &optional).unwrap()[0],
            guest("bob@example.test", "Optional"),
            "a kept guest keeps its kind"
        );
        assert_eq!(
            guest_changes(&before, &[]),
            Some(Vec::new()),
            "no guests left is a list too"
        );
        assert_eq!(guest_changes(&[], &[]), None);
    }
}

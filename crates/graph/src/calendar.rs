//! The Outlook calendar over the Outlook REST API of the mail session: reading, answering an
//! invitation and creating an event.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::json;
use session::Method;

use crate::error::Result;
use crate::mail::{API, CALENDAR_SCOPE, MailAddress, MailBody, MailRecipient, OutlookMail, encode};

/// Pages followed for one range of days; a week holds far fewer events than `PAGE * PAGES`.
const PAGES: usize = 5;
const PAGE: usize = 100;
const FIELDS: &str = "Id,Subject,Start,End,IsAllDay,IsCancelled,Location,Organizer,ShowAs,SeriesMasterId,IsReminderOn,ReminderMinutesBeforeStart";
/// Times come back in UTC whatever zone each event was made in.
const PREFER_UTC: &str = "outlook.timezone=\"UTC\"";

/// A time as the REST API writes it: a local-looking text and the zone it is in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EventTime {
    pub date_time: String,
    pub time_zone: String,
}

impl EventTime {
    /// The instant, when the zone is UTC (it is, with `PREFER_UTC`).
    pub fn utc(&self) -> Option<DateTime<Utc>> {
        // `2026-12-17T09:00:00.0000000`: seven fraction digits.
        NaiveDateTime::parse_from_str(&self.date_time, "%Y-%m-%dT%H:%M:%S%.f")
            .ok()
            .map(|time| time.and_utc())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EventLocation {
    #[serde(default)]
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct CalendarEvent {
    pub id: String,
    #[serde(default)]
    pub subject: Option<String>,
    pub start: EventTime,
    pub end: EventTime,
    #[serde(default)]
    pub is_all_day: bool,
    #[serde(default)]
    pub is_cancelled: bool,
    #[serde(default)]
    pub location: Option<EventLocation>,
    #[serde(default)]
    pub organizer: Option<MailRecipient>,
    /// `Free`, `Tentative`, `Busy`, `Oof` or `WorkingElsewhere`.
    #[serde(default)]
    pub show_as: Option<String>,
    /// For an occurrence of a recurring event: the id of the series.
    #[serde(default)]
    pub series_master_id: Option<String>,
    #[serde(default)]
    pub is_reminder_on: bool,
    /// How long before the start the reminder rings.
    #[serde(default)]
    pub reminder_minutes_before_start: Option<i64>,
    /// Which calendar of the caller's list the event came from; set by whoever reads it.
    #[serde(skip)]
    pub calendar: usize,
}

/// The answer of one invitee (or of the mailbox owner): `None`, `Organizer`, `Accepted`,
/// `TentativelyAccepted`, `Declined` or `NotResponded`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ResponseStatus {
    #[serde(default)]
    pub response: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Attendee {
    pub email_address: MailAddress,
    /// `Required`, `Optional` or `Resource`.
    #[serde(default, rename = "Type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<ResponseStatus>,
}

/// One event in full: what the week view lists plus who is invited and what it says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct EventDetail {
    pub id: String,
    #[serde(default)]
    pub subject: Option<String>,
    pub start: EventTime,
    pub end: EventTime,
    #[serde(default)]
    pub is_all_day: bool,
    #[serde(default)]
    pub location: Option<EventLocation>,
    #[serde(default)]
    pub organizer: Option<MailRecipient>,
    #[serde(default)]
    pub show_as: Option<String>,
    #[serde(default)]
    pub attendees: Vec<Attendee>,
    #[serde(default)]
    pub body: Option<MailBody>,
    /// What the mailbox owner answered.
    #[serde(default)]
    pub response_status: Option<ResponseStatus>,
    #[serde(default)]
    pub is_organizer: Option<bool>,
}

/// An event to create in the mailbox owner's own calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEvent {
    pub subject: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub location: String,
    /// Addresses to invite; the server sends them the invitation when the event is saved.
    pub attendees: Vec<String>,
    pub body: String,
    /// A whole-day event: `start` is the local midnight that opens its first day and `end` the
    /// local midnight after its last.
    pub all_day: bool,
    /// For an update: `body` replaces the description. Off, the description is left alone (the text
    /// on show is flattened, so sending it back would lose the formatting).
    pub body_changed: bool,
    /// A new event that repeats.
    pub repeat: Option<Repeat>,
    /// A new event with a reminder this many minutes before it starts; `None` for no reminder.
    pub reminder: Option<u32>,
}

/// How often a new event comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    Day,
    Week,
    Month,
    Year,
}

/// A series: `every` day, week, month or year from the day of the event, up to `until` (included)
/// or without an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    pub every: Every,
    pub until: Option<chrono::NaiveDate>,
}

/// The `Recurrence` of a new event that repeats, from the local day it starts on.
// ponytail: every 1 day/week/month/year on the day of the event; no "every other week" or "first
// Monday of the month" (the REST pattern has them).
fn recurrence_json(event: &NewEvent, repeat: &Repeat) -> serde_json::Value {
    use chrono::Datelike;
    let first = event.start.with_timezone(&chrono::Local).date_naive();
    let weekday = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ][first.weekday().num_days_from_monday() as usize];
    let pattern = match repeat.every {
        Every::Day => json!({ "Type": "Daily", "Interval": 1 }),
        Every::Week => json!({
            "Type": "Weekly", "Interval": 1, "DaysOfWeek": [weekday], "FirstDayOfWeek": "Monday"
        }),
        Every::Month => json!({
            "Type": "AbsoluteMonthly", "Interval": 1, "DayOfMonth": first.day()
        }),
        Every::Year => json!({
            "Type": "AbsoluteYearly", "Interval": 1, "DayOfMonth": first.day(),
            "Month": first.month()
        }),
    };
    let range = match repeat.until {
        Some(until) => json!({
            "Type": "EndDate", "StartDate": first.to_string(), "EndDate": until.to_string()
        }),
        None => json!({ "Type": "NoEnd", "StartDate": first.to_string() }),
    };
    json!({ "Pattern": pattern, "Range": range })
}

fn utc_text(time: DateTime<Utc>) -> serde_json::Value {
    json!({ "DateTime": time.format("%Y-%m-%dT%H:%M:%S").to_string(), "TimeZone": "UTC" })
}

/// The IANA name of the machine's time zone (`Europe/Rome`), from the `/etc/localtime` link;
/// `UTC` when it cannot be read.
// ponytail: Linux only, like the app; a whole-day event needs midnights in a named zone.
fn local_zone() -> String {
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|target| {
            let target = target.to_string_lossy().into_owned();
            target
                .split_once("zoneinfo/")
                .map(|(_, name)| name.to_owned())
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "UTC".into())
}

/// `Start` and `End` of an event. A whole-day one is the local dates at midnight in the machine's
/// zone, the form the server wants; any other is the instants in UTC.
fn when_json(event: &NewEvent, zone: &str) -> (serde_json::Value, serde_json::Value) {
    // A series needs its start in a named zone, or its first day would be the UTC one.
    if event.repeat.is_some() && !event.all_day {
        let wall = |time: DateTime<Utc>| {
            let local = time.with_timezone(&chrono::Local).naive_local();
            json!({ "DateTime": local.format("%Y-%m-%dT%H:%M:%S").to_string(), "TimeZone": zone })
        };
        return (wall(event.start), wall(event.end));
    }
    if event.all_day {
        let day = |time: DateTime<Utc>| {
            let date = time.with_timezone(&chrono::Local).date_naive();
            json!({ "DateTime": format!("{date}T00:00:00"), "TimeZone": zone })
        };
        (day(event.start), day(event.end))
    } else {
        (utc_text(event.start), utc_text(event.end))
    }
}

pub(crate) fn new_event_body(event: &NewEvent) -> serde_json::Value {
    let (start, end) = when_json(event, &local_zone());
    let mut body = json!({
        "Subject": event.subject,
        "Start": start,
        "End": end,
    });
    if event.all_day {
        body["IsAllDay"] = json!(true);
    }
    if let Some(repeat) = &event.repeat {
        body["Recurrence"] = recurrence_json(event, repeat);
    }
    match event.reminder {
        Some(minutes) => {
            body["IsReminderOn"] = json!(true);
            body["ReminderMinutesBeforeStart"] = json!(minutes);
        }
        None => body["IsReminderOn"] = json!(false),
    }
    if !event.location.is_empty() {
        body["Location"] = json!({ "DisplayName": event.location });
    }
    if !event.body.is_empty() {
        body["Body"] = json!({ "ContentType": "Text", "Content": event.body });
    }
    if !event.attendees.is_empty() {
        body["Attendees"] = event
            .attendees
            .iter()
            .map(|address| json!({ "EmailAddress": { "Address": address }, "Type": "Required" }))
            .collect();
    }
    body
}

/// One guest of an event: the address and what the server calls the guest (`Required`, `Optional`
/// or `Resource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    pub address: String,
    pub kind: String,
}

/// The fields of an event that the form edits. The description goes only with `body_changed`. The guests go only with `guests`: a PATCH of `Attendees` replaces the whole list, and
/// the server sends invitations to the added and cancellations to the removed.
pub(crate) fn update_event_body(event: &NewEvent, guests: Option<&[Guest]>) -> serde_json::Value {
    let (start, end) = when_json(event, &local_zone());
    let mut body = json!({
        "Subject": event.subject,
        "IsAllDay": event.all_day,
        "Start": start,
        "End": end,
        // An empty name clears the place.
        "Location": { "DisplayName": event.location },
    });
    if event.body_changed {
        body["Body"] = json!({ "ContentType": "Text", "Content": event.body });
    }
    if let Some(guests) = guests {
        body["Attendees"] = guests
            .iter()
            .map(
                |guest| json!({ "EmailAddress": { "Address": guest.address }, "Type": guest.kind }),
            )
            .collect();
    }
    body
}

/// The times alone: moving an event leaves everything else as it is.
pub(crate) fn reschedule_body(start: DateTime<Utc>, end: DateTime<Utc>) -> serde_json::Value {
    json!({ "Start": utc_text(start), "End": utc_text(end) })
}

/// Where an event is created in `source`.
pub(crate) fn events_url_in(source: &CalendarSource) -> String {
    match source {
        CalendarSource::Default => format!("{API}/me/events"),
        CalendarSource::Calendar(id) => format!("{API}/me/calendars/{}/events", encode(id)),
        CalendarSource::Group(id) => format!("{API}/groups/{}/calendar/events", encode(id)),
    }
}

pub(crate) fn events_url() -> String {
    events_url_in(&CalendarSource::Default)
}

/// How the mailbox owner answers an invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rsvp {
    Accept,
    Tentative,
    Decline,
}

impl Rsvp {
    fn action(self) -> &'static str {
        match self {
            Rsvp::Accept => "accept",
            Rsvp::Tentative => "tentativelyaccept",
            Rsvp::Decline => "decline",
        }
    }
}

pub(crate) fn respond_url(id: &str, answer: Rsvp) -> String {
    format!("{}/{}", event_url(id), answer.action())
}

/// With `send_response` the organizer is told, as Outlook does by default. No `Comment` at all:
/// the server answers 400 to any comment (even an empty one) when `SendResponse` is false.
pub(crate) fn respond_body(send_response: bool) -> serde_json::Value {
    json!({ "SendResponse": send_response })
}

pub(crate) fn event_url(id: &str) -> String {
    format!("{API}/me/events/{}", encode(id))
}

/// Events of `from..to` with recurrences expanded, oldest first.
/// Where the events of a calendar are read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalendarSource {
    /// The default calendar of the mailbox.
    Default,
    /// Another calendar of the mailbox: one of its own or one shared with it. By id.
    Calendar(String),
    /// The calendar of a Microsoft 365 group the owner joined. By group id.
    Group(String),
}

pub(crate) fn view_url(source: &CalendarSource, from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let at = |time: DateTime<Utc>| encode(&time.to_rfc3339_opts(SecondsFormat::Secs, true));
    let base = match source {
        CalendarSource::Default => format!("{API}/me"),
        CalendarSource::Calendar(id) => format!("{API}/me/calendars/{}", encode(id)),
        CalendarSource::Group(id) => format!("{API}/groups/{}/calendar", encode(id)),
    };
    format!(
        "{base}/calendarview?startDateTime={}&endDateTime={}&$top={PAGE}&$orderby=Start/DateTime&$select={FIELDS}",
        at(from),
        at(to)
    )
}

pub(crate) fn calendar_view_url(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    view_url(&CalendarSource::Default, from, to)
}

/// A calendar the mailbox can read: its own, or one shared with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    /// `#rrggbb` when the server has one.
    pub color: Option<String>,
    pub can_edit: bool,
    pub is_default: bool,
    /// Owned by the mailbox itself; false for a calendar shared by someone else.
    pub mine: bool,
}

/// A Microsoft 365 group the owner joined, which has a calendar of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupInfo {
    pub id: String,
    pub name: String,
}

/// Every calendar the owner can pick from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalendarCatalog {
    pub calendars: Vec<CalendarInfo>,
    pub groups: Vec<GroupInfo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCalendar {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    hex_color: Option<String>,
    #[serde(default)]
    can_edit: bool,
    #[serde(default, rename = "IsDefaultCalendar")]
    is_default: bool,
    #[serde(default)]
    owner: Option<MailAddress>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawGroup {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

impl CalendarInfo {
    fn from_raw(raw: RawCalendar, me: &str) -> CalendarInfo {
        let owner = raw
            .owner
            .as_ref()
            .and_then(|owner| owner.address.as_deref())
            .unwrap_or("");
        CalendarInfo {
            mine: raw.is_default || owner.eq_ignore_ascii_case(me),
            id: raw.id,
            name: raw
                .name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Calendar".into()),
            color: raw
                .hex_color
                .filter(|color| color.len() == 7 && color.starts_with('#')),
            can_edit: raw.can_edit,
            is_default: raw.is_default,
        }
    }
}

pub(crate) fn calendars_url() -> String {
    format!("{API}/me/calendars?$top=100")
}

pub(crate) fn groups_url() -> String {
    format!("{API}/me/joinedgroups?$top=100")
}

impl OutlookMail {
    /// Answers an invitation; the server tells the organizer. A declined event leaves the
    /// calendar, an accepted or tentative one stays.
    pub async fn respond(&self, id: &str, answer: Rsvp) -> Result<()> {
        self.respond_with(id, answer, true).await
    }

    /// `respond`, choosing whether the organizer is told (the probe answers without telling).
    pub async fn respond_with(&self, id: &str, answer: Rsvp, send_response: bool) -> Result<()> {
        let url = respond_url(id, answer);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Post,
                &url,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
                Some(respond_body(send_response)),
            )
            .await?;
        Ok(())
    }

    /// Creates `event` in the default calendar and returns its id. With attendees the server
    /// sends the invitations.
    pub async fn create_event(&self, event: &NewEvent) -> Result<String> {
        self.create_event_in(&CalendarSource::Default, event).await
    }

    /// Changes the title, times and place of an event (`event.attendees` is not sent, `event.body`
    /// only with `body_changed`) and, with `guests`, replaces its guest list. The server tells the guests when the
    /// owner organized it.
    pub async fn update_event(
        &self,
        id: &str,
        event: &NewEvent,
        guests: Option<&[Guest]>,
    ) -> Result<()> {
        let url = event_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Patch,
                &url,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
                Some(update_event_body(event, guests)),
            )
            .await?;
        Ok(())
    }

    /// Moves a timed event to other times, changing nothing else.
    pub async fn reschedule_event(
        &self,
        id: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<()> {
        let url = event_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Patch,
                &url,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
                Some(reschedule_body(start, end)),
            )
            .await?;
        Ok(())
    }

    /// `create_event` in a calendar of the owner's choice.
    pub async fn create_event_in(
        &self,
        source: &CalendarSource,
        event: &NewEvent,
    ) -> Result<String> {
        let url = events_url_in(source);
        crate::mail::ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(
                Method::Post,
                &url,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
                Some(new_event_body(event)),
            )
            .await?;
        answer.body["Id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| crate::error::Error::Decode("the new event has no Id".into()))
    }

    /// Deletes an event of the owner's calendar (an attendee's copy leaves the calendar).
    pub async fn delete_event(&self, id: &str) -> Result<()> {
        let url = event_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Delete,
                &url,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
                None,
            )
            .await?;
        Ok(())
    }

    /// One event with its attendees and body.
    pub async fn event(&self, id: &str) -> Result<EventDetail> {
        let url = event_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        let mut request = session::Request::get(url);
        request
            .headers
            .push(("Prefer".to_owned(), PREFER_UTC.to_owned()));
        let answer = self
            .session
            .send(
                request,
                &session::Scope::new("https://outlook.office.com", CALENDAR_SCOPE),
            )
            .await?;
        Ok(serde_json::from_value(answer.body)?)
    }

    /// The calendars of the mailbox (own and shared) and the groups it joined. A tenant that
    /// does not let the owner list groups gives an empty group list, not an error.
    pub async fn calendars(&self) -> Result<CalendarCatalog> {
        // Three independent reads, asked together: one after the other they took 2 to 4 s live.
        let (calendars, groups_link) = (calendars_url(), groups_url());
        let (me, page, groups) = tokio::join!(
            self.my_address(),
            self.get_page_with::<RawCalendar>(&calendars, None, CALENDAR_SCOPE),
            self.get_page_with::<RawGroup>(&groups_link, None, CALENDAR_SCOPE),
        );
        let me = me.unwrap_or_default();
        let page = page?;
        let groups = match groups {
            Ok(page) => page.items,
            Err(_) => Vec::new(),
        };
        Ok(CalendarCatalog {
            calendars: page
                .items
                .into_iter()
                .map(|raw| CalendarInfo::from_raw(raw, &me))
                .collect(),
            groups: groups
                .into_iter()
                .map(|raw| GroupInfo {
                    name: raw
                        .display_name
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| "Group".into()),
                    id: raw.id,
                })
                .collect(),
        })
    }

    /// The events that touch `from..to` in the default calendar, recurrences expanded.
    pub async fn events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>> {
        self.events_in(&CalendarSource::Default, from, to).await
    }

    /// The events that touch `from..to` in one calendar (`calendarview`).
    pub async fn events_in(
        &self,
        source: &CalendarSource,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>> {
        let mut events = Vec::new();
        let mut link = view_url(source, from, to);
        for _ in 0..PAGES {
            let page = self
                .get_page_with::<CalendarEvent>(&link, Some(PREFER_UTC), CALENDAR_SCOPE)
                .await?;
            events.extend(page.items);
            match page.next_link {
                Some(next) => link = next,
                None => break,
            }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use serde_json::json;

    use super::*;
    use crate::mail::MailPage;

    #[test]
    fn the_range_is_one_encoded_calendar_view_url() {
        let from = Utc.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 21, 0, 0, 0).unwrap();
        let url = calendar_view_url(from, to);
        assert!(url.starts_with("https://outlook.office.com/api/v2.0/me/calendarview?"));
        assert!(
            url.contains("startDateTime=2026-12-14T00%3A00%3A00Z"),
            "{url}"
        );
        assert!(
            url.contains("endDateTime=2026-12-21T00%3A00%3A00Z"),
            "{url}"
        );
        assert!(crate::mail::ensure_outlook_url(&url).is_ok());
    }

    #[test]
    fn a_series_has_a_pattern_a_range_and_its_start_in_a_named_zone() {
        use chrono::{Local, NaiveDate, TimeZone};

        // Friday 18 December 2026 at 09:00, local.
        let at = |hour| {
            Local
                .with_ymd_and_hms(2026, 12, 18, hour, 0, 0)
                .unwrap()
                .with_timezone(&Utc)
        };
        let mut event = NewEvent {
            subject: "Weekly".into(),
            start: at(9),
            end: at(10),
            location: String::new(),
            attendees: Vec::new(),
            body: String::new(),
            all_day: false,
            body_changed: false,
            repeat: Some(Repeat {
                every: Every::Week,
                until: None,
            }),
            reminder: Some(15),
        };
        let body = new_event_body(&event);
        assert_eq!(
            body["Recurrence"],
            json!({
                "Pattern": {"Type": "Weekly", "Interval": 1, "DaysOfWeek": ["Friday"],
                            "FirstDayOfWeek": "Monday"},
                "Range": {"Type": "NoEnd", "StartDate": "2026-12-18"},
            })
        );
        // The times are the local wall clock, with the zone of the machine.
        assert_eq!(body["Start"]["DateTime"], json!("2026-12-18T09:00:00"));
        assert_eq!(body["IsReminderOn"], json!(true));
        assert_eq!(body["ReminderMinutesBeforeStart"], json!(15));

        let until = NaiveDate::from_ymd_opt(2027, 3, 1);
        event.repeat = Some(Repeat {
            every: Every::Month,
            until,
        });
        assert_eq!(
            new_event_body(&event)["Recurrence"],
            json!({
                "Pattern": {"Type": "AbsoluteMonthly", "Interval": 1, "DayOfMonth": 18},
                "Range": {"Type": "EndDate", "StartDate": "2026-12-18", "EndDate": "2027-03-01"},
            })
        );
        event.repeat = Some(Repeat {
            every: Every::Year,
            until: None,
        });
        assert_eq!(
            new_event_body(&event)["Recurrence"]["Pattern"],
            json!({"Type": "AbsoluteYearly", "Interval": 1, "DayOfMonth": 18, "Month": 12})
        );
        event.repeat = Some(Repeat {
            every: Every::Day,
            until: None,
        });
        assert_eq!(
            new_event_body(&event)["Recurrence"]["Pattern"],
            json!({"Type": "Daily", "Interval": 1})
        );
        // No series, no reminder: neither is asked for, and the reminder is turned off.
        event.repeat = None;
        event.reminder = None;
        let plain = new_event_body(&event);
        assert!(plain.get("Recurrence").is_none());
        assert_eq!(plain["IsReminderOn"], json!(false));
        assert_eq!(plain["Start"]["TimeZone"], json!("UTC"));
    }

    #[test]
    fn moving_sends_only_the_times_and_the_description_only_when_it_changed() {
        let start = Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap();
        assert_eq!(
            reschedule_body(start, end),
            json!({
                "Start": {"DateTime": "2026-12-18T09:00:00", "TimeZone": "UTC"},
                "End": {"DateTime": "2026-12-18T10:00:00", "TimeZone": "UTC"},
            })
        );
        let mut event = NewEvent {
            subject: "Plan".into(),
            start,
            end,
            location: String::new(),
            attendees: Vec::new(),
            body: "Agenda".into(),
            all_day: false,
            body_changed: false,
            repeat: None,
            reminder: None,
        };
        assert!(update_event_body(&event, None).get("Body").is_none());
        event.body_changed = true;
        assert_eq!(
            update_event_body(&event, None)["Body"],
            json!({"ContentType": "Text", "Content": "Agenda"})
        );
    }

    #[test]
    fn a_whole_day_event_goes_as_midnight_dates_in_the_named_zone() {
        use chrono::{Local, TimeZone};

        let midnight = |day: u32| {
            Local
                .with_ymd_and_hms(2026, 12, day, 0, 0, 0)
                .unwrap()
                .with_timezone(&Utc)
        };
        let event = NewEvent {
            subject: "Off".into(),
            start: midnight(18),
            end: midnight(20),
            location: String::new(),
            attendees: Vec::new(),
            body: String::new(),
            all_day: true,
            body_changed: false,
            repeat: None,
            reminder: None,
        };
        let (start, end) = when_json(&event, "Europe/Rome");
        assert_eq!(
            start,
            json!({"DateTime": "2026-12-18T00:00:00", "TimeZone": "Europe/Rome"})
        );
        assert_eq!(
            end,
            json!({"DateTime": "2026-12-20T00:00:00", "TimeZone": "Europe/Rome"})
        );
        assert_eq!(new_event_body(&event)["IsAllDay"], json!(true));
        assert_eq!(update_event_body(&event, None)["IsAllDay"], json!(true));
        // A timed event keeps UTC instants and sets no flag when created.
        let timed = NewEvent {
            all_day: false,
            ..event
        };
        assert!(new_event_body(&timed).get("IsAllDay").is_none());
        assert_eq!(when_json(&timed, "x").0["TimeZone"], json!("UTC"));
    }

    #[test]
    fn each_source_has_its_own_encoded_view_url() {
        let from = Utc.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap();
        let to = Utc.with_ymd_and_hms(2026, 12, 21, 0, 0, 0).unwrap();
        let calendar = view_url(&CalendarSource::Calendar("AAMk/x=".into()), from, to);
        assert!(
            calendar.starts_with("https://outlook.office.com/api/v2.0/me/calendars/AAMk"),
            "{calendar}"
        );
        assert!(
            calendar.contains("/calendarview?startDateTime="),
            "{calendar}"
        );
        assert!(
            !calendar.contains("AAMk/x="),
            "the id is encoded: {calendar}"
        );
        let group = view_url(&CalendarSource::Group("g-1".into()), from, to);
        assert!(
            group.starts_with(
                "https://outlook.office.com/api/v2.0/groups/g-1/calendar/calendarview?"
            ),
            "{group}"
        );
        for url in [&calendar, &group, &calendars_url(), &groups_url()] {
            assert!(crate::mail::ensure_outlook_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn calendars_are_mine_when_default_or_owned_and_shared_otherwise() {
        let raw =
            |value: serde_json::Value| -> RawCalendar { serde_json::from_value(value).unwrap() };
        let mine = CalendarInfo::from_raw(
            raw(
                json!({"Id": "1", "Name": "Calendar", "IsDefaultCalendar": true, "CanEdit": true,
                       "HexColor": "#0078d4", "Owner": {"Name": "Me", "Address": "x@example.test"}}),
            ),
            "me@example.test",
        );
        assert!(mine.mine && mine.is_default && mine.can_edit);
        assert_eq!(mine.color.as_deref(), Some("#0078d4"));
        let owned = CalendarInfo::from_raw(
            raw(json!({"Id": "2", "Name": "Projects", "Owner": {"Address": "ME@example.test"}})),
            "me@example.test",
        );
        assert!(owned.mine && !owned.is_default && !owned.can_edit);
        let shared = CalendarInfo::from_raw(
            raw(
                json!({"Id": "3", "Name": " ", "HexColor": "", "Owner": {"Address": "ann@example.test"}}),
            ),
            "me@example.test",
        );
        assert!(!shared.mine);
        assert_eq!(shared.name, "Calendar");
        assert_eq!(shared.color, None);
    }

    #[test]
    fn an_event_in_full_has_its_attendees_and_the_answer_of_each() {
        let detail: EventDetail = serde_json::from_value(json!({
            "Id": "e1", "Subject": "Planning", "IsOrganizer": false,
            "Start": {"DateTime": "2026-12-17T09:00:00.0000000", "TimeZone": "UTC"},
            "End": {"DateTime": "2026-12-17T10:00:00.0000000", "TimeZone": "UTC"},
            "ResponseStatus": {"Response": "Accepted", "Time": "2026-12-01T08:00:00Z"},
            "Attendees": [
                {"Type": "Required", "Status": {"Response": "Accepted"},
                 "EmailAddress": {"Name": "Ann", "Address": "ann@example.test"}},
                {"Type": "Optional", "EmailAddress": {"Address": "bob@example.test"}}
            ],
            "Body": {"ContentType": "HTML", "Content": "<p>Agenda</p>"}
        }))
        .unwrap();
        assert_eq!(detail.attendees.len(), 2);
        assert_eq!(detail.attendees[0].kind.as_deref(), Some("Required"));
        assert_eq!(
            detail.attendees[0]
                .status
                .as_ref()
                .and_then(|s| s.response.as_deref()),
            Some("Accepted")
        );
        assert!(detail.attendees[1].status.is_none());
        assert_eq!(
            detail.response_status.unwrap().response.as_deref(),
            Some("Accepted")
        );
        assert_eq!(detail.body.unwrap().content, "<p>Agenda</p>");
        let url = event_url("AAMk/x=");
        assert!(
            url.starts_with("https://outlook.office.com/api/v2.0/me/events/AAMk"),
            "{url}"
        );
        assert!(!url.contains("AAMk/x="), "the id is encoded: {url}");
        assert!(crate::mail::ensure_outlook_url(&url).is_ok());
    }

    #[test]
    fn a_new_event_body_has_utc_times_and_only_what_was_filled_in() {
        use chrono::TimeZone;

        let mut event = NewEvent {
            subject: "Plan".into(),
            start: Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 12, 18, 9, 30, 0).unwrap(),
            location: String::new(),
            attendees: Vec::new(),
            body: String::new(),
            all_day: false,
            body_changed: false,
            repeat: None,
            reminder: None,
        };
        assert_eq!(
            new_event_body(&event),
            json!({
                "Subject": "Plan",
                "IsReminderOn": false,
                "Start": {"DateTime": "2026-12-18T09:00:00", "TimeZone": "UTC"},
                "End": {"DateTime": "2026-12-18T09:30:00", "TimeZone": "UTC"},
            })
        );
        event.location = "Room 1".into();
        event.body = "Agenda".into();
        event.attendees = vec!["ann@example.test".into(), "bob@example.test".into()];
        let body = new_event_body(&event);
        assert_eq!(body["Location"], json!({"DisplayName": "Room 1"}));
        assert_eq!(
            body["Body"],
            json!({"ContentType": "Text", "Content": "Agenda"})
        );
        assert_eq!(
            body["Attendees"],
            json!([
                {"EmailAddress": {"Address": "ann@example.test"}, "Type": "Required"},
                {"EmailAddress": {"Address": "bob@example.test"}, "Type": "Required"},
            ])
        );
        assert_eq!(
            events_url(),
            "https://outlook.office.com/api/v2.0/me/events"
        );
        assert!(crate::mail::ensure_outlook_url(&events_url()).is_ok());
        let other = events_url_in(&CalendarSource::Calendar("AAMk/x=".into()));
        assert!(
            other.starts_with("https://outlook.office.com/api/v2.0/me/calendars/AAMk"),
            "{other}"
        );
        assert!(
            other.ends_with("/events") && !other.contains("AAMk/x="),
            "{other}"
        );
        let update = NewEvent {
            subject: "Plan".into(),
            start: Utc.with_ymd_and_hms(2026, 12, 18, 9, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap(),
            location: String::new(),
            attendees: vec!["ann@example.test".into()],
            body: "kept out".into(),
            all_day: false,
            body_changed: false,
            repeat: None,
            reminder: None,
        };
        assert_eq!(
            update_event_body(&update, None),
            json!({
                "Subject": "Plan",
                "IsAllDay": false,
                "Start": {"DateTime": "2026-12-18T09:00:00", "TimeZone": "UTC"},
                "End": {"DateTime": "2026-12-18T10:00:00", "TimeZone": "UTC"},
                "Location": {"DisplayName": ""},
            })
        );
        // The guest list goes only when asked, as it is: the kinds stay, none is a valid list too.
        let guests = [
            Guest {
                address: "ann@example.test".into(),
                kind: "Required".into(),
            },
            Guest {
                address: "room@example.test".into(),
                kind: "Resource".into(),
            },
        ];
        assert_eq!(
            update_event_body(&update, Some(&guests))["Attendees"],
            json!([
                {"EmailAddress": {"Address": "ann@example.test"}, "Type": "Required"},
                {"EmailAddress": {"Address": "room@example.test"}, "Type": "Resource"},
            ])
        );
        assert_eq!(
            update_event_body(&update, Some(&[]))["Attendees"],
            json!([])
        );
        let group = events_url_in(&CalendarSource::Group("g-1".into()));
        assert_eq!(
            group,
            "https://outlook.office.com/api/v2.0/groups/g-1/calendar/events"
        );
        assert!(crate::mail::ensure_outlook_url(&other).is_ok());
    }

    #[test]
    fn an_answer_posts_to_the_action_of_its_event_and_tells_the_organizer() {
        for (answer, action) in [
            (Rsvp::Accept, "accept"),
            (Rsvp::Tentative, "tentativelyaccept"),
            (Rsvp::Decline, "decline"),
        ] {
            let url = respond_url("AAMk/x=", answer);
            assert!(url.ends_with(&format!("/{action}")), "{url}");
            assert!(
                url.starts_with("https://outlook.office.com/api/v2.0/me/events/AAMk"),
                "{url}"
            );
            assert!(!url.contains("AAMk/x="), "the id is encoded: {url}");
            assert!(crate::mail::ensure_outlook_url(&url).is_ok());
        }
        assert_eq!(respond_body(true), json!({"SendResponse": true}));
        assert_eq!(respond_body(false), json!({"SendResponse": false}));
    }

    #[test]
    fn events_parse_with_their_utc_times() {
        let page: MailPage<CalendarEvent> = MailPage::parse(json!({
            "value": [
                {"Id": "e1", "Subject": "Planning", "IsAllDay": false,
                 "Start": {"DateTime": "2026-12-17T09:00:00.0000000", "TimeZone": "UTC"},
                 "End": {"DateTime": "2026-12-17T10:30:00.0000000", "TimeZone": "UTC"},
                 "Location": {"DisplayName": "Room 4"},
                 "Organizer": {"EmailAddress": {"Name": "Ann", "Address": "ann@example.test"}},
                 "ShowAs": "Busy"},
                {"Id": "e2", "IsAllDay": true, "IsCancelled": true,
                 "Start": {"DateTime": "2026-12-18T00:00:00.0000000", "TimeZone": "UTC"},
                 "End": {"DateTime": "2026-12-19T00:00:00.0000000", "TimeZone": "UTC"}}
            ],
            "@odata.nextLink": "https://outlook.office.com/api/v2.0/me/calendarview?x=1"
        }))
        .unwrap();
        let first = &page.items[0];
        assert_eq!(first.subject.as_deref(), Some("Planning"));
        assert_eq!(
            first.start.utc(),
            Some(Utc.with_ymd_and_hms(2026, 12, 17, 9, 0, 0).unwrap())
        );
        assert_eq!(first.location.as_ref().unwrap().display_name, "Room 4");
        assert_eq!(first.show_as.as_deref(), Some("Busy"));
        let second = &page.items[1];
        assert!(second.is_all_day && second.is_cancelled && second.subject.is_none());
        assert!(page.next_link.is_some());
    }
}

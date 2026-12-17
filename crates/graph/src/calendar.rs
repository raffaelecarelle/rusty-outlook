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
const FIELDS: &str = "Id,Subject,Start,End,IsAllDay,IsCancelled,Location,Organizer,ShowAs";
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
}

fn utc_text(time: DateTime<Utc>) -> serde_json::Value {
    json!({ "DateTime": time.format("%Y-%m-%dT%H:%M:%S").to_string(), "TimeZone": "UTC" })
}

pub(crate) fn new_event_body(event: &NewEvent) -> serde_json::Value {
    let mut body = json!({
        "Subject": event.subject,
        "Start": utc_text(event.start),
        "End": utc_text(event.end),
    });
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

pub(crate) fn events_url() -> String {
    format!("{API}/me/events")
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
pub(crate) fn calendar_view_url(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let at = |time: DateTime<Utc>| encode(&time.to_rfc3339_opts(SecondsFormat::Secs, true));
    format!(
        "{API}/me/calendarview?startDateTime={}&endDateTime={}&$top={PAGE}&$orderby=Start/DateTime&$select={FIELDS}",
        at(from),
        at(to)
    )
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
        let url = events_url();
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

    /// The events that touch `from..to`, recurrences expanded (`calendarview`).
    pub async fn events(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<CalendarEvent>> {
        let mut events = Vec::new();
        let mut link = calendar_view_url(from, to);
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
        };
        assert_eq!(
            new_event_body(&event),
            json!({
                "Subject": "Plan",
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

//! The Outlook calendar, read only, over the Outlook REST API of the mail session.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::Deserialize;

use crate::error::Result;
use crate::mail::{API, CALENDAR_SCOPE, MailRecipient, OutlookMail, encode};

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

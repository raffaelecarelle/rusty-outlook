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

/// Folders whose new mail never rings: what the owner sent, threw away or filed on purpose.
// ponytail: by name, in English and Italian, as `organize::is_system_folder` does.
pub fn quiet_folder(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "sent items",
        "posta inviata",
        "elementi inviati",
        "deleted items",
        "posta eliminata",
        "elementi eliminati",
        "junk email",
        "posta indesiderata",
        "drafts",
        "bozze",
        "outbox",
        "posta in uscita",
        "archive",
        "archivio",
        "conversation history",
        "cronologia conversazioni",
        "notes",
        "note",
        "rss feeds",
        "feed rss",
        "trash",
        "sync issues",
        "problemi di sincronizzazione",
    ];
    NAMES.contains(&name.trim().to_lowercase().as_str())
}

/// The folders to read for new mail this round, with the place to name in the notification:
/// the Inbox always (no place), any other folder, subfolders included, only when its unread
/// count rose since the last round (a server rule filed mail there). The first sight of a
/// folder only records its count; `counts` keeps them. Quiet folders are skipped. A place is the
/// path under the Inbox ("Elco / Issues"), so same-named subfolders can be told apart.
pub fn to_watch(
    folders: &[store::MailFolderRecord],
    inbox: &str,
    counts: &mut std::collections::HashMap<String, u32>,
) -> Vec<(String, Option<String>)> {
    let mut watched = Vec::new();
    for folder in folders {
        let is_inbox = folder.id == inbox;
        if !is_inbox && quiet_folder(&folder.name) {
            continue;
        }
        let before = counts.insert(folder.id.clone(), folder.unread);
        let rose = before.is_some_and(|before| folder.unread > before);
        if is_inbox {
            watched.push((folder.id.clone(), None));
        } else if rose {
            watched.push((folder.id.clone(), Some(path_under(folders, inbox, folder))));
        }
    }
    watched
}

/// "Parent / Child" from the first folder under the Inbox down to `folder`.
fn path_under(
    folders: &[store::MailFolderRecord],
    inbox: &str,
    folder: &store::MailFolderRecord,
) -> String {
    let mut names = vec![folder.name.as_str()];
    let mut seen = HashSet::from([folder.id.as_str()]);
    let mut up = folder;
    while let Some(parent) = up
        .parent_id
        .as_deref()
        .filter(|parent| *parent != inbox)
        .and_then(|parent| folders.iter().find(|other| other.id == parent))
        .filter(|parent| seen.insert(parent.id.as_str()))
    {
        names.push(parent.name.as_str());
        up = parent;
    }
    names.reverse();
    names.join(" / ")
}

/// The notifications for unread messages of `folder` that came in since `since` (seconds) and
/// have not rung yet; `rung` keeps what did. One each for up to three, else a single one that
/// counts them. A message of a folder other than the Inbox says which folder in its text.
/// Returns title and text.
pub fn new_mail(
    rung: &mut HashSet<String>,
    since: i64,
    folder: Option<&str>,
    unread: &[store::MailMessageRecord],
) -> Vec<(String, String)> {
    let fresh: Vec<_> = unread
        .iter()
        .filter(|message| {
            !message.is_read
                && !message.is_draft
                && message.received_at >= since
                && rung.insert(message.id.clone())
        })
        .collect();
    let place = folder.map(|name| format!(" ({name})")).unwrap_or_default();
    if fresh.len() > 3 {
        return vec![(
            "New mail".into(),
            format!("{} new messages{place}", fresh.len()),
        )];
    }
    fresh
        .into_iter()
        .map(|message| {
            let from = message
                .from_name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .or_else(|| message.from_address.clone())
                .unwrap_or_else(|| "Unknown sender".into());
            let subject = if message.subject.trim().is_empty() {
                "(No subject)".to_owned()
            } else {
                message.subject.clone()
            };
            (format!("New mail from {from}"), format!("{subject}{place}"))
        })
        .collect()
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

    fn unread(id: &str) -> store::MailMessageRecord {
        store::MailMessageRecord {
            id: id.into(),
            subject: format!("subject {id}"),
            from_name: Some("Ann Example".into()),
            ..Default::default()
        }
    }

    fn folder(id: &str, name: &str, parent: &str, unread: u32) -> store::MailFolderRecord {
        store::MailFolderRecord {
            id: id.into(),
            name: name.into(),
            parent_id: Some(parent.into()),
            unread,
            total: 0,
        }
    }

    #[test]
    fn a_rise_in_a_subfolder_is_watched_and_named_by_its_path_under_the_inbox() {
        use std::collections::HashMap;
        let mut counts: HashMap<String, u32> = HashMap::new();
        let tree = |issues: u32| {
            vec![
                folder("inbox", "Inbox", "root", 0),
                folder("elco", "Elco", "inbox", 0),
                folder("elco-issues", "Issues", "elco", issues),
                folder("sf", "SFPackaging", "inbox", 0),
                folder("sf-issues", "Issues", "sf", 0),
            ]
        };
        // First sight only records the counts; the Inbox is always read, with no place.
        assert_eq!(
            super::to_watch(&tree(3), "inbox", &mut counts),
            [("inbox".to_owned(), None)]
        );
        // The same count again: nothing but the Inbox.
        assert_eq!(super::to_watch(&tree(3), "inbox", &mut counts).len(), 1);
        // One more unread in Elco / Issues: that folder is read, named with its parent, so it
        // cannot be mistaken for the Issues folder of another customer.
        assert_eq!(
            super::to_watch(&tree(4), "inbox", &mut counts),
            [
                ("inbox".to_owned(), None),
                ("elco-issues".to_owned(), Some("Elco / Issues".to_owned())),
            ]
        );
        // A fall and the same count after it ring nothing.
        assert_eq!(super::to_watch(&tree(2), "inbox", &mut counts).len(), 1);
        assert_eq!(super::to_watch(&tree(2), "inbox", &mut counts).len(), 1);
    }

    #[test]
    fn quiet_subfolders_and_folder_cycles_do_not_ring_or_loop() {
        use std::collections::HashMap;
        let mut counts: HashMap<String, u32> = HashMap::new();
        let tree = |unread: u32| {
            vec![
                folder("inbox", "Inbox", "root", 0),
                folder("junk", "Junk Email", "inbox", unread),
                folder("a", "A", "b", unread),
                folder("b", "B", "a", unread),
            ]
        };
        super::to_watch(&tree(0), "inbox", &mut counts);
        let watched = super::to_watch(&tree(5), "inbox", &mut counts);
        let ids: Vec<&str> = watched.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["inbox", "a", "b"], "junk is quiet, the cycle ends");
    }

    #[test]
    fn only_new_unread_messages_ring_once_and_many_make_one_notice() {
        let mut rung: HashSet<String> = HashSet::new();
        let at = |mut message: store::MailMessageRecord, seconds: i64| {
            message.received_at = seconds;
            message
        };
        let mut read = unread("read");
        read.is_read = true;
        let mut draft = unread("draft");
        draft.is_draft = true;
        // Received before `since` (100) does not ring; read ones and drafts do not either.
        let list = [
            at(unread("old"), 50),
            at(read, 200),
            at(draft, 200),
            at(unread("new"), 200),
        ];
        assert_eq!(
            super::new_mail(&mut rung, 100, None, &list),
            [(
                "New mail from Ann Example".to_owned(),
                "subject new".to_owned()
            )]
        );
        // The same message does not ring twice.
        assert!(super::new_mail(&mut rung, 100, None, &list).is_empty());
        // A folder other than the Inbox is named; many make one notice.
        let one = [at(unread("filed"), 300)];
        assert_eq!(
            super::new_mail(&mut rung, 100, Some("Projects"), &one),
            [(
                "New mail from Ann Example".to_owned(),
                "subject filed (Projects)".to_owned()
            )]
        );
        let many: Vec<_> = (0..5).map(|n| at(unread(&format!("m{n}")), 300)).collect();
        assert_eq!(
            super::new_mail(&mut rung, 100, Some("Projects"), &many),
            [(
                "New mail".to_owned(),
                "5 new messages (Projects)".to_owned()
            )]
        );
    }

    #[test]
    fn the_folders_the_owner_throws_or_files_away_stay_quiet() {
        assert!(super::quiet_folder("Junk Email"));
        assert!(super::quiet_folder(" Posta Inviata "));
        assert!(super::quiet_folder("Trash"));
        assert!(!super::quiet_folder("Inbox"));
        assert!(!super::quiet_folder("Projects"));
    }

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

//! Synthetic mailbox for `--demo`: no data from a real account.

use store::{MailFolderRecord, MailMessageRecord, Store};

use crate::sync::Bodies;

const FOLDERS: [&str; 5] = ["Inbox", "Drafts", "Sent Items", "Archive", "Deleted Items"];
const PEOPLE: [(&str, &str); 4] = [
    ("Ann Example", "ann@example.test"),
    ("Bob Sample", "bob@example.test"),
    ("Carla Demo", "carla@example.test"),
    ("Dan Fixture", "dan@example.test"),
];
const SUBJECTS: [&str; 6] = [
    "Weekly planning",
    "Invoice 2026-114",
    "Lunch on Thursday?",
    "Release notes draft",
    "Your account summary",
    "Re: design review",
];

pub fn fill(store: &Store, bodies: &Bodies) {
    let folders: Vec<MailFolderRecord> = FOLDERS
        .iter()
        .map(|name| MailFolderRecord {
            id: name.to_lowercase().replace(' ', "-"),
            name: (*name).to_owned(),
            parent_id: None,
            // Messages 0, 3, 6, … below are unread.
            unread: if *name == "Inbox" { 8 } else { 0 },
            total: 0,
        })
        .collect();
    store.replace_mail_folders(&folders).unwrap();
    let base = 1_797_400_000_i64; // 2026-12-16
    let messages: Vec<MailMessageRecord> = (0..24)
        .map(|index| {
            let (name, address) = PEOPLE[index % PEOPLE.len()];
            let subject = SUBJECTS[index % SUBJECTS.len()];
            MailMessageRecord {
                id: format!("demo-{index}"),
                folder_id: "inbox".into(),
                subject: format!("{subject} #{}", index + 1),
                preview: "This is demo text standing in for the first lines of a message. \
                          Nothing here comes from a real mailbox."
                    .into(),
                from_name: Some(name.into()),
                from_address: Some(address.into()),
                to_addresses: "you@example.test".into(),
                received_at: base - index as i64 * 5400,
                is_read: index % 3 != 0,
                has_attachments: index % 5 == 0,
                is_flagged: index % 7 == 2,
                is_draft: false,
                importance: None,
                conversation_id: None,
            }
        })
        .collect();
    store.apply_mail_changes(&messages, &[]).unwrap();
    let mut bodies = bodies.lock().unwrap();
    // The first message is HTML mail with a table signature, to see the formatting.
    if let Some(first) = messages.first() {
        let html = "<p>Hi,</p><p>this is <b>HTML</b> mail with <i>formatting</i> and a \
            <a href=\"https://example.com\">link</a>.</p><ul><li>first point</li><li>second \
            point</li></ul><blockquote>An older message, quoted.</blockquote><p>Thanks,</p>\
            <table><tr><td><b>Demo Sender</b><br>Demo role<br>Demo Company</td>\
            <td>Tel +00 000 0000<br><a href=\"mailto:demo@example.com\">demo@example.com</a>\
            </td></tr></table><img src=\"cid:demo-logo\" width=\"160\" height=\"32\">\
            <table><tr><td><table><tr><td>Newsletter row one</td></tr>\
            <tr><td><a href=\"https://example.com\">Read more</a></td></tr></table></td></tr></table>";
        // A picture as the sync thread hands it over: a data URL.
        let images = [("cid:demo-logo".to_owned(), "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAKAAAAAgCAMAAACioYPHAAAB41BMVEUac9BOk9r////7/P7j7fmkx+wvgNRHj9nl7/mMuOdQlNuSvOhLkdpEjNioyu3i7fn3+v3v9fvP4fWJt+YieNF2q+KBsuU7h9amyOzR4/Xy9/zr8vrL3/SPuugqfNPh7PiszO7B2fLt9Pvn8PpNktqdw+qcwurc6vcbdNCEtOX5+/3o8fq81vHN4PT2+v1JkNmQu+i+1/Hp8frz9/xUltt/seT8/f7w9vwne9Kvzu7m8PpBi9iYwOnf6/hKkNkdddD6/P4/iteMuedVl9x1q+Lx9vw8h9eKt+eLuOeuze5Oktr+/v7g7PgletJmod/D2vI9iNctf9R7ruSbwur2+f3s8/uawerW5vaWv+m91vFjoN/G3PNYmdyfxOt6reMid9GRvOjI3fMoe9JSldvC2vLk7/mAseVpo+Dk7vlGjdlupuF3rOOGteY2hNVAitfJ3vMgdtFdnN2hxesuf9T9/f6Xv+nO4fXK3/Stze5GjtnF2/M1hNWFtOZCi9iexOvT5PbH3PMjedJnot/0+PwwgNSVvulgnd58r+SHteYygdTe6/hlod/X5vYcdNArfdNhnt6nye3b6feOuudyqeIzgtW40/D1+PzQ4vW/2PFenN6ry+34+/2y0O/q8vq30/BXmNwkedJBvh10AAACt0lEQVRYw+2W6VcTMRTFH3cKFsVaRKQFhJYqYKmiRSuISl0QShFxAVzZCkhlc0ERRRE3QEXFfdc/1UmmLSWZOcxXz5n7Je+dm5v5nTaTDJElS5YsWRKVASbFlpnFunVIyk6UDaxPzNoA5PBio2OTM3dz3pa0FfKxdaUR/QKXu7CoeFuJkW8GsNTj8XjL4NvOAW0eTTs4YHliVoUGWLnTj6rArt2oqNYFlPw9Cor2eoOo2afvmwL08HF/6EAtA6xbsbJRc1Cr6lHIAQ/h8BF1aMgLhY/qAYr+MfiOs/5EuPEkGeVNAlITmiXACFq0KlrHAOuV1lOa1YbTOoCi366UndH6szhHRnmzgCXnOyTAtlAnr7qKLzDAi7iU9C7jigwo+lfRnWh7MnvJKG8WkPrQLwLGBgZZUYAhBtjjL0t515AnAUr+cHTVy2CQNw0YQVwFLHVous4BR/jWG8UYAxzHRCoWR0QCFP0bGF71KIO8acBO3Ew7Zm5xwNuTd1TH7SYGmJG2aAnuSoCin4UpXgf5guNGedOA9zAt/cV030b0ADMcsB59Ke8hBiRA0a90+nj9SD21ZlVAg7xpwMc6e5C6UU1DKOCAc+GOlPeE/cQCoOTPojbZd6qABnmzgP1P5bc4Rs8mn9NUF3FA8uJF0vOq+0EElHwX5pP9lApokDcLuKBzDsaIJkoXo80JwHjo5ZxmvcLrJRlQ9MecuW+0/i3bgwZ5k4Ddis5NogLO4x1bmwNSOZbj6rA0qjhbUtPSbhLRf49Wfsd9aCxki+jn1wRsVQ+VQBBVLLJyzDjaNcCPUSxTErChKQzbp4nPsKcds/n4oiVGJL9yQYE98DUIxzcOqJtfE5B/zQy6hK8ZFY4DUjF6U4BE099tP+zemR5KB0yoTsfP+enz//r9h/46Fo3ylixZsmTp/9E/AMycgISzHU8AAAAASUVORK5CYII=".to_owned())].into();
        let prepared = crate::prepare::prepare("HTML", html, &images).expect("demo html");
        bodies.insert(
            first.id.clone(),
            Ok(crate::sync::Body::html(
                crate::body::to_text("HTML", html),
                prepared,
                true,
            )),
        );
    }
    // The third message is a synthetic security notice in the style of shop-software mail:
    // a grey page, a white card with rounded corners, a coloured badge, a button and a footer.
    if let Some(card) = messages.get(2) {
        let html = "<html><body style=\"margin:0;padding:24px 0;background:#f2f4f7;\
            font-family:Arial,Helvetica,sans-serif;color:#2b3137\">\
            <table width=\"100%\" cellpadding=\"0\" cellspacing=\"0\"><tr><td align=\"center\">\
            <table width=\"600\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#ffffff;\
            border:1px solid #d9dee4;border-radius:8px\"><tr><td style=\"padding:32px 40px\">\
            <div style=\"font-size:12px;letter-spacing:1px;color:#6b7684\">DEMO SHOP SOFTWARE</div>\
            <h1 style=\"font-size:26px;margin:12px 0 8px 0\">Security Update</h1>\
            <span style=\"display:inline-block;background:#d8362b;color:#ffffff;font-size:12px;\
            padding:3px 10px;border-radius:10px\">Critical</span>\
            <p style=\"font-size:15px;line-height:22px;margin:20px 0\">A new version fixes a \
            problem found in the demo shop. Install it as soon as you can, then check the \
            <b>settings page</b> for anything left to do.</p>\
            <table cellpadding=\"0\" cellspacing=\"0\" style=\"width:100%;background:#f7f9fb;\
            border-left:4px solid #1f7ae0\"><tr><td style=\"padding:12px 16px;font-size:14px\">\
            Affected versions: 1.0 to 1.4. Fixed in 1.5.</td></tr></table>\
            <p style=\"margin:28px 0\"><a href=\"https://example.com/update\" style=\"display:inline-block;\
            background:#1f7ae0;color:#ffffff;text-decoration:none;font-weight:bold;\
            padding:12px 28px;border-radius:6px\">Read the update notes</a></p>\
            <hr style=\"border:0;border-top:1px solid #d9dee4\">\
            <p style=\"font-size:12px;color:#8a94a1\">You get this mail because the shop \
            address is registered. <a href=\"https://example.com/stop\">Unsubscribe</a></p>\
            </td></tr></table></td></tr></table></body></html>";
        let prepared =
            crate::prepare::prepare("HTML", html, &Default::default()).expect("demo html");
        bodies.insert(
            card.id.clone(),
            Ok(crate::sync::Body::html(
                crate::body::to_text("HTML", html),
                prepared,
                true,
            )),
        );
    }
    for message in messages
        .iter()
        .skip(1)
        .filter(|message| Some(&message.id) != messages.get(2).map(|card| &card.id))
    {
        bodies.insert(
            message.id.clone(),
            Ok(crate::sync::Body::from(format!(
                "Hi,\n\nthis is the body of \"{}\", written for the demo.\n\nIt has a few paragraphs so the \
                 reading pane has something to wrap and scroll. Nothing here comes from a real \
                 mailbox.\n\n- first point\n- second point\n\nThanks,\n{}",
                message.subject,
                message.from_name.as_deref().unwrap_or_default()
            ))),
        );
    }
}

/// Two files on every message that shows a paperclip in the list.
pub fn attachments(attachments: &crate::sync::Attachments) {
    let mut attachments = attachments.lock().unwrap();
    for index in (0..24).step_by(5) {
        let file = |id: &str, name: &str, content_type: &str, size| graph::MailAttachment {
            id: format!("demo-{index}-{id}"),
            name: name.into(),
            content_type: Some(content_type.into()),
            size,
            is_inline: false,
            kind: None,
        };
        attachments.insert(
            format!("demo-{index}"),
            vec![
                file("a", "Quarterly plan.pdf", "application/pdf", 482_000),
                file("b", "notes.txt", "text/plain", 1_200),
            ],
        );
    }
}

/// Synthetic events for the week of `monday`: meetings, three that overlap, an all-day one.
pub fn events(monday: chrono::NaiveDate) -> Vec<crate::calendar::Event> {
    use chrono::Duration;

    use crate::calendar::{Event, ShowAs};

    let at = |day: i64, hour: u32, minute: u32| {
        (monday + Duration::days(day))
            .and_hms_opt(hour, minute, 0)
            .unwrap_or_default()
    };
    let timed = |title: &str, start, end, location: &str, show_as| Event {
        id: format!("demo-event-{title}-{start}"),
        title: title.into(),
        start,
        end,
        all_day: false,
        location: location.into(),
        show_as,
        calendar: 0,
        // The organizer called the vendor off: it shows struck through.
        cancelled: title == "Vendor call",
        // The stand-up comes back every week.
        series: title
            .starts_with("Team stand-up")
            .then(|| "demo-series-standup".into()),
        reminder: Some(15),
    };
    vec![
        timed(
            "Team stand-up",
            at(0, 9, 30),
            at(0, 10, 0),
            "Teams",
            ShowAs::Busy,
        ),
        timed(
            "Design review",
            at(0, 14, 0),
            at(0, 15, 30),
            "Room 4",
            ShowAs::Busy,
        ),
        timed(
            "Budget check-in",
            at(1, 10, 0),
            at(1, 11, 0),
            "Room 2",
            ShowAs::Busy,
        ),
        timed(
            "Vendor call",
            at(1, 10, 30),
            at(1, 11, 30),
            "Teams",
            ShowAs::Tentative,
        ),
        timed(
            "1:1 with Ann",
            at(1, 10, 45),
            at(1, 11, 15),
            "",
            ShowAs::Busy,
        ),
        timed(
            "Lunch",
            at(2, 12, 30),
            at(2, 13, 30),
            "Canteen",
            ShowAs::Free,
        ),
        timed(
            "Release planning",
            at(2, 15, 0),
            at(2, 17, 0),
            "Room 1",
            ShowAs::Busy,
        ),
        timed(
            "Team stand-up",
            at(3, 9, 30),
            at(3, 10, 0),
            "Teams",
            ShowAs::Busy,
        ),
        timed(
            "Customer workshop",
            at(3, 13, 0),
            at(3, 16, 30),
            "Milan office",
            ShowAs::Elsewhere,
        ),
        timed("Retro", at(4, 11, 0), at(4, 12, 0), "Room 4", ShowAs::Busy),
        Event {
            id: "demo-event-holiday".into(),
            title: "Company holiday".into(),
            start: at(4, 0, 0),
            end: at(5, 0, 0),
            all_day: true,
            location: String::new(),
            show_as: ShowAs::Oof,
            calendar: 0,
            cancelled: false,
            series: None,
            reminder: None,
        },
    ]
}

/// The calendars of the demo mailbox: two of its own, one shared and two groups.
pub fn catalog() -> graph::CalendarCatalog {
    let info = |id: &str, name: &str, default, mine, color: &str| graph::CalendarInfo {
        id: id.into(),
        name: name.into(),
        color: Some(color.into()),
        can_edit: mine,
        is_default: default,
        mine,
    };
    let group = |id: &str, name: &str| graph::GroupInfo {
        id: id.into(),
        name: name.into(),
    };
    graph::CalendarCatalog {
        calendars: vec![
            info("demo-cal-0", "Calendar", true, true, "#479ef5"),
            info("demo-cal-1", "Family", false, true, "#e08a00"),
            info("demo-cal-2", "Ann Example", false, false, "#6bb700"),
        ],
        groups: vec![
            group("demo-group-1", "Product team"),
            group("demo-group-2", "Company events"),
        ],
    }
}

/// A few synthetic events of calendar `calendar` (not the first) for the week of `monday`.
pub fn events_of(monday: chrono::NaiveDate, calendar: usize) -> Vec<crate::calendar::Event> {
    use chrono::Duration;

    use crate::calendar::{Event, ShowAs};

    let at = |day: i64, hour: u32| {
        (monday + Duration::days(day))
            .and_hms_opt(hour, 0, 0)
            .unwrap_or_default()
    };
    let (title, day, hour, length) = match calendar {
        1 => ("Dentist", 1, 16, 1),
        2 => ("Ann: out of office", 2, 9, 4),
        3 => ("Product sync", 3, 11, 1),
        _ => ("All hands", 0, 14, 2),
    };
    vec![Event {
        id: format!("demo-event-{calendar}-{title}"),
        title: title.into(),
        start: at(day, hour),
        end: at(day, hour + length),
        all_day: false,
        location: String::new(),
        show_as: ShowAs::Busy,
        calendar,
        cancelled: false,
        series: None,
        reminder: None,
    }]
}

/// A synthetic detail for a demo event.
pub fn detail(event: &crate::calendar::Event) -> crate::calendar::Detail {
    use crate::calendar::{Detail, Invitee};

    let invitee = |name: &str, response, optional| Invitee {
        name: name.into(),
        address: format!(
            "{}@example.test",
            name.split(' ').next().unwrap_or("guest").to_lowercase()
        ),
        kind: if optional { "Optional" } else { "Required" }.into(),
        response,
        optional,
    };
    // The owner organized these two: no answer to give, but they can be edited and they invite.
    let own = matches!(event.title.as_str(), "Design review" | "Retro");
    Detail {
        organizer: if own { "You" } else { "Ann Example" }.into(),
        response: if own { "Organizer" } else { "No response" },
        attendees: vec![
            invitee("Ann Example", "Organizer", false),
            invitee("Bob Sample", "Accepted", false),
            invitee("Cy Placeholder", "Tentative", false),
            invitee("Dee Demo", "No response", true),
            invitee("Eli Fixture", "Declined", true),
        ],
        body: format!(
            "This is demo text for \"{}\".\n\nAgenda\n- Status\n- Open questions\n- Next steps",
            event.title
        ),
        can_respond: !own,
        notifies: own,
        body_editable: event.location != "Teams",
        link: (event.location == "Teams")
            .then(|| "https://teams.microsoft.com/l/meetup-join/demo".to_owned()),
    }
}

/// The directory of the demo organization, made up: people that are not contacts.
pub fn directory() -> Vec<graph::Contact> {
    let person = |name: &str, company: &str, title: &str| {
        let slug = name.to_lowercase().replace(' ', ".");
        graph::Contact {
            id: format!("people-demo-{slug}"),
            name: name.into(),
            company: company.into(),
            job_title: title.into(),
            emails: vec![format!("{slug}@example.test")],
            phones: vec![("Work", "+39 02 0000 0100".to_owned())],
        }
    };
    vec![
        person("Gus Directory", "Example Ltd", "Facilities"),
        person("Hal Colleague", "Example Ltd", "Finance"),
        person("Ida Teammate", "Example Ltd", "Engineering"),
    ]
}

/// The contacts of the demo mailbox, made up.
pub fn contacts() -> Vec<graph::Contact> {
    let person = |name: &str, company: &str, title: &str, phones: &[(&'static str, &str)]| {
        let slug = name.to_lowercase().replace(' ', ".");
        graph::Contact {
            id: format!("demo-{slug}"),
            name: name.into(),
            company: company.into(),
            job_title: title.into(),
            emails: vec![format!("{slug}@example.test")],
            phones: phones.iter().map(|(l, n)| (*l, (*n).to_owned())).collect(),
        }
    };
    vec![
        person(
            "Ann Example",
            "Example Ltd",
            "Head of purchasing",
            &[("Work", "+39 02 0000 0001"), ("Mobile", "+39 333 000 0001")],
        ),
        person(
            "Bob Sample",
            "Sample Co",
            "Account manager",
            &[("Mobile", "+39 333 000 0002")],
        ),
        person("Cy Placeholder", "Placeholder Inc", "", &[]),
        person(
            "Dee Demo",
            "Example Ltd",
            "Designer",
            &[("Work", "+39 02 0000 0004")],
        ),
        person("Eli Fixture", "", "", &[]),
        person(
            "Fay Mockup",
            "Mockup GmbH",
            "CTO",
            &[("Work", "+49 30 000 0006"), ("Home", "+49 170 000 0006")],
        ),
    ]
}

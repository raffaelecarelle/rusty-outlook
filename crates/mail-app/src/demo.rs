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
    for message in &messages {
        bodies.insert(
            message.id.clone(),
            Ok(format!(
                "Hi,\n\nthis is the body of \"{}\", written for the demo.\n\nIt has a few paragraphs so the \
                 reading pane has something to wrap and scroll. Nothing here comes from a real \
                 mailbox.\n\n- first point\n- second point\n\nThanks,\n{}",
                message.subject,
                message.from_name.as_deref().unwrap_or_default()
            )),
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

//! Keeps the local mail cache (`store`) in step with an Outlook mailbox: the folder list, and
//! per folder a delta sync whose link is kept in the store.

use graph::{MailFolder, MailMessage, MailPage, OutlookMail};
use store::{MailFolderRecord, MailMessageRecord, Store};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Mail(#[from] graph::Error),
    #[error(transparent)]
    Store(#[from] store::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Where mail comes from; [`OutlookMail`] in the app, a fake in tests.
#[allow(async_fn_in_trait)]
pub trait MailSource {
    async fn folders(&self) -> graph::Result<Vec<MailFolder>>;
    async fn inbox_id(&self) -> graph::Result<String>;
    async fn delta(&self, folder: &str) -> graph::Result<MailPage<MailMessage>>;
    async fn delta_at(&self, link: &str) -> graph::Result<MailPage<MailMessage>>;
}

impl MailSource for OutlookMail {
    async fn folders(&self) -> graph::Result<Vec<MailFolder>> {
        OutlookMail::folders(self).await
    }
    async fn inbox_id(&self) -> graph::Result<String> {
        OutlookMail::inbox_id(self).await
    }
    async fn delta(&self, folder: &str) -> graph::Result<MailPage<MailMessage>> {
        OutlookMail::delta(self, folder).await
    }
    async fn delta_at(&self, link: &str) -> graph::Result<MailPage<MailMessage>> {
        OutlookMail::delta_at(self, link).await
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub upserted: usize,
    pub removed: usize,
    /// The folder was read from scratch, not from a saved delta link.
    pub full: bool,
}

pub async fn sync_folders(source: &impl MailSource, store: &Store) -> Result<usize> {
    let folders = source.folders().await?;
    let inbox = source.inbox_id().await?;
    let mut records: Vec<MailFolderRecord> = folders
        .into_iter()
        .filter(|folder| !folder.is_hidden)
        .map(|folder| MailFolderRecord {
            id: folder.id,
            name: folder.display_name,
            parent_id: folder.parent_folder_id,
            unread: folder.unread_item_count,
            total: folder.total_item_count,
        })
        .collect();
    // The Inbox first, the rest in the server's order.
    records.sort_by_key(|folder| folder.id != inbox);
    store.replace_mail_folders(&records)?;
    Ok(records.len())
}

/// One delta round of `folder_id`, which must be in the store (see [`sync_folders`]).
///
/// The first round of a folder walks the whole folder, newest first (a 20k inbox is about 200
/// pages), but it resumes where it stopped (see [`run`]).
// ponytail: narrow it with a `$filter` on ReceivedDateTime once the REST API is checked to allow
// that together with `Prefer: odata.track-changes`.
pub async fn sync_folder(
    source: &impl MailSource,
    store: &Store,
    folder_id: &str,
) -> Result<SyncReport> {
    if let Some(link) = store.mail_delta_link(folder_id)? {
        match run(source, store, folder_id, source.delta_at(&link).await).await {
            // The saved link was refused (expired or unknown to the server): start over.
            // Other failures (network, auth) keep the link and the cache.
            Err(Error::Mail(graph::Error::Session(session::Error::Api { status, .. })))
                if (400..500).contains(&status) && status != 401 && status != 429 =>
            {
                store.reset_mail_folder(folder_id)?;
            }
            other => return other,
        }
    }
    run(source, store, folder_id, source.delta(folder_id).await).await
}

async fn run(
    source: &impl MailSource,
    store: &Store,
    folder_id: &str,
    first: graph::Result<MailPage<MailMessage>>,
) -> Result<SyncReport> {
    let full = store.mail_delta_link(folder_id)?.is_none();
    let mut report = SyncReport {
        full,
        ..SyncReport::default()
    };
    let mut page = first?;
    loop {
        let (upserts, removed) = split(folder_id, std::mem::take(&mut page.items));
        store.apply_mail_changes(&upserts, &removed)?;
        report.upserted += upserts.len();
        report.removed += removed.len();
        let had_items = !upserts.is_empty() || !removed.is_empty();
        // Every link is a continuation token, so it is saved as soon as its page is stored: a
        // round cut short (a click on another folder, a network error, a restart) resumes at the
        // next page instead of walking a 20k folder again. Nothing awaits between the page's
        // write and this save, so a dropped future leaves them in step.
        if let Some(next) = page.next_link.take() {
            store.set_mail_delta_link(folder_id, Some(&next))?;
            page = source.delta_at(&next).await?;
        } else if let Some(link) = page.delta_link.take() {
            store.set_mail_delta_link(folder_id, Some(&link))?;
            if had_items {
                // The REST API hands out a delta link with items too (checked live); only an
                // empty page is the end of the round.
                page = source.delta_at(&link).await?;
            } else {
                return Ok(report);
            }
        } else {
            return Ok(report);
        }
    }
}

fn split(folder_id: &str, items: Vec<MailMessage>) -> (Vec<MailMessageRecord>, Vec<String>) {
    let mut upserts = Vec::new();
    let mut removed = Vec::new();
    for message in items {
        if message.is_removed() {
            removed.push(message.bare_id().to_owned());
        } else {
            upserts.push(record(folder_id, message));
        }
    }
    (upserts, removed)
}

/// A message found by a search as a cache record, in the folder it names; `None` when it
/// names none.
pub fn found_record(message: MailMessage) -> Option<MailMessageRecord> {
    let folder = message.parent_folder_id.clone()?;
    Some(record(&folder, message))
}

fn record(folder_id: &str, message: MailMessage) -> MailMessageRecord {
    let flagged = message.is_flagged();
    let draft = message.is_draft();
    let to: Vec<String> = message
        .to_recipients
        .iter()
        .filter_map(|recipient| recipient.email_address.address.clone())
        .collect();
    let (from_name, from_address) = message
        .from
        .map(|from| (from.email_address.name, from.email_address.address))
        .unwrap_or_default();
    MailMessageRecord {
        id: message.id,
        folder_id: folder_id.to_owned(),
        subject: message.subject.unwrap_or_default(),
        // One line for the list: previews carry line breaks and runs of spaces.
        preview: message
            .body_preview
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        from_name,
        from_address,
        to_addresses: to.join(", "),
        received_at: message
            .received_date_time
            .map_or(0, |time| time.timestamp()),
        is_read: message.is_read.unwrap_or(false),
        has_attachments: message.has_attachments.unwrap_or(false),
        is_flagged: flagged,
        is_draft: draft,
        importance: message.importance,
        conversation_id: message.conversation_id,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use serde_json::{Value, json};

    use super::*;

    fn message(id: &str, read: bool, at: &str) -> Value {
        json!({"Id": id, "Subject": format!("s {id}"), "IsRead": read, "ReceivedDateTime": at,
               "BodyPreview": "Hi\r\n\r\n  there ",
               "From": {"EmailAddress": {"Name": "Ann", "Address": "ann@example.test"}},
               "ToRecipients": [{"EmailAddress": {"Address": "me@example.test"}}]})
    }

    fn page(items: Vec<Value>, next: Option<&str>, delta: Option<&str>) -> MailPage<MailMessage> {
        MailPage {
            items: items
                .into_iter()
                .map(|item| serde_json::from_value(item).unwrap())
                .collect(),
            next_link: next.map(str::to_owned),
            delta_link: delta.map(str::to_owned),
        }
    }

    /// Answers by link; `delta(folder)` is the link "start".
    #[derive(Default)]
    struct Fake {
        pages: Mutex<HashMap<String, Vec<graph::Result<MailPage<MailMessage>>>>>,
        asked: Mutex<Vec<String>>,
    }

    impl Fake {
        fn on(&self, link: &str, answer: graph::Result<MailPage<MailMessage>>) {
            self.pages
                .lock()
                .unwrap()
                .entry(link.into())
                .or_default()
                .push(answer);
        }
        fn answer(&self, link: &str) -> graph::Result<MailPage<MailMessage>> {
            self.asked.lock().unwrap().push(link.into());
            self.pages.lock().unwrap().get_mut(link).unwrap().remove(0)
        }
    }

    impl MailSource for Fake {
        async fn inbox_id(&self) -> graph::Result<String> {
            Ok("inbox".into())
        }
        async fn folders(&self) -> graph::Result<Vec<MailFolder>> {
            Ok(serde_json::from_value(json!([
                {"Id": "archive", "DisplayName": "Archive"},
                {"Id": "inbox", "DisplayName": "Inbox", "UnreadItemCount": 1, "TotalItemCount": 2},
                {"Id": "h", "DisplayName": "Hidden", "IsHidden": true}
            ]))
            .unwrap())
        }
        async fn delta(&self, _: &str) -> graph::Result<MailPage<MailMessage>> {
            self.answer("start")
        }
        async fn delta_at(&self, link: &str) -> graph::Result<MailPage<MailMessage>> {
            self.answer(link)
        }
    }

    fn api_error(status: u16) -> graph::Error {
        graph::Error::Session(session::Error::api(status, "u", json!("x")))
    }

    async fn store_with_inbox(source: &Fake) -> Store {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(sync_folders(source, &store).await.unwrap(), 2);
        let ids: Vec<String> = store
            .mail_folders()
            .unwrap()
            .into_iter()
            .map(|f| f.id)
            .collect();
        assert_eq!(ids, ["inbox", "archive"]);
        store
    }

    const T1: &str = "2026-12-01T10:00:00Z";
    const T2: &str = "2026-12-02T10:00:00Z";

    // The real REST API (checked live): page one carries a delta link that is a continuation,
    // later pages carry next links, and only an empty page ends the round.
    #[tokio::test]
    async fn a_round_ends_at_the_empty_page_and_later_rounds_apply_changes() {
        let fake = Fake::default();
        let store = store_with_inbox(&fake).await;
        fake.on(
            "start",
            Ok(page(vec![message("a", false, T1)], None, Some("c1"))),
        );
        fake.on(
            "c1",
            Ok(page(vec![message("b", true, T2)], Some("p3"), None)),
        );
        fake.on("p3", Ok(page(vec![], None, Some("d1"))));
        let report = sync_folder(&fake, &store, "inbox").await.unwrap();
        assert_eq!(
            report,
            SyncReport {
                upserted: 2,
                removed: 0,
                full: true
            }
        );
        assert_eq!(
            store.mail_delta_link("inbox").unwrap().as_deref(),
            Some("d1")
        );
        let list = store.mail_messages("inbox", 10).unwrap();
        assert_eq!(list[0].id, "b");
        assert_eq!(list[1].from_address.as_deref(), Some("ann@example.test"));
        assert_eq!(list[1].to_addresses, "me@example.test");
        assert_eq!(list[1].preview, "Hi there");

        // Next round: "a" read, "b" deleted, then the empty page.
        fake.on(
            "d1",
            Ok(page(
                vec![
                    message("a", true, T1),
                    json!({"@odata.context": "c", "id": "Messages('b')", "reason": "deleted"}),
                ],
                None,
                Some("d2"),
            )),
        );
        fake.on("d2", Ok(page(vec![], None, Some("d3"))));
        let report = sync_folder(&fake, &store, "inbox").await.unwrap();
        assert_eq!(
            report,
            SyncReport {
                upserted: 1,
                removed: 1,
                full: false
            }
        );
        let list = store.mail_messages("inbox", 10).unwrap();
        assert_eq!((list.len(), list[0].is_read), (1, true));
        assert_eq!(
            store.mail_delta_link("inbox").unwrap().as_deref(),
            Some("d3")
        );

        // A quiet round is one request.
        fake.on("d3", Ok(page(vec![], None, Some("d4"))));
        let report = sync_folder(&fake, &store, "inbox").await.unwrap();
        assert_eq!(
            report,
            SyncReport {
                upserted: 0,
                removed: 0,
                full: false
            }
        );
    }

    #[tokio::test]
    async fn a_half_read_round_resumes_where_it_stopped() {
        let fake = Fake::default();
        let store = store_with_inbox(&fake).await;
        store.set_mail_delta_link("inbox", Some("d1")).unwrap();
        fake.on(
            "d1",
            Ok(page(vec![message("a", false, T1)], Some("p2"), None)),
        );
        fake.on("p2", Err(api_error(503)));
        assert!(sync_folder(&fake, &store, "inbox").await.is_err());
        // The page that arrived is stored and the link points at the one that failed.
        assert_eq!(store.mail_message_count("inbox").unwrap(), 1);
        assert_eq!(
            store.mail_delta_link("inbox").unwrap().as_deref(),
            Some("p2")
        );

        // Later: the rest, without asking for d1 again.
        fake.on(
            "p2",
            Ok(page(vec![message("b", true, T2)], None, Some("d2"))),
        );
        fake.on("d2", Ok(page(vec![], None, Some("d3"))));
        let report = sync_folder(&fake, &store, "inbox").await.unwrap();
        assert_eq!(report.upserted, 1);
        assert_eq!(store.mail_message_count("inbox").unwrap(), 2);
        assert_eq!(
            store.mail_delta_link("inbox").unwrap().as_deref(),
            Some("d3")
        );
        assert_eq!(*fake.asked.lock().unwrap(), ["d1", "p2", "p2", "d2"]);
    }

    #[tokio::test]
    async fn a_refused_link_restarts_from_scratch_but_a_network_error_does_not() {
        let fake = Fake::default();
        let store = store_with_inbox(&fake).await;
        store.set_mail_delta_link("inbox", Some("old")).unwrap();
        store
            .apply_mail_changes(
                &[MailMessageRecord {
                    id: "stale".into(),
                    folder_id: "inbox".into(),
                    ..Default::default()
                }],
                &[],
            )
            .unwrap();
        fake.on("old", Err(api_error(410)));
        fake.on(
            "start",
            Ok(page(vec![message("a", false, T1)], None, Some("e1"))),
        );
        fake.on("e1", Ok(page(vec![], None, Some("d1"))));
        let report = sync_folder(&fake, &store, "inbox").await.unwrap();
        assert!(report.full);
        assert_eq!(store.mail_message_count("inbox").unwrap(), 1);

        fake.on("d1", Err(api_error(503)));
        assert!(sync_folder(&fake, &store, "inbox").await.is_err());
        assert_eq!(
            store.mail_delta_link("inbox").unwrap().as_deref(),
            Some("d1")
        );
        assert_eq!(store.mail_message_count("inbox").unwrap(), 1);
    }

    #[test]
    fn a_found_message_lands_in_its_own_folder() {
        let mut item = message("a", false, T1);
        item["ParentFolderId"] = json!("archive");
        let record = found_record(serde_json::from_value(item).unwrap()).unwrap();
        assert_eq!(
            (record.id.as_str(), record.folder_id.as_str()),
            ("a", "archive")
        );
        assert!(found_record(serde_json::from_value(message("b", true, T2)).unwrap()).is_none());
    }
}

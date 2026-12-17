//! Outlook mail cache: folders with their delta links, and message list lines.

use rusqlite::types::Value;
use rusqlite::{OptionalExtension as _, params, params_from_iter};

use crate::error::Result;
use crate::store::Store;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailFolderRecord {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub unread: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MailMessageRecord {
    pub id: String,
    pub folder_id: String,
    pub subject: String,
    pub preview: String,
    pub from_name: Option<String>,
    pub from_address: Option<String>,
    pub to_addresses: String,
    /// Unix seconds.
    pub received_at: i64,
    pub is_read: bool,
    pub has_attachments: bool,
    /// Flagged for follow-up (a completed flag counts as not flagged).
    pub is_flagged: bool,
    /// A draft: it can be edited and sent from here.
    pub is_draft: bool,
    pub importance: Option<String>,
    pub conversation_id: Option<String>,
}

impl Store {
    /// Keeps the delta link of folders that stay; drops folders that are gone, with their messages.
    pub fn replace_mail_folders(&self, folders: &[MailFolderRecord]) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        {
            let mut upsert = transaction.prepare_cached(
                "INSERT INTO mail_folders (id, position, name, parent_id, unread, total)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET position = ?2, name = ?3, parent_id = ?4,
                                               unread = ?5, total = ?6",
            )?;
            for (position, folder) in folders.iter().enumerate() {
                upsert.execute(params![
                    folder.id,
                    position as i64,
                    folder.name,
                    folder.parent_id,
                    folder.unread,
                    folder.total
                ])?;
            }
        }
        let keep: Vec<&str> = folders.iter().map(|folder| folder.id.as_str()).collect();
        let mut gone = Vec::new();
        {
            let mut statement = transaction.prepare("SELECT id FROM mail_folders")?;
            for id in statement.query_map([], |row| row.get::<_, String>(0))? {
                let id = id?;
                if !keep.contains(&id.as_str()) {
                    gone.push(id);
                }
            }
        }
        for id in gone {
            transaction.execute("DELETE FROM mail_messages WHERE folder_id = ?1", [&id])?;
            transaction.execute("DELETE FROM mail_folders WHERE id = ?1", [&id])?;
        }
        Ok(transaction.commit()?)
    }

    pub fn mail_folders(&self) -> Result<Vec<MailFolderRecord>> {
        let connection = self.read()?;
        let mut statement = connection.prepare_cached(
            "SELECT id, name, parent_id, unread, total FROM mail_folders ORDER BY position",
        )?;
        Ok(statement
            .query_map([], |row| {
                Ok(MailFolderRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    parent_id: row.get(2)?,
                    unread: row.get(3)?,
                    total: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn mail_delta_link(&self, folder_id: &str) -> Result<Option<String>> {
        let connection = self.read()?;
        let mut statement =
            connection.prepare_cached("SELECT delta_link FROM mail_folders WHERE id = ?1")?;
        Ok(statement
            .query_row([folder_id], |row| row.get::<_, Option<String>>(0))
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?)
    }

    pub fn set_mail_delta_link(&self, folder_id: &str, link: Option<&str>) -> Result<()> {
        let connection = self.lock()?;
        connection.execute(
            "UPDATE mail_folders SET delta_link = ?2 WHERE id = ?1",
            params![folder_id, link],
        )?;
        Ok(())
    }

    /// Forget a folder's messages and delta link: the next sync starts from scratch.
    pub fn reset_mail_folder(&self, folder_id: &str) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        transaction.execute(
            "DELETE FROM mail_messages WHERE folder_id = ?1",
            [folder_id],
        )?;
        transaction.execute(
            "UPDATE mail_folders SET delta_link = NULL WHERE id = ?1",
            [folder_id],
        )?;
        Ok(transaction.commit()?)
    }

    /// One delta page: insert or update `upserts`, delete `removed`, in one transaction.
    pub fn apply_mail_changes(
        &self,
        upserts: &[MailMessageRecord],
        removed: &[String],
    ) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        {
            let mut upsert = transaction.prepare_cached(
                "INSERT INTO mail_messages (id, folder_id, subject, preview, from_name, from_address,
                                            to_addresses, received_at, is_read, has_attachments,
                                            importance, conversation_id, is_flagged, is_draft)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT(id) DO UPDATE SET folder_id = ?2, subject = ?3, preview = ?4,
                     from_name = ?5, from_address = ?6, to_addresses = ?7, received_at = ?8,
                     is_read = ?9, has_attachments = ?10, importance = ?11, conversation_id = ?12,
                     is_flagged = ?13, is_draft = ?14",
            )?;
            for message in upserts {
                upsert.execute(params![
                    message.id,
                    message.folder_id,
                    message.subject,
                    message.preview,
                    message.from_name,
                    message.from_address,
                    message.to_addresses,
                    message.received_at,
                    message.is_read,
                    message.has_attachments,
                    message.importance,
                    message.conversation_id,
                    message.is_flagged,
                    message.is_draft
                ])?;
            }
            let mut delete =
                transaction.prepare_cached("DELETE FROM mail_messages WHERE id = ?1")?;
            for id in removed {
                delete.execute([id])?;
            }
        }
        Ok(transaction.commit()?)
    }

    /// Sets the read flag of a cached message and moves its folder's unread count with it.
    /// False when the message is unknown or already in that state.
    pub fn set_mail_read(&self, id: &str, read: bool) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE mail_messages SET is_read = ?2 WHERE id = ?1 AND is_read <> ?2",
            params![id, read],
        )? > 0;
        if changed {
            transaction.execute(
                "UPDATE mail_folders SET unread = MAX(0, unread + ?2)
                 WHERE id = (SELECT folder_id FROM mail_messages WHERE id = ?1)",
                params![id, if read { -1 } else { 1 }],
            )?;
        }
        transaction.commit()?;
        Ok(changed)
    }

    /// Sets the flag of a cached message. False when the message is unknown or already in that
    /// state.
    pub fn set_mail_flag(&self, id: &str, flagged: bool) -> Result<bool> {
        let connection = self.lock()?;
        Ok(connection.execute(
            "UPDATE mail_messages SET is_flagged = ?2 WHERE id = ?1 AND is_flagged <> ?2",
            params![id, flagged],
        )? > 0)
    }

    /// Drops a message from the cache, taking it off its folder's unread count. False when it
    /// is not cached.
    pub fn remove_mail(&self, id: &str) -> Result<bool> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let row: Option<(String, bool)> = transaction
            .query_row(
                "SELECT folder_id, is_read FROM mail_messages WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((folder, read)) = row else {
            return Ok(false);
        };
        transaction.execute("DELETE FROM mail_messages WHERE id = ?1", [id])?;
        if !read {
            transaction.execute(
                "UPDATE mail_folders SET unread = MAX(0, unread - 1) WHERE id = ?1",
                [folder],
            )?;
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Newest first.
    pub fn mail_messages(&self, folder_id: &str, limit: usize) -> Result<Vec<MailMessageRecord>> {
        self.search_mail(folder_id, "", limit)
    }

    /// Newest first. Every word of `query` must appear, in any case, in the subject, the
    /// preview or the sender; an empty query lists the folder.
    // ponytail: a LIKE scan of one folder: it finds a word inside another (an FTS5 index would not)
    // and takes about 20 ms for 20 000 messages (see the test). SQLite folds case for ASCII only;
    // an FTS5 table would fold accents too, but its rowids do not survive a VACUUM, so it needs
    // its own content copy.
    pub fn search_mail(
        &self,
        folder_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MailMessageRecord>> {
        let mut sql = String::from(
            "SELECT id, folder_id, subject, preview, from_name, from_address, to_addresses,
                    received_at, is_read, has_attachments, importance, conversation_id,
                    is_flagged, is_draft
             FROM mail_messages WHERE folder_id = ?1",
        );
        let mut values = vec![
            Value::Text(folder_id.to_owned()),
            Value::Integer(limit as i64),
        ];
        for word in query.split_whitespace() {
            let pattern = word
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            values.push(Value::Text(format!("%{pattern}%")));
            let n = values.len();
            sql.push_str(&format!(
                " AND (subject LIKE ?{n} ESCAPE '\\' OR preview LIKE ?{n} ESCAPE '\\'
                      OR from_name LIKE ?{n} ESCAPE '\\' OR from_address LIKE ?{n} ESCAPE '\\')"
            ));
        }
        sql.push_str(" ORDER BY received_at DESC, id LIMIT ?2");
        let connection = self.read()?;
        let mut statement = connection.prepare(&sql)?;
        Ok(statement
            .query_map(params_from_iter(values), |row| {
                Ok(MailMessageRecord {
                    id: row.get(0)?,
                    folder_id: row.get(1)?,
                    subject: row.get(2)?,
                    preview: row.get(3)?,
                    from_name: row.get(4)?,
                    from_address: row.get(5)?,
                    to_addresses: row.get(6)?,
                    received_at: row.get(7)?,
                    is_read: row.get(8)?,
                    has_attachments: row.get(9)?,
                    importance: row.get(10)?,
                    conversation_id: row.get(11)?,
                    is_flagged: row.get(12)?,
                    is_draft: row.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The cached messages among `ids`, newest first.
    pub fn mail_messages_by_ids(&self, ids: &[String]) -> Result<Vec<MailMessageRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "SELECT id, folder_id, subject, preview, from_name, from_address, to_addresses,
                    received_at, is_read, has_attachments, importance, conversation_id,
                    is_flagged, is_draft
             FROM mail_messages WHERE id IN ({marks}) ORDER BY received_at DESC, id"
        );
        let connection = self.read()?;
        let mut statement = connection.prepare(&sql)?;
        Ok(statement
            .query_map(params_from_iter(ids), |row| {
                Ok(MailMessageRecord {
                    id: row.get(0)?,
                    folder_id: row.get(1)?,
                    subject: row.get(2)?,
                    preview: row.get(3)?,
                    from_name: row.get(4)?,
                    from_address: row.get(5)?,
                    to_addresses: row.get(6)?,
                    received_at: row.get(7)?,
                    is_read: row.get(8)?,
                    has_attachments: row.get(9)?,
                    importance: row.get(10)?,
                    conversation_id: row.get(11)?,
                    is_flagged: row.get(12)?,
                    is_draft: row.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn mail_message_count(&self, folder_id: &str) -> Result<u32> {
        let connection = self.read()?;
        Ok(connection.query_row(
            "SELECT COUNT(*) FROM mail_messages WHERE folder_id = ?1",
            [folder_id],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(id: &str) -> MailFolderRecord {
        MailFolderRecord {
            id: id.into(),
            name: id.to_uppercase(),
            parent_id: None,
            unread: 1,
            total: 2,
        }
    }

    fn message(id: &str, folder: &str, at: i64) -> MailMessageRecord {
        MailMessageRecord {
            id: id.into(),
            folder_id: folder.into(),
            subject: format!("subject {id}"),
            received_at: at,
            ..Default::default()
        }
    }

    #[test]
    fn folders_keep_their_delta_link_and_drop_when_gone() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_mail_folders(&[folder("a"), folder("b")])
            .unwrap();
        store
            .set_mail_delta_link("a", Some("https://x/delta?t=1"))
            .unwrap();
        store
            .apply_mail_changes(&[message("m1", "b", 10)], &[])
            .unwrap();

        store.replace_mail_folders(&[folder("a")]).unwrap();
        assert_eq!(store.mail_folders().unwrap().len(), 1);
        assert_eq!(
            store.mail_delta_link("a").unwrap().as_deref(),
            Some("https://x/delta?t=1")
        );
        assert_eq!(store.mail_delta_link("b").unwrap(), None);
        assert_eq!(store.mail_message_count("b").unwrap(), 0);
    }

    #[test]
    fn changes_upsert_delete_and_list_newest_first() {
        let store = Store::open_in_memory().unwrap();
        store.replace_mail_folders(&[folder("a")]).unwrap();
        store
            .apply_mail_changes(&[message("old", "a", 1), message("new", "a", 9)], &[])
            .unwrap();
        let mut read = message("old", "a", 1);
        read.is_read = true;
        store
            .apply_mail_changes(&[read], &["new".to_owned()])
            .unwrap();
        let list = store.mail_messages("a", 10).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].is_read);

        store.reset_mail_folder("a").unwrap();
        assert!(store.mail_messages("a", 10).unwrap().is_empty());
    }

    #[test]
    fn read_flag_moves_the_folder_unread_count() {
        let store = Store::open_in_memory().unwrap();
        let mut inbox = folder("a");
        inbox.unread = 1;
        store.replace_mail_folders(&[inbox]).unwrap();
        store
            .apply_mail_changes(&[message("m", "a", 1)], &[])
            .unwrap();
        let unread = |store: &Store| store.mail_folders().unwrap()[0].unread;

        assert!(store.set_mail_read("m", true).unwrap());
        assert_eq!(unread(&store), 0);
        assert!(!store.set_mail_read("m", true).unwrap());
        assert_eq!(unread(&store), 0);
        assert!(store.set_mail_read("m", false).unwrap());
        assert_eq!(unread(&store), 1);
        assert!(!store.set_mail_read("missing", true).unwrap());
    }

    #[test]
    fn search_needs_every_word_and_treats_wildcards_literally() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_mail_folders(&[folder("a"), folder("b")])
            .unwrap();
        let mut invoice = message("1", "a", 3);
        invoice.subject = "Invoice 100%".into();
        invoice.from_name = Some("Ann Example".into());
        let mut other = message("2", "a", 2);
        other.subject = "Invoice 1000".into();
        let mut elsewhere = message("3", "b", 1);
        elsewhere.subject = "Invoice 100%".into();
        store
            .apply_mail_changes(&[invoice, other, elsewhere], &[])
            .unwrap();
        let ids = |query: &str| -> Vec<String> {
            store
                .search_mail("a", query, 10)
                .unwrap()
                .into_iter()
                .map(|message| message.id)
                .collect()
        };

        assert_eq!(ids(""), ["1", "2"]);
        assert_eq!(ids("invoice"), ["1", "2"]);
        assert_eq!(ids("INVOICE ann"), ["1"]);
        assert_eq!(ids("100%"), ["1"]);
        assert_eq!(ids("_nvoice"), Vec::<String>::new());
        assert_eq!(ids("zzz"), Vec::<String>::new());
    }

    #[test]
    fn a_search_of_a_folder_of_20000_messages_answers_in_well_under_a_second() {
        let store = Store::open_in_memory().unwrap();
        store.replace_mail_folders(&[folder("a")]).unwrap();
        let messages: Vec<_> = (0..20_000)
            .map(|n| {
                let mut message = message(&format!("m{n}"), "a", n);
                message.preview = format!("some preview text of the message number {n}");
                message.from_name = Some(format!("Sender {}", n % 97));
                message.from_address = Some(format!("sender{}@example.test", n % 97));
                message
            })
            .collect();
        store.apply_mail_changes(&messages, &[]).unwrap();
        let started = std::time::Instant::now();
        // Two words that match nothing: the whole folder is scanned, the worst case.
        let hits = store.search_mail("a", "number zzzz", 200).unwrap();
        let elapsed = started.elapsed();
        assert!(hits.is_empty());
        // The scan is a LIKE over four columns; it took about 25 ms here in a debug build.
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
        println!("search of 20000 messages: {elapsed:?}");
    }

    #[test]
    fn removing_a_message_lowers_the_unread_count_only_when_unread() {
        let store = Store::open_in_memory().unwrap();
        let mut inbox = folder("a");
        inbox.unread = 1;
        store.replace_mail_folders(&[inbox]).unwrap();
        let mut read = message("r", "a", 2);
        read.is_read = true;
        store
            .apply_mail_changes(&[read, message("u", "a", 1)], &[])
            .unwrap();

        assert!(store.remove_mail("r").unwrap());
        assert_eq!(store.mail_folders().unwrap()[0].unread, 1);
        assert!(store.remove_mail("u").unwrap());
        assert_eq!(store.mail_folders().unwrap()[0].unread, 0);
        assert!(!store.remove_mail("u").unwrap());
        assert_eq!(store.mail_message_count("a").unwrap(), 0);
    }

    #[test]
    fn the_flag_is_kept_changed_and_reported_once() {
        let store = Store::open_in_memory().unwrap();
        store.replace_mail_folders(&[folder("inbox")]).unwrap();
        let message = MailMessageRecord {
            id: "m1".into(),
            folder_id: "inbox".into(),
            is_flagged: true,
            is_draft: true,
            ..Default::default()
        };
        store.apply_mail_changes(&[message.clone()], &[]).unwrap();
        assert!(store.mail_messages("inbox", 10).unwrap()[0].is_flagged);
        assert!(store.mail_messages("inbox", 10).unwrap()[0].is_draft);
        assert!(store.set_mail_flag("m1", false).unwrap());
        assert!(!store.set_mail_flag("m1", false).unwrap());
        assert!(!store.set_mail_flag("nope", true).unwrap());
        assert!(!store.mail_messages("inbox", 10).unwrap()[0].is_flagged);
        // A later delta page with the flag set again overwrites the cache.
        store.apply_mail_changes(&[message], &[]).unwrap();
        assert!(store.mail_messages("inbox", 10).unwrap()[0].is_flagged);
    }

    #[test]
    fn messages_are_found_by_id_across_folders_newest_first() {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_mail_folders(&[folder("inbox"), folder("archive")])
            .unwrap();
        let message = |id: &str, folder: &str, at: i64| MailMessageRecord {
            id: id.into(),
            folder_id: folder.into(),
            received_at: at,
            ..Default::default()
        };
        store
            .apply_mail_changes(
                &[
                    message("a", "inbox", 1),
                    message("b", "archive", 3),
                    message("c", "inbox", 2),
                ],
                &[],
            )
            .unwrap();
        let ids = |wanted: &[&str]| -> Vec<String> {
            let wanted: Vec<String> = wanted.iter().map(|s| s.to_string()).collect();
            store
                .mail_messages_by_ids(&wanted)
                .unwrap()
                .into_iter()
                .map(|m| m.id)
                .collect()
        };
        assert_eq!(ids(&["a", "b", "missing"]), ["b", "a"]);
        assert!(ids(&[]).is_empty());
    }
}

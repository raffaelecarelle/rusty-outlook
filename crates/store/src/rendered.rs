//! The permanent cache of opened mail: the body prepared for the layout engine and its plain
//! text, so a mail already read opens without the network.

use rusqlite::{OptionalExtension as _, params};

use crate::error::Result;
use crate::store::Store;

/// What the cache may weigh before the least recently used mail goes.
pub const RENDERED_CAP: u64 = 500 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// The document for the layout engine, pictures included as `data:` URLs.
    pub prepared: String,
    pub text: String,
    /// False while the pictures of the web are still missing (a mail prepared in advance).
    pub complete: bool,
}

impl Store {
    /// The cached mail, marked as used at `now` (unix seconds).
    pub fn rendered_get(&self, id: &str, now: i64) -> Result<Option<Rendered>> {
        let connection = self.lock()?;
        let row = connection
            .query_row(
                "SELECT prepared, text, complete FROM mail_rendered WHERE message_id = ?1",
                [id],
                |row| {
                    Ok(Rendered {
                        prepared: row.get(0)?,
                        text: row.get(1)?,
                        complete: row.get(2)?,
                    })
                },
            )
            .optional()?;
        if row.is_some() {
            connection.execute(
                "UPDATE mail_rendered SET last_used = ?2 WHERE message_id = ?1",
                params![id, now],
            )?;
        }
        Ok(row)
    }

    /// Stores (or replaces) the mail, then drops the least recently used others until the
    /// cache weighs at most `cap_bytes`. The row just written always stays.
    pub fn rendered_put(&self, id: &str, row: &Rendered, now: i64, cap_bytes: u64) -> Result<()> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let size = (row.prepared.len() + row.text.len()) as i64;
        transaction.execute(
            "INSERT INTO mail_rendered (message_id, prepared, text, complete, size, created_at, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(message_id) DO UPDATE SET prepared = ?2, text = ?3, complete = ?4,
                 size = ?5, last_used = ?6",
            params![id, row.prepared, row.text, row.complete, size, now],
        )?;
        let mut total: i64 = transaction.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM mail_rendered",
            [],
            |row| row.get(0),
        )?;
        while total > cap_bytes as i64 {
            let oldest: Option<(String, i64)> = transaction
                .query_row(
                    "SELECT message_id, size FROM mail_rendered WHERE message_id <> ?1
                     ORDER BY last_used ASC LIMIT 1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((oldest, weight)) = oldest else {
                break;
            };
            transaction.execute("DELETE FROM mail_rendered WHERE message_id = ?1", [oldest])?;
            total -= weight;
        }
        Ok(transaction.commit()?)
    }

    /// What the cache weighs, in bytes.
    pub fn rendered_bytes(&self) -> Result<u64> {
        let total: i64 = self.lock()?.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM mail_rendered",
            [],
            |row| row.get(0),
        )?;
        Ok(total as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::{MailFolderRecord, MailMessageRecord};
    use crate::store::Store;

    fn rendered(prepared: &str, text: &str, complete: bool) -> Rendered {
        Rendered {
            prepared: prepared.into(),
            text: text.into(),
            complete,
        }
    }

    fn store_with_message(folder: &str, id: &str) -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .replace_mail_folders(&[MailFolderRecord {
                id: folder.into(),
                name: folder.into(),
                parent_id: None,
                unread: 0,
                total: 1,
            }])
            .unwrap();
        store
            .apply_mail_changes(
                &[MailMessageRecord {
                    id: id.into(),
                    folder_id: folder.into(),
                    ..Default::default()
                }],
                &[],
            )
            .unwrap();
        store
    }

    #[test]
    fn put_then_get_round_trips_and_bumps_last_used() {
        let store = Store::open_in_memory().unwrap();
        let row = rendered("<p>x</p>", "x", true);
        store.rendered_put("m1", &row, 1, RENDERED_CAP).unwrap();
        assert_eq!(store.rendered_get("m1", 50).unwrap(), Some(row));
        let used: i64 = store
            .lock()
            .unwrap()
            .query_row(
                "SELECT last_used FROM mail_rendered WHERE message_id = 'm1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(used, 50);
        assert_eq!(store.rendered_get("missing", 51).unwrap(), None);
    }

    #[test]
    fn put_over_the_cap_evicts_the_oldest_but_not_the_new_row() {
        let store = Store::open_in_memory().unwrap();
        let row = rendered(&"p".repeat(40), &"t".repeat(20), true);
        for (id, now) in [("a", 1), ("b", 2), ("c", 3)] {
            store.rendered_put(id, &row, now, 100).unwrap();
        }
        assert_eq!(store.rendered_get("a", 4).unwrap(), None);
        assert_eq!(store.rendered_get("b", 4).unwrap(), None);
        assert!(store.rendered_get("c", 4).unwrap().is_some());
        assert_eq!(store.rendered_bytes().unwrap(), 60);
        // A single row bigger than the cap stays: it is the one being read.
        store
            .rendered_put("big", &rendered(&"p".repeat(500), "", true), 5, 100)
            .unwrap();
        assert!(store.rendered_get("big", 6).unwrap().is_some());
    }

    #[test]
    fn a_second_put_replaces_and_marks_complete() {
        let store = Store::open_in_memory().unwrap();
        store
            .rendered_put("m", &rendered("one", "a", false), 1, RENDERED_CAP)
            .unwrap();
        assert!(!store.rendered_get("m", 2).unwrap().unwrap().complete);
        store
            .rendered_put("m", &rendered("two!", "ab", true), 3, RENDERED_CAP)
            .unwrap();
        let row = store.rendered_get("m", 4).unwrap().unwrap();
        assert!(row.complete);
        assert_eq!(row.prepared, "two!");
        assert_eq!(store.rendered_bytes().unwrap(), 6);
    }

    #[test]
    fn deleting_the_message_deletes_its_rendered_row() {
        let store = store_with_message("f", "m1");
        store
            .rendered_put("m1", &rendered("x", "x", true), 1, RENDERED_CAP)
            .unwrap();
        assert!(store.remove_mail("m1").unwrap());
        assert_eq!(store.rendered_get("m1", 2).unwrap(), None);
    }

    #[test]
    fn a_dropped_folder_drops_its_rows() {
        let store = store_with_message("f", "m1");
        store
            .rendered_put("m1", &rendered("x", "x", true), 1, RENDERED_CAP)
            .unwrap();
        store
            .rendered_put("other", &rendered("y", "y", true), 1, RENDERED_CAP)
            .unwrap();
        store.replace_mail_folders(&[]).unwrap();
        assert_eq!(store.rendered_get("m1", 2).unwrap(), None);
        // A row of a message the cache never listed (a search hit) is not touched.
        assert!(store.rendered_get("other", 2).unwrap().is_some());
    }
}

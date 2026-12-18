use rusqlite::{Connection, Transaction};

use crate::error::{Error, Result};
use crate::search;

struct Migration {
    script: &'static str,
    after: Option<fn(&Transaction<'_>) -> Result<()>>,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        script: include_str!("migrations/0001_initial.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0002_delta_and_meta.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0003_previews_avatars_folders.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0004_images_and_search.sql"),
        after: Some(search::backfill),
    },
    Migration {
        script: include_str!("migrations/0005_team_layout.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0006_presence.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0007_sender_application.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0008_activity.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0009_muted.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0010_name_lookup_indexes.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0011_message_links.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0012_outbox_drafts.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0013_message_subject.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0014_folder_expanded.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0015_channel_tabs.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0016_channel_notifications.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0017_agents.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0018_agent_rich_proposals.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0019_messages_by_sender.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0020_call_events.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0021_recording_events.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0022_read_horizons.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0023_channel_mentions.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0024_message_importance.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0025_float_message_ids.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0026_channel_read_until.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0027_team_rights.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0028_chat_preview_at.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0029_departed_names.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0030_chat_time_without_departures.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0031_agent_meeting_proposals.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0032_external_people.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0033_full_chat_refresh_for_external_people.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0034_agent_proposal_subject.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0035_chat_picture.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0036_calendar_events.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0037_chat_history_by_link.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0038_chat_line_never_known.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0039_mail.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0040_mail_flag.sql"),
        after: Some(add_is_flagged),
    },
    Migration {
        script: include_str!("migrations/0041_mail_draft.sql"),
        after: Some(add_is_draft),
    },
    Migration {
        script: include_str!("migrations/0042_mail_rendered.sql"),
        after: None,
    },
    Migration {
        script: include_str!("migrations/0043_mail_rendered_margin.sql"),
        after: None,
    },
];

/// Adds a flag column to `mail_messages` unless it exists: a schema rewound to an older version
/// still has the table of a newer one, and SQLite has no `ADD COLUMN IF NOT EXISTS`.
fn add_mail_column(transaction: &Transaction<'_>, column: &str) -> Result<()> {
    let present: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('mail_messages') WHERE name = ?1",
        [column],
        |row| row.get(0),
    )?;
    if present == 0 {
        transaction.execute_batch(&format!(
            "ALTER TABLE mail_messages ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
        ))?;
    }
    Ok(())
}

fn add_is_flagged(transaction: &Transaction<'_>) -> Result<()> {
    add_mail_column(transaction, "is_flagged")
}

fn add_is_draft(transaction: &Transaction<'_>) -> Result<()> {
    add_mail_column(transaction, "is_draft")
}

pub fn latest_version() -> i64 {
    MIGRATIONS.len() as i64
}

pub fn migrate(connection: &mut Connection) -> Result<()> {
    let found: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found > latest_version() {
        return Err(Error::SchemaTooNew {
            found,
            supported: latest_version(),
        });
    }
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(found as usize) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(migration.script)?;
        if let Some(after) = migration.after {
            after(&transaction)?;
        }
        transaction.pragma_update(None, "user_version", index as i64 + 1)?;
        transaction.commit()?;
    }
    Ok(())
}

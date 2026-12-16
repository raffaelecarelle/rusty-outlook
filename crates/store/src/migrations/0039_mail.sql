-- Outlook mail cache. Bodies are not cached: they are read when a message is opened.
CREATE TABLE IF NOT EXISTS mail_folders (
    id TEXT PRIMARY KEY,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    parent_id TEXT,
    unread INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL DEFAULT 0,
    -- Link for the next delta round of this folder; NULL before the first full sync.
    delta_link TEXT
);

CREATE TABLE IF NOT EXISTS mail_messages (
    id TEXT PRIMARY KEY,
    folder_id TEXT NOT NULL REFERENCES mail_folders (id) ON DELETE CASCADE,
    subject TEXT NOT NULL DEFAULT '',
    preview TEXT NOT NULL DEFAULT '',
    from_name TEXT,
    from_address TEXT,
    to_addresses TEXT NOT NULL DEFAULT '',
    received_at INTEGER NOT NULL DEFAULT 0,
    is_read INTEGER NOT NULL DEFAULT 0,
    has_attachments INTEGER NOT NULL DEFAULT 0,
    importance TEXT,
    conversation_id TEXT
);

CREATE INDEX IF NOT EXISTS mail_messages_by_folder ON mail_messages (folder_id, received_at DESC);

-- The mail bodies already opened, prepared for the layout engine, kept for good so a mail
-- opens without the network. `size` is what the row weighs, for the cap; `last_used` decides
-- what goes first when the cap is reached. A row is dropped with its message (also when the
-- folder goes), see the trigger. A message the list never cached (a search hit) has a row but
-- no message: only the cap removes it.
CREATE TABLE IF NOT EXISTS mail_rendered (
    message_id TEXT PRIMARY KEY,
    prepared TEXT NOT NULL,
    text TEXT NOT NULL,
    complete INTEGER NOT NULL,
    size INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS mail_rendered_by_use ON mail_rendered (last_used);

CREATE TRIGGER IF NOT EXISTS mail_rendered_gone AFTER DELETE ON mail_messages
BEGIN
    DELETE FROM mail_rendered WHERE message_id = OLD.id;
END;

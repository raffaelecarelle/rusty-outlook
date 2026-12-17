-- Whether a message is a draft, so the app can offer to edit it. Cached rows do not know it, so
-- the mail cache (which the server can always rebuild) is emptied and the next sync reads every
-- folder again.
-- The column itself is added by `add_is_draft` (see migrations.rs), which skips a column that
-- is already there.
DELETE FROM mail_messages;
UPDATE mail_folders SET delta_link = NULL;

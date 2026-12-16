-- Flag state of a message. Cached rows do not know it, so the mail cache (which the server
-- can always rebuild) is emptied and the next sync reads every folder again.
ALTER TABLE mail_messages ADD COLUMN is_flagged INTEGER NOT NULL DEFAULT 0;
DELETE FROM mail_messages;
UPDATE mail_folders SET delta_link = NULL;

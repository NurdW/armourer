-- The apply step needs to know which request a backup belongs to, and whether it has already
-- been put back. Both are nullable because a backup taken by hand has neither.
ALTER TABLE backups ADD COLUMN request_id INTEGER REFERENCES requests(id);
ALTER TABLE backups ADD COLUMN restored_at TEXT;

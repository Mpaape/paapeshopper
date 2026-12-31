-- A token is of the person, who also opens the pages with it, or of one agent,
-- which never opens one and whose token ends by itself. The ones made before
-- are of the person.
ALTER TABLE tokens ADD COLUMN kind TEXT NOT NULL DEFAULT 'personal';
ALTER TABLE tokens ADD COLUMN expires_at TEXT;

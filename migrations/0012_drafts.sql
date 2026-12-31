-- What a person wants to sell, before any store has it.
CREATE TABLE sale_drafts (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    body_json TEXT NOT NULL,
    agent_id TEXT,
    agent_name TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX idx_drafts_person ON sale_drafts (person_id, updated_at DESC);

CREATE TABLE draft_photos (
    id TEXT PRIMARY KEY,
    draft_id TEXT NOT NULL REFERENCES sale_drafts (id) ON DELETE CASCADE,
    -- Written again here, without what the camera had put in the file.
    jpeg BLOB NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    by_agent INTEGER NOT NULL,
    -- NULL until the person looked at it.
    origin TEXT,
    added_at TEXT NOT NULL
);
CREATE INDEX idx_draft_photos ON draft_photos (draft_id, added_at, id);

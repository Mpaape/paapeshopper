-- A token is of the person, who also opens the pages with it, or of one agent,
-- which never opens one and whose token ends by itself. The ones made before
-- are of the person.
ALTER TABLE tokens ADD COLUMN kind TEXT NOT NULL DEFAULT 'personal';
ALTER TABLE tokens ADD COLUMN expires_at TEXT;

-- What an agent asked for and only the person confirms (ADR 0013). The line
-- outlives its content, so the amount and the store are on it.
CREATE TABLE action_requests (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    state TEXT NOT NULL,
    -- Digest of kind, store, listing and variant.
    identity TEXT NOT NULL,
    -- 1 while no equal request may be made, and until when; NULL is until
    -- something else is known of this one.
    held INTEGER NOT NULL,
    held_until TEXT,
    source_id TEXT NOT NULL,
    listing_id TEXT,
    currency TEXT NOT NULL,
    total_minor INTEGER NOT NULL CHECK (total_minor >= 0),
    digest TEXT NOT NULL,
    agent_id TEXT,
    agent_name TEXT,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    decided_at TEXT,
    runs_at TEXT,
    finished_at TEXT
);
CREATE INDEX idx_requests_person ON action_requests (person_id, created_at DESC);
CREATE INDEX idx_requests_state ON action_requests (state);
-- Two equal requests at the same moment are one, whatever their keys.
CREATE UNIQUE INDEX idx_requests_held ON action_requests (person_id, identity) WHERE held = 1;

CREATE TABLE request_contents (
    request_id TEXT PRIMARY KEY REFERENCES action_requests (id) ON DELETE CASCADE,
    content_json TEXT NOT NULL,
    before_json TEXT,
    reason TEXT,
    read_json TEXT NOT NULL DEFAULT '[]'
);

-- What each person lets be asked of them, and the code that proves them.
CREATE TABLE request_rules (
    person_id TEXT PRIMARY KEY,
    limits_json TEXT,
    next_limits_json TEXT,
    next_from TEXT,
    hide_values INTEGER NOT NULL DEFAULT 0,
    stopped_at TEXT,
    code_hash TEXT,
    code_misses INTEGER NOT NULL DEFAULT 0,
    code_closed_until TEXT
);

-- Whose fact each line of the history is, which agent did it and where.
ALTER TABLE audit_log ADD COLUMN person_id TEXT;
ALTER TABLE audit_log ADD COLUMN agent TEXT;
ALTER TABLE audit_log ADD COLUMN source_id TEXT;
-- Until now the actor was always the key of a person.
UPDATE audit_log SET person_id = actor;
CREATE INDEX idx_audit_person ON audit_log (person_id, created_at DESC);
CREATE INDEX idx_idempotency_created ON idempotency (created_at);

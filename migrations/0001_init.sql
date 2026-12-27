-- PaapeShopper P0 schema. All timestamps are UTC RFC 3339 text; all money is
-- an integer in ISO 4217 minor units with its currency. No floating point.

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value BLOB NOT NULL
);

CREATE TABLE source_settings (
    source_id TEXT PRIMARY KEY,
    enabled INTEGER,
    updated_at TEXT NOT NULL,
    updated_by TEXT
);

CREATE TABLE source_health (
    source_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    state TEXT NOT NULL,
    last_success_at TEXT,
    last_attempt_at TEXT,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    circuit_open_until TEXT,
    last_error_code TEXT,
    message TEXT,
    PRIMARY KEY (source_id, operation)
);

CREATE TABLE listings (
    id TEXT PRIMARY KEY,
    source_id TEXT NOT NULL,
    native_id TEXT NOT NULL,
    scope_id TEXT NOT NULL DEFAULT 'public',
    canonical_url TEXT NOT NULL,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    UNIQUE (source_id, native_id, scope_id)
);
CREATE INDEX idx_listings_source ON listings (source_id);

CREATE TABLE listing_observations (
    id TEXT PRIMARY KEY,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    observed_at TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    description TEXT,
    condition TEXT NOT NULL,
    condition_raw TEXT,
    availability TEXT NOT NULL,
    availability_raw TEXT,
    seller_name TEXT,
    seller_public_id TEXT,
    city TEXT,
    state TEXT,
    country TEXT,
    postal_code TEXT,
    category TEXT,
    published_at TEXT,
    variant_key TEXT,
    attributes_json TEXT NOT NULL DEFAULT '{}',
    extractor_version TEXT NOT NULL,
    provenance_json TEXT NOT NULL DEFAULT '[]',
    stale INTEGER NOT NULL DEFAULT 0,
    last_success_at TEXT,
    last_attempt_at TEXT NOT NULL
);
CREATE INDEX idx_observations_listing ON listing_observations (listing_id, observed_at DESC);

CREATE TABLE offers (
    id TEXT PRIMARY KEY,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    observation_id TEXT REFERENCES listing_observations (id) ON DELETE CASCADE,
    variant_key TEXT,
    context TEXT NOT NULL DEFAULT 'public',
    price_kind TEXT NOT NULL,
    currency TEXT NOT NULL,
    minor_units INTEGER NOT NULL CHECK (minor_units >= 0),
    installments_count INTEGER,
    installments_minor_units INTEGER,
    coupon_conditions TEXT,
    observed_at TEXT NOT NULL
);
CREATE INDEX idx_offers_listing ON offers (listing_id, observed_at DESC);

CREATE TABLE search_runs (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    state TEXT NOT NULL,
    created_at TEXT NOT NULL,
    deadline_at TEXT NOT NULL,
    finished_at TEXT,
    excluded_json TEXT NOT NULL DEFAULT '{}',
    applied_json TEXT NOT NULL DEFAULT '[]',
    unsupported_json TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX idx_search_runs_person ON search_runs (person_id, created_at DESC);

CREATE TABLE source_run_status (
    search_id TEXT NOT NULL REFERENCES search_runs (id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    status TEXT NOT NULL,
    count INTEGER NOT NULL DEFAULT 0,
    error_code TEXT,
    message TEXT,
    latency_ms INTEGER,
    started_at TEXT,
    finished_at TEXT,
    PRIMARY KEY (search_id, source_id)
);

CREATE TABLE search_results (
    search_id TEXT NOT NULL REFERENCES search_runs (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    PRIMARY KEY (search_id, position),
    UNIQUE (search_id, listing_id)
);

CREATE TABLE search_history (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX idx_search_history_person ON search_history (person_id, created_at DESC);

CREATE TABLE saved_searches (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    title TEXT NOT NULL,
    request_json TEXT NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE favorites (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    note TEXT,
    created_at TEXT NOT NULL,
    UNIQUE (person_id, listing_id)
);

CREATE TABLE collections (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE collection_items (
    collection_id TEXT NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    person_id TEXT NOT NULL,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    added_at TEXT NOT NULL,
    PRIMARY KEY (collection_id, listing_id)
);

CREATE TABLE watches (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    listing_id TEXT REFERENCES listings (id) ON DELETE CASCADE,
    query_json TEXT,
    rule_json TEXT NOT NULL,
    rule_version INTEGER NOT NULL,
    interval_seconds INTEGER NOT NULL,
    state TEXT NOT NULL,
    next_run_at TEXT NOT NULL,
    last_run_at TEXT,
    last_success_at TEXT,
    baseline_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    lease_until TEXT,
    state_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX idx_watches_due ON watches (state, next_run_at);
CREATE INDEX idx_watches_person ON watches (person_id);

CREATE TABLE watch_seen (
    watch_id TEXT NOT NULL REFERENCES watches (id) ON DELETE CASCADE,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    first_seen_at TEXT NOT NULL,
    baseline INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (watch_id, listing_id)
);

CREATE TABLE watch_occurrences (
    id TEXT PRIMARY KEY,
    watch_id TEXT NOT NULL REFERENCES watches (id) ON DELETE CASCADE,
    person_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    event_kind TEXT NOT NULL,
    listing_id TEXT NOT NULL REFERENCES listings (id) ON DELETE CASCADE,
    payload_json TEXT NOT NULL DEFAULT '{}',
    rule_version INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    read_at TEXT,
    UNIQUE (watch_id, fingerprint)
);
CREATE INDEX idx_occurrences_person ON watch_occurrences (person_id, created_at DESC);

CREATE TABLE outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    occurrence_id TEXT NOT NULL REFERENCES watch_occurrences (id) ON DELETE CASCADE,
    owner_person_id TEXT NOT NULL,
    channel TEXT NOT NULL,
    delivery_state TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT,
    created_at TEXT NOT NULL,
    delivered_at TEXT
);
CREATE INDEX idx_outbox_due ON outbox (delivery_state, next_attempt_at);

CREATE TABLE source_accounts (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    identity_hint TEXT,
    state TEXT NOT NULL,
    last_validated_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (person_id, source_id, account_id)
);

CREATE TABLE account_secrets (
    account_id TEXT PRIMARY KEY REFERENCES source_accounts (id) ON DELETE CASCADE,
    ciphertext BLOB NOT NULL,
    nonce BLOB NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE tokens (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    label TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    scopes_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    last_used_at TEXT,
    revoked_at TEXT
);
CREATE INDEX idx_tokens_person ON tokens (person_id);

CREATE TABLE idempotency (
    person_id TEXT NOT NULL,
    operation TEXT NOT NULL,
    key TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    status_code INTEGER NOT NULL,
    response_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (person_id, operation, key)
);

CREATE TABLE audit_log (
    id TEXT PRIMARY KEY,
    actor TEXT NOT NULL,
    operation TEXT NOT NULL,
    target TEXT,
    result TEXT NOT NULL,
    correlation_id TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX idx_audit_created ON audit_log (created_at DESC);

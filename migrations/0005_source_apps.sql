-- The application this server has at a store with an official API, and the
-- written permission its use stands on. The secret is ciphertext; the master
-- key lives outside the database.
CREATE TABLE source_apps (
    source_id TEXT PRIMARY KEY,
    client_id TEXT,
    secret_ciphertext BLOB,
    secret_nonce BLOB,
    secret_key_version TEXT,
    permission_reference TEXT,
    permission_granted_on TEXT,
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

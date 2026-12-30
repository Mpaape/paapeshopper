-- Android devices that read offers for one person. They call the shop with a
-- token of their own, of which only the hash is kept.
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    paired_at TEXT NOT NULL,
    last_seen_at TEXT,
    apps_json TEXT NOT NULL DEFAULT '[]',
    last_search_json TEXT
);
CREATE INDEX idx_devices_person ON devices (person_id);

-- Small pictures cut from the screen of a device, for a few days only.
CREATE TABLE device_pictures (
    id TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    jpeg BLOB NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE INDEX idx_device_pictures_expiry ON device_pictures (expires_at);

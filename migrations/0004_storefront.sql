-- What the origin states about a reduction and about delivery, and further
-- photos of a listing. NULL means the origin did not state it.
ALTER TABLE offers ADD COLUMN previous_minor_units INTEGER;
ALTER TABLE listing_observations ADD COLUMN shipping_label TEXT;
ALTER TABLE listing_observations ADD COLUMN gallery_json TEXT NOT NULL DEFAULT '[]';

-- The profile a name of paapeOS belongs to. The reverse proxy tells the name;
-- the app protocol tells the same name beside the person's opaque key.
CREATE TABLE paapeos_people (
    name TEXT PRIMARY KEY,
    person_id TEXT NOT NULL,
    linked_at TEXT NOT NULL
);

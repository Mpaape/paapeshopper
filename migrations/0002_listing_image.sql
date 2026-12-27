-- The validated image URL an extraction returned (origin-controlled and
-- allow-listed by the source manifest), kept with the observation so cards
-- can show it without fetching anything on read.
ALTER TABLE listing_observations ADD COLUMN image_url TEXT;

-- The code printed on a product, so its offers in several stores stand
-- together, and a digest of what the store said, so an answer equal to the
-- last ones is not written again.
ALTER TABLE listing_observations ADD COLUMN gtin TEXT;
ALTER TABLE listing_observations ADD COLUMN content_digest TEXT;
CREATE INDEX idx_listings_last_seen ON listings (last_seen_at);
CREATE INDEX idx_search_results_listing ON search_results (listing_id);

-- The stores whose first answer a query monitor already has. A store that is
-- added or that answers later starts from its own first answer, so what it
-- already had is not told as new.
CREATE TABLE watch_sources (
    watch_id TEXT NOT NULL REFERENCES watches (id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    first_answer_at TEXT NOT NULL,
    PRIMARY KEY (watch_id, source_id)
);
INSERT INTO watch_sources (watch_id, source_id, first_answer_at)
SELECT s.watch_id, l.source_id, MIN(s.first_seen_at)
FROM watch_seen s JOIN listings l ON l.id = s.listing_id
GROUP BY s.watch_id, l.source_id;

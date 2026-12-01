-- Site access statistics. Idempotent: safe to run on an existing database.
-- Only a salted hash of the visitor is stored, never the IP address or user agent.

CREATE TABLE IF NOT EXISTS cozysoft_page_views (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    path TEXT NOT NULL,
    visitor TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Views recorded before this column existed belong to the main site.
ALTER TABLE cozysoft_page_views ADD COLUMN IF NOT EXISTS site TEXT NOT NULL DEFAULT 'cozysoft.kr';

CREATE INDEX IF NOT EXISTS cozysoft_page_views_created_at_idx ON cozysoft_page_views (created_at);
CREATE INDEX IF NOT EXISTS cozysoft_page_views_site_created_at_idx ON cozysoft_page_views (site, created_at);

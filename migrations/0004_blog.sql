-- Blog posts. Idempotent: safe to run on an existing database.
CREATE TABLE IF NOT EXISTS cozysoft_posts (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cozysoft_posts_created_idx ON cozysoft_posts (id DESC);

CREATE TABLE IF NOT EXISTS cozysoft_post_comments (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    post_id BIGINT NOT NULL REFERENCES cozysoft_posts(id) ON DELETE CASCADE,
    user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS cozysoft_post_comments_post_idx ON cozysoft_post_comments (post_id, id);

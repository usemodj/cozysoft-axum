-- CozySoft initial schema. Idempotent: safe to run on an existing database.
-- Apply manually with: psql "$DATABASE_URL" -f migrations/0001_init.sql
-- The server also applies it on first database use.

CREATE TABLE IF NOT EXISTS cozysoft_users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    provider TEXT NOT NULL,
    provider_subject TEXT NOT NULL,
    display_name TEXT NOT NULL,
    UNIQUE (provider, provider_subject)
);

ALTER TABLE cozysoft_users ADD COLUMN IF NOT EXISTS is_admin BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE cozysoft_users ADD COLUMN IF NOT EXISTS email TEXT;

CREATE TABLE IF NOT EXISTS cozysoft_sessions (
    token_hash TEXT PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE,
    csrf_token TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS cozysoft_oauth_flows (
    state_hash TEXT PRIMARY KEY,
    cookie_hash TEXT NOT NULL,
    provider TEXT NOT NULL,
    verifier TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE IF NOT EXISTS cozysoft_questions (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS cozysoft_answers (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    question_id BIGINT NOT NULL REFERENCES cozysoft_questions(id) ON DELETE CASCADE,
    user_id BIGINT NOT NULL REFERENCES cozysoft_users(id),
    body TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS cozysoft_questions_user_id_id_idx ON cozysoft_questions (user_id, id DESC);
CREATE INDEX IF NOT EXISTS cozysoft_answers_question_id_id_idx ON cozysoft_answers (question_id, id);

ALTER TABLE cozysoft_questions ADD COLUMN IF NOT EXISTS is_private BOOLEAN NOT NULL DEFAULT false;

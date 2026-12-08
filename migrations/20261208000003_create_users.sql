-- Accounts can authenticate either with a local password or with Google.
-- `password_hash` is NULL for Google-only accounts and `google_sub` is NULL
-- for local-only accounts; the CHECK keeps at least one credential present.
CREATE TABLE users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username TEXT NOT NULL,
    email TEXT,
    password_hash TEXT,
    google_sub TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT users_username_unique UNIQUE (username),
    CONSTRAINT users_email_unique UNIQUE (email),
    CONSTRAINT users_google_sub_unique UNIQUE (google_sub),
    CONSTRAINT users_has_credential CHECK (
        password_hash IS NOT NULL OR google_sub IS NOT NULL
    )
);

-- Only the SHA-256 hash of the session token is stored, so a database leak
-- does not hand out usable sessions.
CREATE TABLE sessions (
    token_hash BYTEA PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX sessions_user_id_idx ON sessions (user_id);
CREATE INDEX sessions_expires_at_idx ON sessions (expires_at);

-- Links now belong to an account. Existing links are assigned to a legacy
-- account that cannot log in, then the column becomes mandatory.
INSERT INTO users (username, google_sub) VALUES ('legacy', 'legacy');

ALTER TABLE links ADD COLUMN owner_id BIGINT REFERENCES users(id);
UPDATE links SET owner_id = (SELECT id FROM users WHERE username = 'legacy');
ALTER TABLE links ALTER COLUMN owner_id SET NOT NULL;

CREATE INDEX links_owner_created_idx ON links (owner_id, created_at DESC);

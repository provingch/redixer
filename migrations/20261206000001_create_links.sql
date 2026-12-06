-- Short codes are the base62 representation of this sequence value.
-- Starting at 62^5 (916_132_832) gives six-character codes from the first
-- link, while keeping IDs comfortably inside BIGINT.
CREATE SEQUENCE links_id_seq START WITH 916132832;

CREATE TABLE links (
    id BIGINT PRIMARY KEY DEFAULT nextval('links_id_seq'),
    -- "C" collation keeps code equality bytewise and case-sensitive.
    code TEXT COLLATE "C" NOT NULL,
    target_url TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ,
    deleted_at TIMESTAMPTZ,
    CONSTRAINT links_code_unique UNIQUE (code),
    CONSTRAINT links_code_format CHECK (code ~ '^[0-9A-Za-z_-]{1,32}$'),
    CONSTRAINT links_target_url_length CHECK (char_length(target_url) <= 2048)
);

ALTER SEQUENCE links_id_seq OWNED BY links.id;

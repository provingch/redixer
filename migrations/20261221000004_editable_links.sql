-- Links can be edited after they are created. Every column is optional or has
-- a default, so the previous release keeps working on this schema.
ALTER TABLE links
    ADD COLUMN name TEXT
        CONSTRAINT links_name_length CHECK (char_length(name) BETWEEN 1 AND 100),
    ADD COLUMN status TEXT NOT NULL DEFAULT 'active'
        CONSTRAINT links_status_known CHECK (status IN ('active', 'paused')),
    ADD COLUMN updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Grows by one with every edit. It orders cache writes, which timestamps
    -- cannot do reliably.
    ADD COLUMN version BIGINT NOT NULL DEFAULT 1;

UPDATE links SET updated_at = created_at;

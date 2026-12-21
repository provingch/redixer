-- Optional maximum number of scans. NULL means no limit, so the previous
-- release keeps working on this schema and simply does not enforce it.
ALTER TABLE links
    ADD COLUMN max_scans BIGINT
        CONSTRAINT links_max_scans_positive CHECK (max_scans > 0);

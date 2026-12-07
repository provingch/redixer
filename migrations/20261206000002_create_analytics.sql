-- Raw click events kept for idempotency. The Redis stream ID is the primary
-- key, so replaying a batch after a crash or a failed ACK cannot double count.
CREATE TABLE click_events (
    event_id TEXT PRIMARY KEY,
    code TEXT NOT NULL,
    clicked_at TIMESTAMPTZ NOT NULL,
    processed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX click_events_code_clicked_at_idx ON click_events (code, clicked_at);
-- Supports a future retention job that deletes old raw events.
CREATE INDEX click_events_clicked_at_idx ON click_events (clicked_at);

-- All-time counters per code. Codes are never reused, so there is no foreign
-- key: analytics also survive a future physical cleanup of old links.
CREATE TABLE link_stats (
    code TEXT PRIMARY KEY,
    total_clicks BIGINT NOT NULL DEFAULT 0 CHECK (total_clicks >= 0),
    last_clicked_at TIMESTAMPTZ NOT NULL
);

-- Daily counters are stored in UTC so the stats endpoint has one stable day
-- boundary regardless of the server's local timezone.
CREATE TABLE link_daily_stats (
    code TEXT NOT NULL,
    day DATE NOT NULL,
    clicks BIGINT NOT NULL DEFAULT 0 CHECK (clicks >= 0),
    PRIMARY KEY (code, day)
);

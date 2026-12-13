CREATE TABLE cameras (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL,
    registration_code TEXT UNIQUE,
    token_hash TEXT UNIQUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE events (
    id UUID PRIMARY KEY,
    camera_id UUID NOT NULL REFERENCES cameras(id) ON DELETE CASCADE,
    detected_at TIMESTAMPTZ NOT NULL,
    confidence REAL NOT NULL,
    has_clip BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE INDEX events_detected_at_idx ON events (detected_at DESC);

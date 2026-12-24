CREATE TABLE IF NOT EXISTS pans_sessions (
    session_id text PRIMARY KEY,
    title      text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

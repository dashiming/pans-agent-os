ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS session_id text;
CREATE INDEX IF NOT EXISTS pans_tasks_session_idx ON pans_tasks(session_id, created_at DESC);

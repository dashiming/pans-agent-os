ALTER TABLE tasks ADD COLUMN IF NOT EXISTS session_id text;
CREATE INDEX IF NOT EXISTS tasks_session_idx ON tasks(session_id, created_at DESC);

-- Agent runtime state + task chaining metadata (Pans Agent OS step 2/3).
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS status text NOT NULL DEFAULT 'idle';
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS current_task_id uuid;
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS last_heartbeat timestamptz;
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS workspace text NOT NULL DEFAULT '';
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS session_key text NOT NULL DEFAULT '';

ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS parent_task_id uuid;
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS chain_depth integer NOT NULL DEFAULT 0;
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS source_link_id uuid;

CREATE INDEX IF NOT EXISTS pans_tasks_parent_idx ON pans_tasks(parent_task_id);
CREATE INDEX IF NOT EXISTS pans_tasks_agent_active_idx ON pans_tasks(agent_id, finished_at);

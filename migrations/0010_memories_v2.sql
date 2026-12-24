-- Memories v2: auto-ingest source columns, mining state, context-recovery retry counter.
ALTER TABLE pans_memories
  ADD COLUMN IF NOT EXISTS source_task_id uuid REFERENCES pans_tasks(id) ON DELETE CASCADE,
  ADD COLUMN IF NOT EXISTS source_agent_id text,
  ADD COLUMN IF NOT EXISTS source_session_id text,
  ADD COLUMN IF NOT EXISTS chunk_idx int NOT NULL DEFAULT 0,
  ADD COLUMN IF NOT EXISTS mined boolean NOT NULL DEFAULT false;
CREATE UNIQUE INDEX IF NOT EXISTS pans_memories_src_uidx ON pans_memories(source_task_id, chunk_idx) WHERE source_task_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS pans_memories_session_idx ON pans_memories(source_session_id, created_at DESC) WHERE source_session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS pans_memories_type_idx ON pans_memories(memory_type);

CREATE TABLE IF NOT EXISTS pans_mine_state (
  key        text PRIMARY KEY,
  value      jsonb NOT NULL DEFAULT '{}'::jsonb,
  updated_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS recover_retry_count int NOT NULL DEFAULT 0;
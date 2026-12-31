CREATE TABLE IF NOT EXISTS pans_task_checkpoints (
    task_id    uuid PRIMARY KEY REFERENCES pans_tasks(id) ON DELETE CASCADE,
    messages   jsonb NOT NULL DEFAULT '[]'::jsonb,
    updated_at timestamptz NOT NULL DEFAULT now()
);
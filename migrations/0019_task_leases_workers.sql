-- P2: task leases + worker registry.
-- The worker process claims queued tasks and holds a lease (lease_until) it
-- refreshes with a heartbeat while the task is in flight. The kernel's
-- recovery loop marks tasks whose lease expired as interrupted/cancelled.
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS worker_id text;
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS lease_until timestamptz;
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS heartbeat_at timestamptz;
CREATE INDEX IF NOT EXISTS pans_tasks_lease_idx ON pans_tasks (lease_until) WHERE finished_at IS NULL;
CREATE TABLE IF NOT EXISTS pans_workers (
    id           text PRIMARY KEY,
    host         text NOT NULL,
    pid          integer NOT NULL,
    status       text NOT NULL DEFAULT 'online',
    started_at   timestamptz NOT NULL DEFAULT now(),
    heartbeat_at timestamptz NOT NULL DEFAULT now()
);
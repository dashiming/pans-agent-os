-- Claim fencing: durable queue fence + per-claim generation token.
-- claimable is the queue fence: only rows explicitly marked claimable=true by
-- the current producers can be claimed by the worker. Old kernels / rolling
-- deploys insert queued tasks with the default false, so a new worker never
-- claims tasks an old kernel might still execute in-process.
-- claim_token is a fresh UUID generated on every claim; workers must present
-- it on lease refreshes and completions, fencing superseded executions.
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS claim_token uuid;
ALTER TABLE pans_tasks ADD COLUMN IF NOT EXISTS claimable boolean NOT NULL DEFAULT false;
CREATE INDEX IF NOT EXISTS pans_tasks_claimable_idx ON pans_tasks (created_at, id) WHERE status='queued' AND claimable;
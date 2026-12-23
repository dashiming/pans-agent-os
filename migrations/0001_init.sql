-- Pans Agent OS Phase 1 schema
CREATE EXTENSION IF NOT EXISTS vector;

CREATE TABLE IF NOT EXISTS pans_agent_profiles (
    id          text PRIMARY KEY,
    name        text NOT NULL,
    kind        text NOT NULL,                 -- 'native' | 'hermes' | ...
    config      jsonb NOT NULL DEFAULT '{}'::jsonb,
    enabled     boolean NOT NULL DEFAULT true,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS pans_tasks (
    id              uuid PRIMARY KEY,
    agent_id        text NOT NULL REFERENCES pans_agent_profiles(id),
    prompt          text NOT NULL,
    status          text NOT NULL DEFAULT 'queued',
    run_id          text,
    result          text,
    error           text,
    idempotency_key text,
    created_at      timestamptz NOT NULL DEFAULT now(),
    updated_at      timestamptz NOT NULL DEFAULT now(),
    finished_at     timestamptz
);
CREATE UNIQUE INDEX IF NOT EXISTS pans_tasks_idem_uidx ON pans_tasks(idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS pans_tasks_created_idx ON pans_tasks(created_at DESC);

CREATE TABLE IF NOT EXISTS pans_task_events (
    id         bigserial PRIMARY KEY,
    task_id    uuid NOT NULL REFERENCES pans_tasks(id) ON DELETE CASCADE,
    seq        bigint NOT NULL,
    ts         timestamptz NOT NULL DEFAULT now(),
    actor      text NOT NULL DEFAULT 'kernel',
    kind       text NOT NULL,
    payload    jsonb NOT NULL DEFAULT '{}'::jsonb,
    UNIQUE (task_id, seq)
);

CREATE TABLE IF NOT EXISTS pans_tool_calls (
    id               uuid PRIMARY KEY,
    task_id          uuid REFERENCES pans_tasks(id) ON DELETE SET NULL,
    tool_name        text NOT NULL,
    arguments        jsonb NOT NULL DEFAULT '{}'::jsonb,
    status           text NOT NULL DEFAULT 'pending',
    policy_decision  text NOT NULL DEFAULT 'allow',
    result           jsonb,
    idempotency_key  text,
    created_at       timestamptz NOT NULL DEFAULT now(),
    finished_at      timestamptz
);

CREATE TABLE IF NOT EXISTS pans_approval_requests (
    id           uuid PRIMARY KEY,
    task_id      uuid REFERENCES pans_tasks(id) ON DELETE SET NULL,
    tool_call_id uuid REFERENCES pans_tool_calls(id) ON DELETE SET NULL,
    kind         text NOT NULL DEFAULT 'tool',   -- 'tool' | 'hermes'
    status       text NOT NULL DEFAULT 'pending', -- pending | approved | denied | expired
    external_id  text,
    payload      jsonb NOT NULL DEFAULT '{}'::jsonb,
    decided_by   text,
    decided_at   timestamptz,
    expires_at   timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS pans_approvals_status_idx ON pans_approval_requests(status, created_at DESC);
CREATE UNIQUE INDEX IF NOT EXISTS pans_approvals_ext_uidx ON pans_approval_requests(external_id) WHERE external_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS pans_memories (
    id                  uuid PRIMARY KEY,
    content             text NOT NULL,
    memory_type         text NOT NULL DEFAULT 'note',
    metadata            jsonb NOT NULL DEFAULT '{}'::jsonb,
    embedding           vector,
    embedding_model     text,
    embedding_dim       int,
    embedding_profile_id text,
    chunker_version     text,
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS pans_memories_fts_idx ON pans_memories USING gin (to_tsvector('simple', content));

CREATE TABLE IF NOT EXISTS pans_artifacts (
    id          uuid PRIMARY KEY,
    task_id     uuid REFERENCES pans_tasks(id) ON DELETE SET NULL,
    path        text NOT NULL,
    sha256      text,
    size        bigint,
    mime        text,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS pans_resource_usage (
    id          bigserial PRIMARY KEY,
    task_id     uuid REFERENCES pans_tasks(id) ON DELETE SET NULL,
    kind        text NOT NULL,
    amount      bigint NOT NULL DEFAULT 0,
    detail      jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at  timestamptz NOT NULL DEFAULT now()
);

INSERT INTO pans_agent_profiles (id, name, kind, config) VALUES
    ('echo', 'Echo (native test agent)', 'native', '{}'::jsonb),
    ('hermes', 'Hermes Agent', 'hermes', '{}'::jsonb)
ON CONFLICT (id) DO NOTHING;

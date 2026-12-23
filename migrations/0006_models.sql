-- LLM model adapter: LAN-discovered model endpoints + per-agent model assignment.
CREATE TABLE IF NOT EXISTS pans_model_endpoints (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL DEFAULT '',
    base_url text NOT NULL UNIQUE,
    api_key text NOT NULL DEFAULT '',
    protocol text NOT NULL DEFAULT 'openai',
    source text NOT NULL DEFAULT 'manual',
    status text NOT NULL DEFAULT 'unknown',
    latency_ms integer,
    models jsonb NOT NULL DEFAULT '[]'::jsonb,
    active_requests integer NOT NULL DEFAULT 0,
    last_seen timestamptz,
    last_error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
ALTER TABLE pans_agent_profiles
    ADD COLUMN IF NOT EXISTS model_endpoint_id uuid REFERENCES pans_model_endpoints(id) ON DELETE SET NULL;
ALTER TABLE pans_agent_profiles
    ADD COLUMN IF NOT EXISTS model_name text NOT NULL DEFAULT '';
CREATE INDEX IF NOT EXISTS pans_agent_model_idx ON pans_agent_profiles(model_endpoint_id);

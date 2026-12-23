-- Agent topology links: directed edges between registered agents, reserved for future
-- multi-agent orchestration / chaining (upstream -> downstream).
CREATE TABLE IF NOT EXISTS pans_agent_links (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    from_agent text NOT NULL REFERENCES pans_agent_profiles(id) ON DELETE CASCADE,
    to_agent text NOT NULL REFERENCES pans_agent_profiles(id) ON DELETE CASCADE,
    label text NOT NULL DEFAULT '',
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK (from_agent <> to_agent),
    UNIQUE (from_agent, to_agent)
);
CREATE INDEX IF NOT EXISTS pans_agent_links_from_idx ON pans_agent_links(from_agent);

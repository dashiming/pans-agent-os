INSERT INTO pans_agent_profiles (id, name, kind, config) VALUES
    ('pi', 'Pi coding agent', 'pi', '{}'::jsonb)
ON CONFLICT (id) DO NOTHING;

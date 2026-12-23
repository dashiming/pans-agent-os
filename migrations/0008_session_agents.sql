-- Native "常驻会话" agent kind (session, backed by the persistent terminal fleet),
-- soft-delete support, and migration of legacy herdr-* profiles.
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS deleted_at timestamptz;

UPDATE pans_agent_profiles SET kind = 'session'
WHERE kind = 'herdr';

DO $$
DECLARE
    old_id text;
    new_id text;
    new_name text;
BEGIN
    FOR old_id, new_id, new_name IN
        SELECT * FROM (VALUES
            ('herdr-pi', 'pi-session', 'Pi（常驻会话）'),
            ('herdr-codex', 'codex-session', 'Codex（常驻会话）'),
            ('herdr-claude', 'claude-session', 'Claude（常驻会话）')
        ) AS v(a, b, c)
    LOOP
        IF EXISTS (SELECT 1 FROM pans_agent_profiles WHERE id = old_id) THEN
            INSERT INTO pans_agent_profiles
                (id, name, kind, config, enabled, created_at, status, current_task_id,
                 last_heartbeat, workspace, session_key, model_endpoint_id, model_name, host, deleted_at)
            SELECT new_id, new_name, 'session', config, enabled, created_at, status, current_task_id,
                   last_heartbeat, workspace, session_key, model_endpoint_id, model_name, host, deleted_at
            FROM pans_agent_profiles WHERE id = old_id
            ON CONFLICT (id) DO NOTHING;
            UPDATE pans_tasks SET agent_id = new_id WHERE agent_id = old_id;
            UPDATE pans_agent_links SET from_agent = new_id WHERE from_agent = old_id;
            UPDATE pans_agent_links SET to_agent = new_id WHERE to_agent = old_id;
            DELETE FROM pans_agent_profiles WHERE id = old_id;
        END IF;
    END LOOP;
END $$;

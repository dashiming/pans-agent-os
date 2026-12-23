-- Rename legacy (agent-os) table/sequence/index names to Pans Agent OS names.
-- Safe on fresh databases (conditional no-op) and on existing Phase 1 databases.
DO $$
BEGIN
    IF to_regclass('public.agent_profiles') IS NOT NULL AND to_regclass('public.pans_agent_profiles') IS NULL THEN
        ALTER TABLE agent_profiles RENAME TO pans_agent_profiles;
    END IF;
    IF to_regclass('public.tasks') IS NOT NULL AND to_regclass('public.pans_tasks') IS NULL THEN
        ALTER TABLE tasks RENAME TO pans_tasks;
    END IF;
    IF to_regclass('public.task_events') IS NOT NULL AND to_regclass('public.pans_task_events') IS NULL THEN
        ALTER TABLE task_events RENAME TO pans_task_events;
    END IF;
    IF to_regclass('public.tool_calls') IS NOT NULL AND to_regclass('public.pans_tool_calls') IS NULL THEN
        ALTER TABLE tool_calls RENAME TO pans_tool_calls;
    END IF;
    IF to_regclass('public.approval_requests') IS NOT NULL AND to_regclass('public.pans_approval_requests') IS NULL THEN
        ALTER TABLE approval_requests RENAME TO pans_approval_requests;
    END IF;
    IF to_regclass('public.memories') IS NOT NULL AND to_regclass('public.pans_memories') IS NULL THEN
        ALTER TABLE memories RENAME TO pans_memories;
    END IF;
    IF to_regclass('public.artifacts') IS NOT NULL AND to_regclass('public.pans_artifacts') IS NULL THEN
        ALTER TABLE artifacts RENAME TO pans_artifacts;
    END IF;
    IF to_regclass('public.resource_usage') IS NOT NULL AND to_regclass('public.pans_resource_usage') IS NULL THEN
        ALTER TABLE resource_usage RENAME TO pans_resource_usage;
    END IF;
END $$;

ALTER SEQUENCE IF EXISTS task_events_id_seq RENAME TO pans_task_events_id_seq;
ALTER SEQUENCE IF EXISTS resource_usage_id_seq RENAME TO pans_resource_usage_id_seq;

ALTER INDEX IF EXISTS tasks_idem_uidx RENAME TO pans_tasks_idem_uidx;
ALTER INDEX IF EXISTS tasks_created_idx RENAME TO pans_tasks_created_idx;
ALTER INDEX IF EXISTS tasks_session_idx RENAME TO pans_tasks_session_idx;
ALTER INDEX IF EXISTS approvals_status_idx RENAME TO pans_approvals_status_idx;
ALTER INDEX IF EXISTS approvals_ext_uidx RENAME TO pans_approvals_ext_uidx;
ALTER INDEX IF EXISTS memories_fts_idx RENAME TO pans_memories_fts_idx;

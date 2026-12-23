-- Host/machine labels for agents and model endpoints.
ALTER TABLE pans_agent_profiles ADD COLUMN IF NOT EXISTS host text NOT NULL DEFAULT '';
ALTER TABLE pans_model_endpoints ADD COLUMN IF NOT EXISTS machine text NOT NULL DEFAULT '';

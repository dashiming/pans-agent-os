-- Plugin registry (built-in plugins: herdr, magpie).
CREATE TABLE IF NOT EXISTS pans_plugins (
    id          TEXT PRIMARY KEY,
    enabled     BOOLEAN NOT NULL DEFAULT TRUE,
    config      JSONB NOT NULL DEFAULT '{}'::jsonb,
    installed_version TEXT,
    last_checked_at   TIMESTAMPTZ,
    last_error        TEXT,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO pans_plugins (id) VALUES ('herdr'), ('magpie')
ON CONFLICT (id) DO NOTHING;

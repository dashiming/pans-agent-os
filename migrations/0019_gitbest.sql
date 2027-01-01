-- GitBest: curated open-source project catalog.
-- Categories and project entries are seeded from gitbest_seed.json at startup
-- (idempotent INSERT ... ON CONFLICT DO NOTHING); stars are refreshed daily by
-- the gitbest background loop via the GitHub API.
CREATE TABLE IF NOT EXISTS pans_gitbest_categories (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    sort INT NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS pans_gitbest_projects (
    id                TEXT PRIMARY KEY,
    category_id       TEXT NOT NULL REFERENCES pans_gitbest_categories(id),
    name              TEXT NOT NULL,
    description       TEXT NOT NULL,
    repo_url          TEXT NOT NULL,
    homepage          TEXT,
    language          TEXT,
    stars             INT NOT NULL DEFAULT 0,
    stars_updated_at  TIMESTAMPTZ,
    install_hint      TEXT,
    featured          BOOLEAN NOT NULL DEFAULT FALSE,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_gitbest_projects_category ON pans_gitbest_projects(category_id);
CREATE INDEX IF NOT EXISTS idx_gitbest_projects_stars ON pans_gitbest_projects(stars DESC);
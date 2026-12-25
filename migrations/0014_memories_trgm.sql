-- Enable trigram fuzzy/substring search on memories (Chinese & partial-match keyword leg)
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE INDEX IF NOT EXISTS pans_memories_content_trgm_idx ON pans_memories USING gin (content gin_trgm_ops);
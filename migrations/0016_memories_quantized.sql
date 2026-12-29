-- Memory quantization support (pgvector >= 0.7).
--
-- Strategy: keep the full-precision `embedding` (vector) column as the source of
-- truth, and add a half-precision mirror (`embedding_h`) that can be indexed and
-- used for coarse candidate retrieval. When memory volume grows (multi-agent
-- collaboration), flip MEMORY_QUANTIZED=on to serve the semantic leg from the
-- halfvec column (2x smaller, ~lossless) instead of the full vector column.
--
-- The halfvec column is maintained by a trigger so all write paths (REST,
-- MCP memory_write, ingest, backfill) stay in sync without code changes.

ALTER TABLE pans_memories ADD COLUMN IF NOT EXISTS embedding_h halfvec;

-- Keep embedding_h in sync with embedding (full precision is authoritative).
CREATE OR REPLACE FUNCTION pans_memories_sync_halfvec() RETURNS trigger AS $$
BEGIN
  -- Tolerate dimension mismatches (e.g. test rows with a different embedding
  -- model): leave the mirror NULL instead of failing the whole write.
  BEGIN
    NEW.embedding_h := NEW.embedding::halfvec;
  EXCEPTION WHEN OTHERS THEN
    NEW.embedding_h := NULL;
  END;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS pans_memories_halfvec_sync ON pans_memories;
CREATE TRIGGER pans_memories_halfvec_sync
  BEFORE INSERT OR UPDATE OF embedding ON pans_memories
  FOR EACH ROW EXECUTE FUNCTION pans_memories_sync_halfvec();

-- Backfill the mirror for rows written before this migration.
UPDATE pans_memories SET embedding_h = embedding::halfvec
  WHERE embedding IS NOT NULL AND embedding_h IS NULL;

-- Index for the quantized leg. HNSW requires fixed dimensions, so pin the
-- column typmod to the embedding dimension actually in use (all rows share
-- one model). Created only when the column has data so fresh installs skip
-- the build.
DO $$
DECLARE
  dim int;
BEGIN
  SELECT embedding_dim INTO dim FROM pans_memories
    WHERE embedding_h IS NOT NULL AND embedding_dim IS NOT NULL
    GROUP BY embedding_dim ORDER BY count(*) DESC LIMIT 1;
  IF dim IS NOT NULL THEN
    EXECUTE format('ALTER TABLE pans_memories ALTER COLUMN embedding_h TYPE halfvec(%s)', dim);
    EXECUTE $idx$CREATE INDEX IF NOT EXISTS pans_memories_embedding_h_idx ON pans_memories       USING hnsw (embedding_h halfvec_cosine_ops) WHERE embedding_h IS NOT NULL$idx$;
  END IF;
END $$;

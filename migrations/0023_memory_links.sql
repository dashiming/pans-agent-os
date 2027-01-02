-- Memory graph: typed links between memories (entity linking / related facts).
CREATE TABLE IF NOT EXISTS pans_memory_links (
  id          uuid PRIMARY KEY,
  src_id      uuid NOT NULL REFERENCES pans_memories(id) ON DELETE CASCADE,
  dst_id      uuid NOT NULL REFERENCES pans_memories(id) ON DELETE CASCADE,
  relation    text NOT NULL DEFAULT 'related',
  weight      real NOT NULL DEFAULT 0.5,
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE (src_id, dst_id, relation)
);
CREATE INDEX IF NOT EXISTS pans_memory_links_src_idx ON pans_memory_links(src_id);
CREATE INDEX IF NOT EXISTS pans_memory_links_dst_idx ON pans_memory_links(dst_id);
-- Structured knowledge base (Dify-style three layers): knowledge base -> documents -> segments.
-- Each segment is mirrored into pans_memories (memory_type='knowledge') so the
-- existing hybrid memory_search / recall pipeline keeps serving KB chunks.
CREATE TABLE IF NOT EXISTS pans_knowledge_bases (
    id                      uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name                    text NOT NULL,
    description             text NOT NULL DEFAULT '',
    indexing_technique      text NOT NULL DEFAULT 'high_quality',
    embedding_model         text NOT NULL DEFAULT '',
    embedding_model_provider text NOT NULL DEFAULT 'custom',
    retrieval_model         jsonb NOT NULL DEFAULT '{"search_method":"hybrid_search","top_k":4,"score_threshold_enabled":false,"score_threshold":0.5,"reranking_enable":false}'::jsonb,
    process_rule            jsonb NOT NULL DEFAULT '{"mode":"automatic","rules":{"segmentation":{"delimiter":"\n","max_tokens":500,"chunk_overlap":50}}}'::jsonb,
    permission              text NOT NULL DEFAULT 'only_me',
    created_at              timestamptz NOT NULL DEFAULT now(),
    updated_at              timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS pans_knowledge_documents (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    kb_id             uuid NOT NULL REFERENCES pans_knowledge_bases(id) ON DELETE CASCADE,
    position          int NOT NULL DEFAULT 0,
    name              text NOT NULL,
    data_source_type  text NOT NULL DEFAULT 'paste',
    data_source_info  jsonb NOT NULL DEFAULT '{}'::jsonb,
    content           text NOT NULL DEFAULT '',
    word_count        int NOT NULL DEFAULT 0,
    tokens            int NOT NULL DEFAULT 0,
    indexing_status   text NOT NULL DEFAULT 'waiting',
    enabled           boolean NOT NULL DEFAULT true,
    archived          boolean NOT NULL DEFAULT false,
    error             text,
    doc_metadata      jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS pans_knowledge_documents_kb_idx ON pans_knowledge_documents (kb_id, created_at DESC);

CREATE TABLE IF NOT EXISTS pans_knowledge_segments (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    kb_id            uuid NOT NULL REFERENCES pans_knowledge_bases(id) ON DELETE CASCADE,
    document_id      uuid NOT NULL REFERENCES pans_knowledge_documents(id) ON DELETE CASCADE,
    position         int NOT NULL DEFAULT 0,
    content          text NOT NULL,
    answer           text,
    word_count       int NOT NULL DEFAULT 0,
    tokens           int NOT NULL DEFAULT 0,
    keywords         jsonb,
    enabled          boolean NOT NULL DEFAULT true,
    status           text NOT NULL DEFAULT 'completed',
    hit_count        int NOT NULL DEFAULT 0,
    embedding        vector,
    embedding_model  text,
    embedding_dim    int,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS pans_knowledge_segments_kb_idx ON pans_knowledge_segments (kb_id);
CREATE INDEX IF NOT EXISTS pans_knowledge_segments_doc_idx ON pans_knowledge_segments (document_id, position);

-- Migrate flat knowledge entries (written via POST /pans/api/knowledge) into a
-- legacy dataset so they keep showing up in the structured UI and API.
DO $$
DECLARE
    legacy_id uuid;
    legacy_created timestamptz;
BEGIN
    SELECT id, created_at INTO legacy_id, legacy_created FROM pans_knowledge_bases WHERE name = '默认知识库';
    IF legacy_id IS NULL THEN
        legacy_id := gen_random_uuid();
        legacy_created := now();
        INSERT INTO pans_knowledge_bases (id, name, description, embedding_model, embedding_model_provider)
        VALUES (legacy_id, '默认知识库', '由旧版扁平知识库自动迁移', COALESCE(current_setting('EMBEDDING_MODEL', true), ''), 'custom')
        ON CONFLICT DO NOTHING;
    END IF;
    INSERT INTO pans_knowledge_documents (kb_id, name, data_source_type, data_source_info, content, word_count, indexing_status, created_at)
    SELECT legacy_id,
           COALESCE(m.metadata->>'title', '知识条目'),
           'legacy',
           jsonb_build_object('memory_id', m.id::text, 'tags', COALESCE(m.metadata->'tags', '[]'::jsonb), 'source', 'console-knowledge-base'),
           m.content,
           length(m.content),
           'completed',
           m.created_at
    FROM pans_memories m
    WHERE m.memory_type = 'knowledge'
      AND m.metadata->>'source' IS DISTINCT FROM 'knowledge-base'
      AND NOT EXISTS (
          SELECT 1 FROM pans_knowledge_documents d
          WHERE d.kb_id = legacy_id
            AND d.data_source_info->>'memory_id' = m.id::text
      );
END $$;
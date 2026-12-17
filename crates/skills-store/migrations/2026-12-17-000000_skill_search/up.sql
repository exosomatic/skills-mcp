ALTER TABLE skills
    ADD COLUMN search_document TSVECTOR GENERATED ALWAYS AS (
        to_tsvector('simple', coalesce(path, '') || ' ' || coalesce(name, '') || ' ' || coalesce(description, ''))
    ) STORED;

CREATE INDEX skills_search_document_idx ON skills USING GIN (search_document);

ALTER TABLE skills
    ADD COLUMN managed BOOLEAN NOT NULL DEFAULT FALSE;

-- A source owns a skill file. Multiple sources may share a file only when their content digest
-- agrees; reconciliation enforces that before changing these rows.
CREATE TABLE skill_sources (
    source_id  TEXT PRIMARY KEY,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE skill_source_skills (
    skill_id   BIGINT NOT NULL REFERENCES skills (id) ON DELETE CASCADE,
    source_id  TEXT NOT NULL REFERENCES skill_sources (source_id) ON DELETE CASCADE,
    editable   BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (skill_id, source_id)
);
CREATE INDEX skill_source_skills_source_idx ON skill_source_skills (source_id);

CREATE TABLE skill_file_sources (
    skill_id   BIGINT NOT NULL REFERENCES skills (id) ON DELETE CASCADE,
    file_path  TEXT NOT NULL,
    source_id  TEXT NOT NULL REFERENCES skill_sources (source_id) ON DELETE CASCADE,
    digest     TEXT NOT NULL,
    PRIMARY KEY (skill_id, file_path, source_id)
);

CREATE INDEX skill_file_sources_source_idx ON skill_file_sources (source_id);

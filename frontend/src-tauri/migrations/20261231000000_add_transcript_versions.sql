-- One saved transcript per (meeting, provider, model, language). The `transcripts` table
-- keeps holding the active version, so every reader of transcripts is unchanged.
CREATE TABLE IF NOT EXISTS transcript_versions (
    id TEXT PRIMARY KEY,
    meeting_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    language TEXT NOT NULL DEFAULT 'auto',
    segments_json TEXT NOT NULL,
    segment_count INTEGER NOT NULL DEFAULT 0,
    duration_seconds REAL,
    is_active INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY (meeting_id) REFERENCES meetings(id) ON DELETE CASCADE,
    UNIQUE(meeting_id, provider, model, language)
);

CREATE INDEX IF NOT EXISTS idx_transcript_versions_meeting_id ON transcript_versions(meeting_id);

//! Saved transcripts per (meeting, provider, model, language).
//!
//! `transcripts` always holds the active version of a meeting, so pagination, search,
//! summaries and export read it unchanged. `transcript_versions` keeps every version,
//! including the active one, so switching back to an earlier model costs nothing.

use crate::api::TranscriptSegment;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::{Connection, Error as SqlxError, FromRow, Sqlite, SqliteConnection, SqlitePool, Transaction};
use uuid::Uuid;

/// Provider and model of a transcript saved before versions existed (a live recording,
/// or any meeting from an older release). Never used for a fresh transcription.
pub const ORIGINAL_PROVIDER: &str = "original";
pub const ORIGINAL_MODEL: &str = "Original transcript";

pub fn normalize_provider(provider: Option<&str>) -> String {
    let p = provider.unwrap_or("").trim().to_lowercase();
    match p.as_str() {
        "" | "localwhisper" | "whisper" => "whisper".to_string(),
        _ => p,
    }
}

pub fn normalize_model(model: &str) -> String {
    model.trim().to_string()
}

/// `provider` must already be normalized.
pub fn normalize_language(provider: &str, language: Option<&str>) -> String {
    if provider == "parakeet" {
        return "auto".to_string();
    }
    let l = language.unwrap_or("").trim().to_lowercase();
    match l.as_str() {
        "" | "auto" => "auto".to_string(),
        // These engines treat the translate sentinel as auto-detect; Whisper translates
        "auto-translate" if matches!(provider, "openai" | "openrouter" | "tinyasr") => "auto".to_string(),
        _ => l,
    }
}

/// The canonical `(provider, model, language)` a version is stored and looked up under.
pub fn canonical_key(provider: Option<&str>, model: &str, language: Option<&str>) -> (String, String, String) {
    let provider = normalize_provider(provider);
    let language = normalize_language(&provider, language);
    (provider, normalize_model(model), language)
}

/// Starts a write transaction that takes SQLite's write lock up front. A deferred
/// transaction that reads and then writes can fail with `database is locked` when another
/// connection writes in between; an immediate one waits for the lock instead.
pub async fn begin_immediate(conn: &mut SqliteConnection) -> Result<Transaction<'_, Sqlite>, SqlxError> {
    conn.begin_with("BEGIN IMMEDIATE").await
}

/// A segment as saved in `segments_json`. Unlike `TranscriptSegment` it keeps the extra
/// `transcripts` columns, so a legacy transcript restores exactly; older JSON lacks them.
#[derive(Debug, Serialize, Deserialize)]
struct StoredTranscriptSegment {
    id: String,
    text: String,
    timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio_start_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio_end_time: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speaker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_items: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_points: Option<String>,
}

impl From<&TranscriptSegment> for StoredTranscriptSegment {
    fn from(s: &TranscriptSegment) -> Self {
        Self {
            id: s.id.clone(),
            text: s.text.clone(),
            timestamp: s.timestamp.clone(),
            audio_start_time: s.audio_start_time,
            audio_end_time: s.audio_end_time,
            duration: s.duration,
            speaker: None,
            summary: None,
            action_items: None,
            key_points: None,
        }
    }
}

impl From<StoredTranscriptSegment> for TranscriptSegment {
    fn from(s: StoredTranscriptSegment) -> Self {
        Self {
            id: s.id,
            text: s.text,
            timestamp: s.timestamp,
            audio_start_time: s.audio_start_time,
            audio_end_time: s.audio_end_time,
            duration: s.duration,
        }
    }
}

/// A version's metadata, without its segments.
#[derive(Debug, Clone, PartialEq, FromRow, Serialize, Deserialize)]
pub struct TranscriptVersionInfo {
    pub id: String,
    pub meeting_id: String,
    pub provider: String,
    pub model: String,
    pub language: String,
    pub segment_count: i64,
    pub duration_seconds: Option<f64>,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
}

const INFO_COLUMNS: &str =
    "id, meeting_id, provider, model, language, segment_count, duration_seconds, is_active, created_at, updated_at";

pub struct TranscriptVersionsRepository;

impl TranscriptVersionsRepository {
    /// Before `transcripts` is overwritten: a meeting without an active version whose
    /// transcript predates versioning keeps that transcript as an inactive "original" version.
    pub async fn snapshot_unversioned_transcripts_if_needed(
        conn: &mut SqliteConnection,
        meeting_id: &str,
    ) -> Result<(), SqlxError> {
        let has_active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM transcript_versions WHERE meeting_id = ? AND is_active = 1)",
        )
        .bind(meeting_id)
        .fetch_one(&mut *conn)
        .await?;
        if has_active {
            return Ok(());
        }

        let rows = sqlx::query(
            "SELECT id, transcript, timestamp, audio_start_time, audio_end_time, duration,
                    speaker, summary, action_items, key_points
             FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time ASC, rowid ASC",
        )
        .bind(meeting_id)
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }

        use sqlx::Row;
        let segments = rows
            .iter()
            .map(|r| {
                Ok(StoredTranscriptSegment {
                    id: r.try_get(0)?,
                    text: r.try_get(1)?,
                    timestamp: r.try_get(2)?,
                    audio_start_time: r.try_get(3)?,
                    audio_end_time: r.try_get(4)?,
                    duration: r.try_get(5)?,
                    speaker: r.try_get(6)?,
                    summary: r.try_get(7)?,
                    action_items: r.try_get(8)?,
                    key_points: r.try_get(9)?,
                })
            })
            .collect::<Result<Vec<_>, SqlxError>>()?;
        let json = serde_json::to_string(&segments).map_err(|e| SqlxError::Encode(Box::new(e)))?;

        // An original saved earlier is kept as it is. If it differs from these rows, they
        // get their own label instead of being dropped.
        let originals: Vec<(String, String)> = sqlx::query_as(
            "SELECT model, segments_json FROM transcript_versions
             WHERE meeting_id = ? AND provider = ? AND language = 'auto'",
        )
        .bind(meeting_id)
        .bind(ORIGINAL_PROVIDER)
        .fetch_all(&mut *conn)
        .await?;
        if originals.iter().any(|(_, saved)| *saved == json) {
            return Ok(());
        }
        let taken = |label: &str| originals.iter().any(|(model, _)| model == label);
        let model = std::iter::once(ORIGINAL_MODEL.to_string())
            .chain((2..).map(|n| format!("{ORIGINAL_MODEL} ({n})")))
            .find(|label| !taken(label))
            .expect("an unused label exists");

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO transcript_versions
               (id, meeting_id, provider, model, language, segments_json, segment_count, duration_seconds, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, 'auto', ?, ?, NULL, 0, ?, ?)",
        )
        .bind(format!("tv-{}", Uuid::new_v4()))
        .bind(meeting_id)
        .bind(ORIGINAL_PROVIDER)
        .bind(model)
        .bind(json)
        .bind(segments.len() as i64)
        .bind(&now)
        .bind(&now)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Saves `segments` as the active version for the key and makes them the meeting's
    /// `transcripts`. Run it inside the caller's transaction.
    pub async fn upsert_active_version_and_replace_transcripts(
        conn: &mut SqliteConnection,
        meeting_id: &str,
        provider: Option<&str>,
        model: &str,
        language: Option<&str>,
        segments: &[TranscriptSegment],
        duration_seconds: Option<f64>,
    ) -> Result<(), SqlxError> {
        let (provider, model, language) = canonical_key(provider, model, language);
        let json = serde_json::to_string(segments).map_err(|e| SqlxError::Encode(Box::new(e)))?;

        Self::snapshot_unversioned_transcripts_if_needed(conn, meeting_id).await?;

        sqlx::query("UPDATE transcript_versions SET is_active = 0 WHERE meeting_id = ?")
            .bind(meeting_id)
            .execute(&mut *conn)
            .await?;

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO transcript_versions
               (id, meeting_id, provider, model, language, segments_json, segment_count, duration_seconds, is_active, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?, ?)
             ON CONFLICT(meeting_id, provider, model, language) DO UPDATE SET
               segments_json = excluded.segments_json,
               segment_count = excluded.segment_count,
               duration_seconds = excluded.duration_seconds,
               is_active = 1,
               updated_at = excluded.updated_at",
        )
        .bind(format!("tv-{}", Uuid::new_v4()))
        .bind(meeting_id)
        .bind(&provider)
        .bind(&model)
        .bind(&language)
        .bind(json)
        .bind(segments.len() as i64)
        .bind(duration_seconds)
        .bind(&now)
        .bind(&now)
        .execute(&mut *conn)
        .await?;

        let stored: Vec<StoredTranscriptSegment> = segments.iter().map(Into::into).collect();
        replace_transcripts(conn, meeting_id, &stored).await
    }

    /// The non-empty version saved under this key, if any.
    pub async fn find_version(
        pool: &SqlitePool,
        meeting_id: &str,
        provider: Option<&str>,
        model: &str,
        language: Option<&str>,
    ) -> Result<Option<TranscriptVersionInfo>, SqlxError> {
        let (provider, model, language) = canonical_key(provider, model, language);
        sqlx::query_as(&format!(
            "SELECT {INFO_COLUMNS} FROM transcript_versions
             WHERE meeting_id = ? AND provider = ? AND model = ? AND language = ? AND segment_count > 0"
        ))
        .bind(meeting_id)
        .bind(provider)
        .bind(model)
        .bind(language)
        .fetch_optional(pool)
        .await
    }

    /// All versions of a meeting, oldest first (a stable order for switchers).
    pub async fn list_versions(
        pool: &SqlitePool,
        meeting_id: &str,
    ) -> Result<Vec<TranscriptVersionInfo>, SqlxError> {
        sqlx::query_as(&format!(
            "SELECT {INFO_COLUMNS} FROM transcript_versions
             WHERE meeting_id = ? ORDER BY created_at ASC, rowid ASC"
        ))
        .bind(meeting_id)
        .fetch_all(pool)
        .await
    }

    /// Makes a saved version the meeting's transcript, atomically. Missing, empty or
    /// unreadable versions are rejected before anything is written.
    pub async fn activate_version(
        pool: &SqlitePool,
        meeting_id: &str,
        version_id: &str,
    ) -> Result<(TranscriptVersionInfo, Vec<TranscriptSegment>), SqlxError> {
        let mut conn = pool.acquire().await?;
        let mut tx = begin_immediate(&mut conn).await?;

        let row: Option<(String, bool)> = sqlx::query_as(
            "SELECT segments_json, is_active FROM transcript_versions WHERE id = ? AND meeting_id = ?",
        )
        .bind(version_id)
        .bind(meeting_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((json, is_active)) = row else {
            return Err(SqlxError::RowNotFound);
        };
        let segments: Vec<StoredTranscriptSegment> = serde_json::from_str(&json)
            .map_err(|_| SqlxError::Protocol("The saved transcript is unreadable".to_string()))?;
        if segments.is_empty() {
            return Err(SqlxError::Protocol("The saved transcript is empty".to_string()));
        }

        // Already the meeting's transcript: nothing to rewrite
        if !is_active {
            Self::snapshot_unversioned_transcripts_if_needed(&mut tx, meeting_id).await?;
            sqlx::query("UPDATE transcript_versions SET is_active = (id = ?) WHERE meeting_id = ?")
                .bind(version_id)
                .bind(meeting_id)
                .execute(&mut *tx)
                .await?;
            replace_transcripts(&mut tx, meeting_id, &segments).await?;
        }

        let info: TranscriptVersionInfo =
            sqlx::query_as(&format!("SELECT {INFO_COLUMNS} FROM transcript_versions WHERE id = ?"))
                .bind(version_id)
                .fetch_one(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok((info, segments.into_iter().map(Into::into).collect()))
    }
}

async fn replace_transcripts(
    conn: &mut SqliteConnection,
    meeting_id: &str,
    segments: &[StoredTranscriptSegment],
) -> Result<(), SqlxError> {
    sqlx::query("DELETE FROM transcripts WHERE meeting_id = ?")
        .bind(meeting_id)
        .execute(&mut *conn)
        .await?;
    for segment in segments {
        sqlx::query(
            "INSERT INTO transcripts
               (id, meeting_id, transcript, timestamp, audio_start_time, audio_end_time, duration,
                speaker, summary, action_items, key_points)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&segment.id)
        .bind(meeting_id)
        .bind(&segment.text)
        .bind(&segment.timestamp)
        .bind(segment.audio_start_time)
        .bind(segment.audio_end_time)
        .bind(segment.duration)
        .bind(&segment.speaker)
        .bind(&segment.summary)
        .bind(&segment.action_items)
        .bind(&segment.key_points)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::repositories::meeting::MeetingsRepository;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn pool_with_meeting(meeting_id: &str) -> SqlitePool {
        let pool = SqlitePoolOptions::new().max_connections(1).connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES (?, 'T', '2026-01-01', '2026-01-01')")
            .bind(meeting_id)
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    fn seg(id: &str, text: &str, start: f64) -> TranscriptSegment {
        TranscriptSegment {
            id: id.into(),
            text: text.into(),
            timestamp: "[00:00]".into(),
            audio_start_time: Some(start),
            audio_end_time: Some(start + 1.0),
            duration: Some(1.0),
        }
    }

    async fn transcript_texts(pool: &SqlitePool, meeting_id: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT transcript FROM transcripts WHERE meeting_id = ? ORDER BY audio_start_time")
            .bind(meeting_id)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    async fn save(pool: &SqlitePool, provider: &str, model: &str, language: Option<&str>, texts: &[&str]) {
        let segments: Vec<_> = texts.iter().enumerate().map(|(i, t)| seg(&format!("{provider}-{model}-{i}"), t, i as f64)).collect();
        let mut conn = pool.acquire().await.unwrap();
        let mut tx = conn.begin().await.unwrap();
        TranscriptVersionsRepository::upsert_active_version_and_replace_transcripts(
            &mut tx, "m1", Some(provider), model, language, &segments, Some(10.0),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[test]
    fn keys_are_normalized() {
        assert_eq!(normalize_provider(None), "whisper");
        assert_eq!(normalize_provider(Some(" LocalWhisper ")), "whisper");
        assert_eq!(normalize_provider(Some("OpenAI")), "openai");
        assert_eq!(normalize_provider(Some("tinyasr")), "tinyasr");
        assert_eq!(normalize_model("  large-v3 "), "large-v3");
        assert_eq!(normalize_language("parakeet", Some("fr")), "auto");
        assert_eq!(normalize_language("whisper", None), "auto");
        assert_eq!(normalize_language("whisper", Some(" AUTO ")), "auto");
        assert_eq!(normalize_language("whisper", Some("auto-translate")), "auto-translate");
        for p in ["openai", "openrouter", "tinyasr"] {
            assert_eq!(normalize_language(p, Some("auto-translate")), "auto", "{p}");
        }
        assert_eq!(normalize_language("openai", Some(" EN ")), "en");
        assert_eq!(
            canonical_key(Some("localWhisper"), " base ", Some("auto")),
            ("whisper".into(), "base".into(), "auto".into())
        );
    }

    #[tokio::test]
    async fn legacy_transcript_is_kept_as_original_before_the_first_retranscription() {
        let pool = pool_with_meeting("m1").await;
        // A transcript saved before versions existed (e.g. a live recording)
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time) VALUES ('t2', 'm1', 'second', '', 2.0), ('t1', 'm1', 'first', '', 1.0)")
            .execute(&pool)
            .await
            .unwrap();

        save(&pool, "openai", "gpt-4o-transcribe", None, &["cloud"]).await;
        assert_eq!(transcript_texts(&pool, "m1").await, ["cloud"]);

        let versions = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap();
        assert_eq!(versions.len(), 2);
        let original = &versions[0];
        assert_eq!((original.provider.as_str(), original.model.as_str(), original.is_active), (ORIGINAL_PROVIDER, ORIGINAL_MODEL, false));
        assert_eq!(original.segment_count, 2);
        assert!(versions[1].is_active);

        // Switching back restores the legacy rows in order, with their ids
        let (info, segments) = TranscriptVersionsRepository::activate_version(&pool, "m1", &original.id).await.unwrap();
        assert!(info.is_active);
        assert_eq!(segments.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["t1", "t2"]);
        assert_eq!(transcript_texts(&pool, "m1").await, ["first", "second"]);

        // A later retranscription does not snapshot again: the original stays one row
        save(&pool, "whisper", "base", None, &["local"]).await;
        let versions = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap();
        assert_eq!(versions.len(), 3);
        assert_eq!(versions.iter().filter(|v| v.is_active).count(), 1);
    }

    #[tokio::test]
    async fn versions_are_cached_per_key_and_force_overwrites_in_place() {
        let pool = pool_with_meeting("m1").await;
        save(&pool, "localWhisper", "base", Some("auto"), &["a"]).await;
        save(&pool, "openai", "gpt-4o-transcribe", Some("en"), &["b"]).await;

        let hit = TranscriptVersionsRepository::find_version(&pool, "m1", Some("whisper"), " base ", None).await.unwrap();
        let hit = hit.expect("whisper/base/auto is cached");
        assert!(!hit.is_active);
        assert!(TranscriptVersionsRepository::find_version(&pool, "m1", Some("openai"), "gpt-4o-transcribe", Some("fr")).await.unwrap().is_none());

        // A forced re-run of the same key replaces the row instead of adding one
        save(&pool, "whisper", "base", None, &["a2", "a3"]).await;
        let versions = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap();
        assert_eq!(versions.len(), 2);
        let whisper = versions.iter().find(|v| v.provider == "whisper").unwrap();
        assert_eq!((whisper.id.as_str(), whisper.segment_count, whisper.is_active), (hit.id.as_str(), 2, true));
        assert_eq!(transcript_texts(&pool, "m1").await, ["a2", "a3"]);
    }

    #[tokio::test]
    async fn activation_rejects_unknown_empty_and_corrupt_versions_without_writing() {
        let pool = pool_with_meeting("m1").await;
        save(&pool, "whisper", "base", None, &["kept"]).await;
        for (id, json) in [("empty", "[]"), ("corrupt", "{not json")] {
            sqlx::query("INSERT INTO transcript_versions (id, meeting_id, provider, model, segments_json, created_at, updated_at) VALUES (?, 'm1', 'openai', ?, ?, 'x', 'x')")
                .bind(id)
                .bind(id)
                .bind(json)
                .execute(&pool)
                .await
                .unwrap();
        }
        for id in ["empty", "corrupt", "missing"] {
            assert!(TranscriptVersionsRepository::activate_version(&pool, "m1", id).await.is_err(), "{id}");
        }
        // Another meeting's version id is not accepted either
        let whisper_id = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap()[0].id.clone();
        assert!(TranscriptVersionsRepository::activate_version(&pool, "other", &whisper_id).await.is_err());

        assert_eq!(transcript_texts(&pool, "m1").await, ["kept"]);
        let active: Vec<_> = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap().into_iter().filter(|v| v.is_active).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].id, whisper_id);
        // Empty versions are never cache hits
        assert!(TranscriptVersionsRepository::find_version(&pool, "m1", Some("openai"), "empty", None).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn legacy_speaker_and_notes_columns_survive_snapshot_and_restore() {
        let pool = pool_with_meeting("m1").await;
        sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time, speaker, summary, action_items, key_points) VALUES ('t1', 'm1', 'hi', '', 1.0, 'mic', 's', 'a', 'k')")
            .execute(&pool)
            .await
            .unwrap();
        save(&pool, "whisper", "base", None, &["new"]).await;
        let original = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap().remove(0);
        TranscriptVersionsRepository::activate_version(&pool, "m1", &original.id).await.unwrap();

        let row: (String, Option<String>, Option<String>, Option<String>, Option<String>) =
            sqlx::query_as("SELECT transcript, speaker, summary, action_items, key_points FROM transcripts WHERE meeting_id = 'm1'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row, ("hi".into(), Some("mic".into()), Some("s".into()), Some("a".into()), Some("k".into())));
    }

    #[tokio::test]
    async fn unversioned_transcript_never_overwrites_or_drops_an_inactive_original() {
        let pool = pool_with_meeting("m1").await;
        let legacy = |text: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE transcript_versions SET is_active = 0").execute(&pool).await.unwrap();
                sqlx::query("DELETE FROM transcripts").execute(&pool).await.unwrap();
                sqlx::query("INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_start_time) VALUES ('t1', 'm1', ?, '', 1.0)")
                    .bind(text)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        let originals = || async {
            let mut models: Vec<String> = TranscriptVersionsRepository::list_versions(&pool, "m1")
                .await
                .unwrap()
                .into_iter()
                .filter(|v| v.provider == ORIGINAL_PROVIDER)
                .map(|v| v.model)
                .collect();
            models.sort();
            models
        };

        legacy("first").await;
        save(&pool, "whisper", "base", None, &["a"]).await;
        // Same unversioned text again: no duplicate
        legacy("first").await;
        save(&pool, "whisper", "base", None, &["a"]).await;
        assert_eq!(originals().await, [ORIGINAL_MODEL]);
        // Different unversioned text: kept under the next free label
        legacy("second").await;
        save(&pool, "whisper", "base", None, &["a"]).await;
        assert_eq!(originals().await, [ORIGINAL_MODEL.to_string(), format!("{ORIGINAL_MODEL} (2)")]);

        let second = TranscriptVersionsRepository::list_versions(&pool, "m1")
            .await
            .unwrap()
            .into_iter()
            .find(|v| v.model.ends_with("(2)"))
            .unwrap();
        TranscriptVersionsRepository::activate_version(&pool, "m1", &second.id).await.unwrap();
        assert_eq!(transcript_texts(&pool, "m1").await, ["second"]);
    }

    #[tokio::test]
    async fn activating_the_active_version_leaves_transcripts_untouched() {
        let pool = pool_with_meeting("m1").await;
        save(&pool, "whisper", "base", None, &["a"]).await;
        let active = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap().remove(0);
        // A marker the activation would erase if it rewrote the rows
        sqlx::query("UPDATE transcripts SET speaker = 'marker' WHERE meeting_id = 'm1'").execute(&pool).await.unwrap();

        let (info, segments) = TranscriptVersionsRepository::activate_version(&pool, "m1", &active.id).await.unwrap();
        assert!(info.is_active);
        assert_eq!(segments.len(), 1);
        let speaker: Option<String> = sqlx::query_scalar("SELECT speaker FROM transcripts WHERE meeting_id = 'm1'").fetch_one(&pool).await.unwrap();
        assert_eq!(speaker.as_deref(), Some("marker"));
    }

    /// Concurrent read-then-write activations on separate connections must queue on the
    /// write lock rather than fail with `database is locked`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_activations_do_not_fail_with_database_locked() {
        let dir = tempfile::tempdir().unwrap();
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(dir.path().join("t.db"))
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);
        let pool = SqlitePoolOptions::new().max_connections(4).connect_with(options).await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES ('m1', 'T', 'x', 'x')").execute(&pool).await.unwrap();
        save(&pool, "whisper", "base", None, &["a"]).await;
        save(&pool, "openai", "gpt-4o-transcribe", None, &["b"]).await;
        let ids: Vec<String> = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap().into_iter().map(|v| v.id).collect();

        let tasks: Vec<_> = (0..24)
            .map(|i| {
                let (pool, id) = (pool.clone(), ids[i % 2].clone());
                tokio::spawn(async move { TranscriptVersionsRepository::activate_version(&pool, "m1", &id).await.map(|_| ()) })
            })
            .collect();
        for t in tasks {
            t.await.unwrap().expect("activation succeeds under contention");
        }
        let active = TranscriptVersionsRepository::list_versions(&pool, "m1").await.unwrap().into_iter().filter(|v| v.is_active).count();
        assert_eq!(active, 1);
    }

    #[tokio::test]
    async fn deleting_a_meeting_deletes_its_versions() {
        let pool = pool_with_meeting("m1").await;
        save(&pool, "whisper", "base", None, &["a"]).await;
        assert!(MeetingsRepository::delete_meeting(&pool, "m1").await.unwrap());
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcript_versions").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
    }
}

// Retranscription module - allows re-processing stored audio with different settings

use crate::audio::decoder::decode_audio_file;
use crate::audio::vad::get_speech_chunks_with_progress;
use super::common::{create_transcript_segments, get_or_init_cloud_provider, split_segment_at_silence, unwritten_files_warning, write_transcripts_json};
use super::constants::AUDIO_EXTENSIONS;
use crate::config::{DEFAULT_WHISPER_MODEL, DEFAULT_PARAKEET_MODEL};
use crate::database::repositories::transcript_version::{begin_immediate, TranscriptVersionInfo, TranscriptVersionsRepository};
use crate::parakeet_engine::ParakeetEngine;
use crate::state::AppState;
use crate::whisper_engine::WhisperEngine;
use anyhow::{anyhow, Result};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// Global flag to track if retranscription is in progress
static RETRANSCRIPTION_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// Global flag to signal cancellation
static RETRANSCRIPTION_CANCELLED: AtomicBool = AtomicBool::new(false);

/// RAII guard for RETRANSCRIPTION_IN_PROGRESS flag
/// Ensures flag is cleared even if retranscription panics or returns early
struct RetranscriptionGuard;

impl RetranscriptionGuard {
    /// Create guard, mark a job in progress atomically, and clear any stale cancellation
    /// before returning so an immediate cancel after `start_retranscription_command` returns
    /// is never erased by the spawned task.
    fn acquire() -> Result<Self, String> {
        if RETRANSCRIPTION_IN_PROGRESS
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("Retranscription already in progress".to_string());
        }
        RETRANSCRIPTION_CANCELLED.store(false, Ordering::SeqCst);
        Ok(RetranscriptionGuard)
    }
}

impl Drop for RetranscriptionGuard {
    fn drop(&mut self) {
        RETRANSCRIPTION_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

/// VAD redemption time in milliseconds - bridges natural pauses in speech
/// Batch processing needs longer redemption (2000ms) than the live pipeline
/// (500ms) because the entire file is processed at once by VAD with no
/// latency requirement, and short redemption fragments speech at every
/// natural sentence/topic pause (500ms-2s)
const VAD_REDEMPTION_TIME_MS: u32 = 2000;

/// Progress update emitted during retranscription
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetranscriptionProgress {
    pub meeting_id: String,
    pub stage: String, // "decoding", "transcribing", "saving"
    pub progress_percentage: u32,
    pub message: String,
}

/// Result of retranscription
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetranscriptionResult {
    pub meeting_id: String,
    pub segments_count: usize,
    pub duration_seconds: f64,
    pub language: Option<String>,
    /// A saved transcript was switched to instead of transcribing
    #[serde(default)]
    pub from_cache: bool,
}

/// Error during retranscription
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetranscriptionError {
    pub meeting_id: String,
    pub error: String,
}

/// Whether a batch job with this provider runs in the cloud and therefore never
/// loads a local Whisper or Parakeet engine. Any other value means a local engine.
pub(super) fn is_cloud_provider(provider: Option<&str>) -> bool {
    matches!(engine_provider(provider), "openai" | "openrouter")
}

/// The engine a batch job with this provider runs, as the dispatch in
/// `run_retranscription` and import picks it: anything unrecognised runs Whisper.
/// Case and surrounding whitespace are ignored, as in `normalize_provider`.
pub(super) fn engine_provider(provider: Option<&str>) -> &'static str {
    match provider.unwrap_or("").trim().to_lowercase().as_str() {
        "parakeet" => "parakeet",
        "tinyasr" => "tinyasr",
        "openai" => "openai",
        "openrouter" => "openrouter",
        _ => "whisper",
    }
}

/// Check if retranscription is currently in progress
pub fn is_retranscription_in_progress() -> bool {
    RETRANSCRIPTION_IN_PROGRESS.load(Ordering::SeqCst)
}

/// Cancel ongoing retranscription
pub fn cancel_retranscription() {
    RETRANSCRIPTION_CANCELLED.store(true, Ordering::SeqCst);
}

/// Start retranscription of a meeting's audio
pub async fn start_retranscription<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    meeting_folder_path: String,
    language: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    force: Option<bool>,
) -> Result<RetranscriptionResult> {
    // Acquire guard - ensures flag is cleared even on panic/early return
    let guard = RetranscriptionGuard::acquire().map_err(|e| anyhow!(e))?;
    start_retranscription_with_guard(app, meeting_id, meeting_folder_path, language, model, provider, force, guard).await
}

/// `start_retranscription` for a caller that already holds the guard, so no other job
/// can start between its check and this one.
#[allow(clippy::too_many_arguments)]
async fn start_retranscription_with_guard<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    meeting_folder_path: String,
    language: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    force: Option<bool>,
    _guard: RetranscriptionGuard,
) -> Result<RetranscriptionResult> {
    let mut engine_invoked = false;
    let result = run_retranscription(
        app.clone(),
        meeting_id.clone(),
        meeting_folder_path,
        language,
        model,
        provider.clone(),
        force.unwrap_or(false),
        &mut engine_invoked,
    )
    .await;

    // Unload the engine after the batch job (success, failure, or cancellation), but only
    // if this job got as far as loading a local one: otherwise (cloud, a saved transcript,
    // an early error) any loaded engine belongs to someone else.
    if engine_invoked {
        super::common::unload_engine_after_batch(Some(engine_provider(provider.as_deref()))).await;
    }

    // Guard will automatically clear flag on drop
    // No need for manual: RETRANSCRIPTION_IN_PROGRESS.store(false, Ordering::SeqCst);

    match &result {
        Ok(res) => {
            let _ = app.emit(
                "retranscription-complete",
                serde_json::json!({
                    "meeting_id": res.meeting_id,
                    "segments_count": res.segments_count,
                    "duration_seconds": res.duration_seconds,
                    "language": res.language,
                    "from_cache": res.from_cache
                }),
            );
        }
        Err(e) => {
            let _ = app.emit(
                "retranscription-error",
                RetranscriptionError {
                    meeting_id: meeting_id.clone(),
                    error: e.to_string(),
                },
            );
        }
    }

    result
}

/// Find audio file in meeting folder
/// Tries common names first, then scans for any file with an audio extension
fn find_audio_file(folder: &Path) -> Result<PathBuf> {
    let candidates = [
        "audio.mp4", "audio.m4a", "audio.wav", "audio.mp3",
        "audio.flac", "audio.ogg", "recording.mp4",
        "audio.mkv", "audio.webm", "audio.wma",
    ];

    for name in candidates {
        let path = folder.join(name);
        if path.exists() {
            return Ok(path);
        }
    }

    // Fallback: scan folder for any file with an audio extension
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(ext) = path.extension() {
                let ext = ext.to_string_lossy().to_lowercase();
                if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
                    return Ok(path);
                }
            }
        }
    }

    Err(anyhow!("No audio file found in: {}", folder.display()))
}

/// Internal function to run retranscription
async fn run_retranscription<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    meeting_folder_path: String,
    language: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    force: bool,
    // Set once a local engine may have been loaded, so the caller knows to unload it
    engine_invoked: &mut bool,
) -> Result<RetranscriptionResult> {
    let folder_path = PathBuf::from(&meeting_folder_path);

    // Determine which provider to use (default to whisper)
    let version_provider = engine_provider(provider.as_deref());
    let use_parakeet = version_provider == "parakeet";
    let use_tinyasr = version_provider == "tinyasr";
    let use_cloud = is_cloud_provider(Some(version_provider));

    info!(
        "Starting retranscription for meeting {} with language {:?}, model {:?}, provider {:?}, force {}",
        meeting_id, language, model, provider, force
    );

    let pool = app
        .try_state::<AppState>()
        .ok_or_else(|| anyhow!("App state not available"))?
        .db_manager
        .pool()
        .clone();

    // The model this job transcribes with, resolved as the engine loaders below would,
    // before any audio work: it is the saved-transcript key, and the loaders get it as is
    let resolved_model = resolve_batch_model(&app, &pool, version_provider, model.as_deref()).await?;

    if !force {
        let cached = TranscriptVersionsRepository::find_version(
            &pool,
            &meeting_id,
            Some(version_provider),
            &resolved_model,
            language.as_deref(),
        )
        .await
        .map_err(|e| anyhow!("Failed to look up saved transcripts: {}", e))?;
        if let Some(version) = cached {
            info!("Using saved transcript version {} for meeting {}", version.id, meeting_id);
            return use_saved_version(&app, &pool, meeting_id, &folder_path, &version.id, language).await;
        }
    }

    let audio_path = find_audio_file(&folder_path)?;

    // Emit progress: decoding
    emit_progress(&app, &meeting_id, "decoding", 5, "Decoding audio file...");

    // Check for cancellation
    if RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst) {
        return Err(anyhow!("Retranscription cancelled"));
    }

    // Decode the audio file to 16kHz mono (CPU-intensive, run in blocking task)
    let path_for_decode = audio_path.clone();
    let decoded = tokio::task::spawn_blocking(move || {
        decode_audio_file(&path_for_decode)
    })
    .await
    .map_err(|e| anyhow!("Decode task panicked: {}", e))??;
    let duration_seconds = decoded.duration_seconds;

    info!(
        "Decoded audio: {:.2}s, {}Hz, {} channels",
        duration_seconds, decoded.source_sample_rate, decoded.source_channels
    );
    let audio_samples = decoded.samples;

    emit_progress(&app, &meeting_id, "vad", 20, "Detecting speech segments...");

    // Check for cancellation
    if RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst) {
        return Err(anyhow!("Retranscription cancelled"));
    }

    // Use VAD to find natural speech boundaries (same approach as live transcription)
    // IMPORTANT: Run VAD in a blocking task to avoid blocking the async runtime
    // For large files (35+ minutes), VAD processing can take several minutes
    let app_for_vad = app.clone();
    let meeting_id_for_vad = meeting_id.clone();

    let speech_segments = tokio::task::spawn_blocking(move || {
        get_speech_chunks_with_progress(
            &audio_samples,
            VAD_REDEMPTION_TIME_MS,
            |vad_progress, segments_found| {
                // Map VAD progress (0-100) to overall progress (20-25)
                let overall_progress = 20 + (vad_progress as f32 * 0.05) as u32;
                emit_progress(
                    &app_for_vad,
                    &meeting_id_for_vad,
                    "vad",
                    overall_progress,
                    &format!("Detecting speech segments... {}% ({} found)", vad_progress, segments_found),
                );

                // Return false to cancel if cancellation requested
                !RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst)
            },
        )
    })
    .await
    .map_err(|e| anyhow!("VAD task panicked: {}", e))?
    .map_err(|e| anyhow!("VAD processing failed: {}", e))?;

    let total_segments = speech_segments.len();
    info!("VAD detected {} speech segments (redemption_time={}ms)", total_segments, VAD_REDEMPTION_TIME_MS);

    // Diagnostic: log segment duration distribution
    if !speech_segments.is_empty() {
        let durations_ms: Vec<f64> = speech_segments.iter()
            .map(|s| s.end_timestamp_ms - s.start_timestamp_ms)
            .collect();
        let total_speech_ms: f64 = durations_ms.iter().sum();
        let avg_duration = total_speech_ms / durations_ms.len() as f64;
        let min_duration = durations_ms.iter().cloned().fold(f64::INFINITY, f64::min);
        let max_duration = durations_ms.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        info!(
            "VAD segment stats: avg={:.0}ms, min={:.0}ms, max={:.0}ms, total_speech={:.1}s/{:.1}s ({:.0}%)",
            avg_duration, min_duration, max_duration,
            total_speech_ms / 1000.0, duration_seconds,
            (total_speech_ms / 1000.0 / duration_seconds) * 100.0
        );
        // Log first 10 segments for detailed inspection
        for (i, seg) in speech_segments.iter().take(10).enumerate() {
            let dur = seg.end_timestamp_ms - seg.start_timestamp_ms;
            debug!("  Segment {}: {:.0}ms-{:.0}ms ({:.0}ms, {} samples)",
                i, seg.start_timestamp_ms, seg.end_timestamp_ms, dur, seg.samples.len());
        }
        if total_segments > 10 {
            debug!("  ... and {} more segments", total_segments - 10);
        }
    }

    if total_segments == 0 {
        warn!("No speech detected in audio");
        return Err(anyhow!("No speech detected in audio file"));
    }

    emit_progress(&app, &meeting_id, "transcribing", 25, "Loading transcription engine...");

    // Initialize the appropriate engine once (not per-segment)
    *engine_invoked = !use_cloud;
    let whisper_engine = if !use_parakeet && !use_tinyasr && !use_cloud {
        Some(get_or_init_whisper(&app, Some(&resolved_model)).await?)
    } else {
        None
    };
    let parakeet_engine = if use_parakeet {
        Some(get_or_init_parakeet(&app, Some(&resolved_model)).await?)
    } else {
        None
    };
    // Trait-based engines (cloud, TinyASR) share one transcription path below
    let provider_engine: Option<Arc<dyn crate::audio::transcription::TranscriptionProvider>> =
        if use_cloud {
            Some(get_or_init_cloud_provider(&app, version_provider, Some(&resolved_model)).await?)
        } else if use_tinyasr {
            let snapshot = crate::tinyasr_engine::commands::ensure_model_loaded(&app, Some(&resolved_model))
                .await
                .map_err(|e| anyhow!(e))?;
            let tinyasr = crate::audio::transcription::TinyAsrProvider::new(snapshot);
            tinyasr.check_language(language.as_deref()).map_err(|e| anyhow!(e))?;
            Some(Arc::new(tinyasr))
        } else {
            None
        };

    // Split very long segments at silence boundaries for better transcription quality.
    // Hard cuts at arbitrary sample positions lose words at boundaries. Instead, scan
    // for the lowest-energy window near the target split point and cut there.
    const MAX_SEGMENT_SAMPLES: usize = 25 * 16000; // 25 seconds at 16kHz

    let mut processable_segments: Vec<crate::audio::vad::SpeechSegment> = Vec::new();
    for segment in speech_segments {
        if segment.samples.len() > MAX_SEGMENT_SAMPLES {
            debug!(
                "Splitting large segment ({:.0}ms, {} samples) at silence boundaries",
                segment.end_timestamp_ms - segment.start_timestamp_ms,
                segment.samples.len()
            );

            let sub_segments = split_segment_at_silence(&segment, MAX_SEGMENT_SAMPLES);
            debug!("Split into {} sub-segments", sub_segments.len());
            processable_segments.extend(sub_segments);
        } else {
            processable_segments.push(segment);
        }
    }

    let processable_count = processable_segments.len();
    info!("Processing {} segments (after splitting)", processable_count);

    // Process each speech segment with progress updates
    let mut all_transcripts: Vec<(String, f64, f64)> = Vec::new(); // (text, start_ms, end_ms)
    let mut total_confidence = 0.0f32;
    let mut suppressed_script_segments: usize = 0;

    for (i, segment) in processable_segments.iter().enumerate() {
        // Check for cancellation before each segment
        if RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst) {
            return Err(anyhow!("Retranscription cancelled"));
        }

        // Calculate progress (25% to 80% range for transcription)
        let progress = 25 + ((i as f32 / processable_count as f32) * 55.0) as u32;
        let segment_duration_sec = (segment.end_timestamp_ms - segment.start_timestamp_ms) / 1000.0;
        emit_progress(
            &app,
            &meeting_id,
            "transcribing",
            progress,
            &format!(
                "Transcribing segment {} of {} ({:.1}s)...",
                i + 1,
                processable_count,
                segment_duration_sec
            ),
        );

        // Skip very short segments (< 100ms of audio = 1600 samples at 16kHz)
        if segment.samples.len() < 1600 {
            debug!("Skipping short segment {} with {} samples", i, segment.samples.len());
            continue;
        }

        // Transcribe this segment
        let (text, conf) = if use_parakeet {
            let engine = parakeet_engine.as_ref().unwrap();
            let text = engine
                .transcribe_audio(segment.samples.clone())
                .await
                .map_err(|e| anyhow!("Parakeet transcription failed on segment {}: {}", i, e))?;
            (text, 0.9f32)
        } else if let Some(engine) = provider_engine.as_ref() {
            use crate::audio::transcription::provider::TranscriptionError;
            match engine.transcribe(segment.samples.clone(), language.clone()).await {
                Ok(result) => (result.text, 0.9f32),
                // One noisy segment in the wrong script must not abort the job
                Err(TranscriptionError::ScriptMismatch { .. }) => {
                    suppressed_script_segments += 1;
                    continue;
                }
                Err(e) => return Err(anyhow!("{} transcription failed on segment {}: {}", engine.provider_name(), i, e)),
            }
        } else {
            let engine = whisper_engine.as_ref().unwrap();
            let (text, conf, _) = engine
                .transcribe_audio_with_confidence(segment.samples.clone(), language.clone())
                .await
                .map_err(|e| anyhow!("Whisper transcription failed on segment {}: {}", i, e))?;
            (text, conf)
        };

        // Skip empty transcripts
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            debug!(
                "Segment {}/{}: {:.1}s, conf={:.2}, text='{}'",
                i + 1, processable_count, segment_duration_sec, conf,
                if trimmed.len() > 80 { let mut end = 80; while !trimmed.is_char_boundary(end) { end -= 1; } &trimmed[..end] } else { trimmed }
            );
            all_transcripts.push((text, segment.start_timestamp_ms, segment.end_timestamp_ms));
            total_confidence += conf;
        } else {
            debug!("Segment {}/{}: {:.1}s — empty transcription", i + 1, processable_count, segment_duration_sec);
        }
    }

    let transcribed_count = all_transcripts.len();
    let avg_confidence = if transcribed_count > 0 {
        total_confidence / transcribed_count as f32
    } else {
        0.0
    };

    info!(
        "Transcription complete: {} segments transcribed out of {}, avg confidence: {:.2}",
        transcribed_count, processable_count, avg_confidence
    );
    if suppressed_script_segments > 0 {
        warn!(
            "Skipped {} segments whose output script did not match the selected language",
            suppressed_script_segments
        );
    }

    // Check for cancellation
    if RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst) {
        return Err(anyhow!("Retranscription cancelled"));
    }

    // Speech was detected but the engine returned no text for any segment (wrong
    // language, unsuitable model, empty cloud responses). Saving would replace
    // the existing transcript with nothing, so stop before the delete below.
    if all_transcripts.is_empty() {
        warn!("Retranscription produced no text; keeping the existing transcript");
        if suppressed_script_segments > 0 {
            return Err(anyhow!(
                "Retranscription produced no text: {} segments came back in a different script than the selected language. Check the language setting (or choose Auto Detect). The existing transcript was kept.",
                suppressed_script_segments
            ));
        }
        return Err(anyhow!(
            "Retranscription produced no text. The existing transcript was kept."
        ));
    }

    emit_progress(&app, &meeting_id, "saving", 80, "Saving transcripts...");

    // Create transcript segments with proper timestamps from VAD
    let segments = create_transcript_segments(&all_transcripts);

    // Save as the active version and replace `transcripts` in one transaction; a
    // transcript from before versioning is kept as the "original" version first
    let mut conn = pool.acquire().await.map_err(|e| anyhow!("DB error: {}", e))?;
    let mut tx = begin_immediate(&mut conn)
        .await
        .map_err(|e| anyhow!("Failed to start transaction: {}", e))?;

    TranscriptVersionsRepository::upsert_active_version_and_replace_transcripts(
        &mut tx,
        &meeting_id,
        Some(version_provider),
        &resolved_model,
        language.as_deref(),
        &segments,
        Some(duration_seconds),
    )
    .await
    .map_err(|e| anyhow!("Failed to save transcripts: {}", e))?;

    tx.commit().await
        .map_err(|e| anyhow!("Failed to commit transaction: {}", e))?;

    info!(
        "Updated {} transcripts for meeting {} in transaction",
        segments.len(),
        meeting_id
    );

    // Write updated transcripts.json and metadata.json to the meeting folder
    emit_progress(&app, &meeting_id, "saving", 90, "Writing transcript files...");

    let mut unwritten: Vec<&str> = Vec::new();
    if let Err(e) = write_transcripts_json(&folder_path, &segments) {
        warn!("Failed to write transcripts.json: {}", e);
        unwritten.push("transcripts.json");
    }

    // Find audio filename for metadata
    let audio_filename = audio_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio.mp4")
        .to_string();

    if let Err(e) = write_retranscription_metadata(
        &folder_path,
        &meeting_id,
        duration_seconds,
        &audio_filename,
    ) {
        warn!("Failed to update metadata.json: {}", e);
        unwritten.push("metadata.json");
    }

    if let Some((warning, details)) = unwritten_files_warning(&unwritten) {
        let _ = app.emit(
            "retranscription-warning",
            serde_json::json!({ "meeting_id": meeting_id, "warning": warning, "details": details }),
        );
    }

    if suppressed_script_segments > 0 {
        let _ = app.emit(
            "retranscription-warning",
            serde_json::json!({
                "meeting_id": meeting_id,
                "warning": format!("Skipped {} segment(s) in an unexpected script", suppressed_script_segments),
                "details": "Some segments did not match the selected language and were omitted. Check your language setting if this recording includes another language."
            }),
        );
    }

    emit_progress(&app, &meeting_id, "complete", 100, "Retranscription complete");

    Ok(RetranscriptionResult {
        meeting_id,
        segments_count: segments.len(),
        duration_seconds,
        language,
        from_cache: false,
    })
}

/// The model a batch job with `provider` (from `engine_provider`) transcribes with,
/// resolved exactly as its engine loader resolves a missing model.
async fn resolve_batch_model<R: Runtime>(
    app: &AppHandle<R>,
    pool: &sqlx::SqlitePool,
    provider: &str,
    model: Option<&str>,
) -> Result<String> {
    match (provider, model) {
        ("tinyasr", _) => crate::tinyasr_engine::commands::resolve_pack_name(app, model)
            .await
            .map_err(|e| anyhow!(e)),
        ("openai" | "openrouter", _) => super::common::resolve_cloud_model(pool, provider, model).await,
        (_, Some(m)) => Ok(m.to_string()),
        ("parakeet", None) => get_configured_parakeet_model(app).await,
        (_, None) => get_configured_whisper_model(app).await,
    }
}

/// User-facing message for a saved transcript that could not be activated.
fn activation_error(e: sqlx::Error) -> String {
    match e {
        sqlx::Error::RowNotFound => "The saved transcript was not found".to_string(),
        sqlx::Error::Protocol(msg) => msg,
        other => format!("Failed to switch transcripts: {}", other),
    }
}

/// Best-effort refresh of the meeting folder's transcripts.json after a switch.
/// Returns the (warning, details) to show when the file could not be written.
fn refresh_transcripts_json(folder: &Path, segments: &[crate::api::TranscriptSegment]) -> Option<(String, String)> {
    if !folder.is_dir() {
        return None;
    }
    let e = write_transcripts_json(folder, segments).err()?;
    warn!("Failed to write transcripts.json: {}", e);
    unwritten_files_warning(&["transcripts.json"])
}

/// After a switch, refreshes transcripts.json in the meeting's folder (from `meetings`,
/// else `fallback`) off the async runtime. Returns the warning to show if it failed.
async fn refresh_meeting_transcripts_json(
    pool: &sqlx::SqlitePool,
    meeting_id: &str,
    fallback: Option<PathBuf>,
    segments: Vec<crate::api::TranscriptSegment>,
) -> Option<(String, String)> {
    let folder: Option<String> = sqlx::query_scalar::<_, Option<String>>("SELECT folder_path FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .unwrap_or_else(|e| {
            warn!("Failed to read the meeting folder after a transcript switch: {}", e);
            None
        })
        .flatten();
    let folder = folder.filter(|f| !f.trim().is_empty()).map(PathBuf::from).or(fallback)?;
    tokio::task::spawn_blocking(move || refresh_transcripts_json(&folder, &segments))
        .await
        .unwrap_or_else(|e| {
            warn!("transcripts.json refresh task failed: {}", e);
            unwritten_files_warning(&["transcripts.json"])
        })
}

/// Cache hit: switch to the saved version. No audio is decoded and no engine is loaded.
async fn use_saved_version<R: Runtime>(
    app: &AppHandle<R>,
    pool: &sqlx::SqlitePool,
    meeting_id: String,
    folder: &Path,
    version_id: &str,
    language: Option<String>,
) -> Result<RetranscriptionResult> {
    emit_progress(app, &meeting_id, "saving", 50, "Loading saved transcript...");
    if RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst) {
        return Err(anyhow!("Retranscription cancelled"));
    }
    let (version, segments) = TranscriptVersionsRepository::activate_version(pool, &meeting_id, version_id)
        .await
        .map_err(|e| anyhow!(activation_error(e)))?;
    let segments_count = segments.len();

    if let Some((warning, details)) =
        refresh_meeting_transcripts_json(pool, &meeting_id, Some(folder.to_path_buf()), segments).await
    {
        let _ = app.emit(
            "retranscription-warning",
            serde_json::json!({ "meeting_id": meeting_id, "warning": warning, "details": details }),
        );
    }

    emit_progress(app, &meeting_id, "complete", 100, "Loaded saved transcript");
    Ok(RetranscriptionResult {
        meeting_id,
        segments_count,
        duration_seconds: version.duration_seconds.unwrap_or(0.0),
        language,
        from_cache: true,
    })
}

/// Emit progress event
fn emit_progress<R: Runtime>(
    app: &AppHandle<R>,
    meeting_id: &str,
    stage: &str,
    progress: u32,
    message: &str,
) {
    let _ = app.emit(
        "retranscription-progress",
        RetranscriptionProgress {
            meeting_id: meeting_id.to_string(),
            stage: stage.to_string(),
            progress_percentage: progress,
            message: message.to_string(),
        },
    );
}

/// Get or initialize the Whisper engine, auto-loading the model if needed
/// If `requested_model` is provided, ensures that specific model is loaded
async fn get_or_init_whisper<R: Runtime>(
    app: &AppHandle<R>,
    requested_model: Option<&str>,
) -> Result<Arc<WhisperEngine>> {
    use crate::whisper_engine::commands::WHISPER_ENGINE;

    let engine = {
        let guard = WHISPER_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().cloned()
    };

    match engine {
        Some(e) => {
            // Determine which model to use
            let target_model = match requested_model {
                Some(model) => model.to_string(),
                None => get_configured_whisper_model(app).await?,
            };

            // Check if the correct model is already loaded
            let current_model = e.get_current_model().await;
            let needs_load = match &current_model {
                Some(loaded) => loaded != &target_model,
                None => true,
            };

            if needs_load {
                info!(
                    "Loading Whisper model '{}' (current: {:?})",
                    target_model, current_model
                );

                // Discover available models first (populates the internal cache)
                info!("Discovering available Whisper models...");
                if let Err(discover_err) = e.discover_models().await {
                    warn!("Error during model discovery (continuing anyway): {}", discover_err);
                }

                match e.load_model(&target_model).await {
                    Ok(_) => {
                        info!("Whisper model '{}' loaded successfully", target_model);
                        Ok(e)
                    }
                    Err(load_err) => {
                        error!("Failed to load Whisper model '{}': {}", target_model, load_err);
                        Err(anyhow!("Failed to load Whisper model '{}': {}", target_model, load_err))
                    }
                }
            } else {
                info!("Whisper model '{}' already loaded", target_model);
                Ok(e)
            }
        }
        None => Err(anyhow!("Whisper engine not initialized")),
    }
}

/// Get the configured Whisper model name from the database
async fn get_configured_whisper_model<R: Runtime>(app: &AppHandle<R>) -> Result<String> {
    debug!("Getting configured Whisper model from database...");

    let app_state = app
        .try_state::<AppState>()
        .ok_or_else(|| {
            error!("App state not available");
            anyhow!("App state not available")
        })?;

    debug!("Querying transcript_settings table...");

    // Query the transcript settings from the database - get both provider and model
    let result: Option<(String, String)> = sqlx::query_as(
        "SELECT provider, model FROM transcript_settings WHERE id = '1'"
    )
    .fetch_optional(app_state.db_manager.pool())
    .await
    .map_err(|e| {
        error!("Failed to query transcript config: {}", e);
        anyhow!("Failed to query transcript config: {}", e)
    })?;

    match result {
        Some((provider, model)) => {
            info!("Found transcript config: provider={}, model={}", provider, model);

            // Check if provider is Whisper-based
            if provider == "localWhisper" || provider == "whisper" {
                Ok(model)
            } else {
                error!("Retranscription requires Whisper provider, but configured provider is: {}", provider);
                Err(anyhow!("Retranscription requires Whisper. Current provider '{}' does not support retranscription with language selection.", provider))
            }
        },
        None => {
            // Default to configured Whisper model if no config exists
            warn!("No transcript config found, using default model '{}'", DEFAULT_WHISPER_MODEL);
            Ok(DEFAULT_WHISPER_MODEL.to_string())
        }
    }
}

/// Get or initialize the Parakeet engine, auto-loading the model if needed
async fn get_or_init_parakeet<R: Runtime>(
    app: &AppHandle<R>,
    requested_model: Option<&str>,
) -> Result<Arc<ParakeetEngine>> {
    use crate::parakeet_engine::commands::PARAKEET_ENGINE;

    let engine = {
        let guard = PARAKEET_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().cloned()
    };

    match engine {
        Some(e) => {
            // Determine which model to use
            let target_model = match requested_model {
                Some(model) => model.to_string(),
                None => get_configured_parakeet_model(app).await?,
            };

            // Check if the correct model is already loaded
            let current_model = e.get_current_model().await;
            let needs_load = match &current_model {
                Some(loaded) => loaded != &target_model,
                None => true,
            };

            if needs_load {
                info!(
                    "Loading Parakeet model '{}' (current: {:?})",
                    target_model, current_model
                );

                // Discover available models first
                info!("Discovering available Parakeet models...");
                if let Err(discover_err) = e.discover_models().await {
                    warn!("Error during Parakeet model discovery (continuing anyway): {}", discover_err);
                }

                match e.load_model(&target_model).await {
                    Ok(_) => {
                        info!("Parakeet model '{}' loaded successfully", target_model);
                        Ok(e)
                    }
                    Err(load_err) => {
                        error!("Failed to load Parakeet model '{}': {}", target_model, load_err);
                        Err(anyhow!("Failed to load Parakeet model '{}': {}", target_model, load_err))
                    }
                }
            } else {
                info!("Parakeet model '{}' already loaded", target_model);
                Ok(e)
            }
        }
        None => Err(anyhow!("Parakeet engine not initialized")),
    }
}

/// Get the configured Parakeet model name from the database
async fn get_configured_parakeet_model<R: Runtime>(app: &AppHandle<R>) -> Result<String> {
    debug!("Getting configured Parakeet model from database...");

    let app_state = app
        .try_state::<AppState>()
        .ok_or_else(|| {
            error!("App state not available");
            anyhow!("App state not available")
        })?;

    // Query the transcript settings from the database
    let result: Option<(String, String)> = sqlx::query_as(
        "SELECT provider, model FROM transcript_settings WHERE id = '1'"
    )
    .fetch_optional(app_state.db_manager.pool())
    .await
    .map_err(|e| {
        error!("Failed to query transcript config: {}", e);
        anyhow!("Failed to query transcript config: {}", e)
    })?;

    match result {
        Some((provider, model)) => {
            info!("Found transcript config: provider={}, model={}", provider, model);

            if provider == "parakeet" {
                Ok(model)
            } else {
                // Default to configured Parakeet model
                warn!("Configured provider is not Parakeet, using default model");
                Ok(DEFAULT_PARAKEET_MODEL.to_string())
            }
        },
        None => {
            // Default to configured Parakeet model if no config exists
            warn!("No transcript config found, using default Parakeet model");
            Ok(DEFAULT_PARAKEET_MODEL.to_string())
        }
    }
}

/// Write or update metadata.json for retranscription (preserves existing fields, adds retranscribed_at)
fn write_retranscription_metadata(
    folder: &Path,
    meeting_id: &str,
    duration_seconds: f64,
    audio_filename: &str,
) -> Result<()> {
    let metadata_path = folder.join("metadata.json");
    let temp_path = folder.join(".metadata.json.tmp");
    let now = chrono::Utc::now().to_rfc3339();

    // Try to read existing metadata and update it
    let json = if metadata_path.exists() {
        let existing = std::fs::read_to_string(&metadata_path)?;
        let mut value: serde_json::Value = serde_json::from_str(&existing)?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("duration_seconds".to_string(), serde_json::json!(duration_seconds));
            obj.insert("retranscribed_at".to_string(), serde_json::json!(now));
            obj.insert("status".to_string(), serde_json::json!("completed"));
            obj.insert("transcript_file".to_string(), serde_json::json!("transcripts.json"));
            obj.remove("detected_summary_language");
        }
        value
    } else {
        serde_json::json!({
            "version": "1.0",
            "meeting_id": meeting_id,
            "created_at": now,
            "completed_at": now,
            "retranscribed_at": now,
            "duration_seconds": duration_seconds,
            "audio_file": audio_filename,
            "transcript_file": "transcripts.json",
            "status": "completed",
            "source": "retranscription"
        })
    };

    let json_string = serde_json::to_string_pretty(&json)?;
    std::fs::write(&temp_path, &json_string)?;
    std::fs::rename(&temp_path, &metadata_path)?;

    info!("Wrote metadata.json to {}", metadata_path.display());
    Ok(())
}

// Tauri commands

/// Response when retranscription is started
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetranscriptionStarted {
    pub meeting_id: String,
    pub message: String,
}

// Start retranscription (Beta gated using configContext.betaFeatures)
#[tauri::command]
pub async fn start_retranscription_command<R: Runtime>(
    app: AppHandle<R>,
    meeting_id: String,
    meeting_folder_path: String,
    language: Option<String>,
    model: Option<String>,
    provider: Option<String>,
    // Transcribe even when a saved transcript for this model and language exists
    force: Option<bool>,
) -> Result<RetranscriptionStarted, String> {

    // Taken before spawning so two quick starts cannot both pass; the task releases it
    let guard = RetranscriptionGuard::acquire()?;

    // Clone values for the spawned task
    let meeting_id_clone = meeting_id.clone();

    // Spawn the retranscription in a background task
    tauri::async_runtime::spawn(async move {
        let result = start_retranscription_with_guard(
            app,
            meeting_id_clone,
            meeting_folder_path,
            language,
            model,
            provider,
            force,
            guard,
        )
        .await;

        // Errors are already emitted as events in start_retranscription
        // so we just log here for debugging
        if let Err(e) = result {
            error!("Retranscription failed: {}", e);
        }
    });

    Ok(RetranscriptionStarted {
        meeting_id,
        message: "Retranscription started".to_string(),
    })
}

/// Result of switching a meeting to a saved transcript version
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchTranscriptVersionResult {
    pub version: TranscriptVersionInfo,
    pub segments_count: usize,
    /// Set when the switch succeeded but transcripts.json could not be updated
    pub warning: Option<String>,
    pub warning_details: Option<String>,
}

#[tauri::command]
pub async fn get_transcript_versions_command(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
) -> Result<Vec<TranscriptVersionInfo>, String> {
    TranscriptVersionsRepository::list_versions(state.db_manager.pool(), &meeting_id)
        .await
        .map_err(|e| format!("Failed to load saved transcripts: {}", e))
}

#[tauri::command]
pub async fn switch_transcript_version_command(
    state: tauri::State<'_, AppState>,
    meeting_id: String,
    version_id: String,
) -> Result<SwitchTranscriptVersionResult, String> {
    // Holding the retranscription guard keeps a retranscription from starting mid-switch
    let _guard = RetranscriptionGuard::acquire()
        .map_err(|_| "A retranscription is in progress. Wait for it to finish before switching transcripts.".to_string())?;
    let pool = state.db_manager.pool();
    let (version, segments) = TranscriptVersionsRepository::activate_version(pool, &meeting_id, &version_id)
        .await
        .map_err(activation_error)?;
    let segments_count = segments.len();
    let warning = refresh_meeting_transcripts_json(pool, &meeting_id, None, segments).await;

    info!("Switched meeting {} to transcript version {}", meeting_id, version.id);
    Ok(SwitchTranscriptVersionResult {
        version,
        segments_count,
        warning: warning.as_ref().map(|(w, _)| w.clone()),
        warning_details: warning.map(|(_, d)| d),
    })
}

#[tauri::command]
pub async fn cancel_retranscription_command() -> Result<(), String> {
    if !is_retranscription_in_progress() {
        return Err("No retranscription in progress".to_string());
    }
    cancel_retranscription();
    Ok(())
}

#[tauri::command]
pub async fn is_retranscription_in_progress_command() -> bool {
    is_retranscription_in_progress()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Batch jobs unload the local engine afterwards only if they may have loaded one
    #[test]
    fn only_cloud_providers_leave_the_local_engine_alone() {
        for provider in ["openai", "openrouter"] {
            assert!(is_cloud_provider(Some(provider)), "{provider}");
        }
        for provider in [Some("OpenAI"), Some(" OpenRouter ")] {
            assert!(is_cloud_provider(provider), "{provider:?}");
        }
        for provider in [None, Some("whisper"), Some("localWhisper"), Some("parakeet"), Some("Parakeet"), Some("tinyasr")] {
            assert!(!is_cloud_provider(provider), "{provider:?}");
        }
    }

    /// The saved-transcript key names the engine that actually runs
    #[test]
    fn engine_provider_matches_the_engine_dispatch() {
        for (input, expected) in [
            (None, "whisper"),
            (Some("localWhisper"), "whisper"),
            (Some("whisper"), "whisper"),
            (Some("unknown"), "whisper"),
            (Some("Parakeet"), "parakeet"),
            (Some(" TinyASR "), "tinyasr"),
            (Some("OpenAI"), "openai"),
            (Some("LocalWhisper"), "whisper"),
            (Some("parakeet"), "parakeet"),
            (Some("tinyasr"), "tinyasr"),
            (Some("openai"), "openai"),
            (Some("openrouter"), "openrouter"),
        ] {
            assert_eq!(engine_provider(input), expected, "{input:?}");
        }
    }

    #[test]
    fn saved_version_errors_are_user_facing() {
        assert_eq!(activation_error(sqlx::Error::RowNotFound), "The saved transcript was not found");
        assert_eq!(activation_error(sqlx::Error::Protocol("The saved transcript is empty".into())), "The saved transcript is empty");
    }

    #[test]
    fn transcripts_json_refresh_skips_missing_folders_and_reports_write_failures() {
        let segments = create_transcript_segments(&[("hi".to_string(), 0.0, 1000.0)]);
        assert!(refresh_transcripts_json(Path::new("/nonexistent/path/12345"), &segments).is_none());

        let dir = tempfile::tempdir().unwrap();
        assert!(refresh_transcripts_json(dir.path(), &segments).is_none());
        assert!(dir.path().join("transcripts.json").exists());

        // A directory where the temp file goes makes the write fail
        let blocked = tempfile::tempdir().unwrap();
        std::fs::create_dir(blocked.path().join(".transcripts.json.tmp")).unwrap();
        let (_, details) = refresh_transcripts_json(blocked.path(), &segments).expect("write failure is reported");
        assert!(details.contains("transcripts.json"));
    }

    #[test]
    fn test_create_transcript_segments_empty() {
        let transcripts: Vec<(String, f64, f64)> = vec![];
        let segments = create_transcript_segments(&transcripts);
        assert!(segments.is_empty());
    }

    #[test]
    fn test_create_transcript_segments_single() {
        let transcripts = vec![
            ("Hello world".to_string(), 0.0, 1500.0), // 0-1.5 seconds
        ];
        let segments = create_transcript_segments(&transcripts);

        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Hello world");
        assert_eq!(segments[0].audio_start_time, Some(0.0));
        assert_eq!(segments[0].audio_end_time, Some(1.5));
        assert_eq!(segments[0].duration, Some(1.5));
    }

    #[test]
    fn test_create_transcript_segments_multiple() {
        let transcripts = vec![
            ("First segment".to_string(), 0.0, 2000.0),      // 0-2 seconds
            ("Second segment".to_string(), 3000.0, 5000.0),  // 3-5 seconds
            ("Third segment".to_string(), 6500.0, 8000.0),   // 6.5-8 seconds
        ];
        let segments = create_transcript_segments(&transcripts);

        assert_eq!(segments.len(), 3);

        // First segment
        assert_eq!(segments[0].text, "First segment");
        assert_eq!(segments[0].audio_start_time, Some(0.0));
        assert_eq!(segments[0].audio_end_time, Some(2.0));
        assert_eq!(segments[0].duration, Some(2.0));

        // Second segment
        assert_eq!(segments[1].text, "Second segment");
        assert_eq!(segments[1].audio_start_time, Some(3.0));
        assert_eq!(segments[1].audio_end_time, Some(5.0));
        assert_eq!(segments[1].duration, Some(2.0));

        // Third segment
        assert_eq!(segments[2].text, "Third segment");
        assert_eq!(segments[2].audio_start_time, Some(6.5));
        assert_eq!(segments[2].audio_end_time, Some(8.0));
        assert_eq!(segments[2].duration, Some(1.5));
    }

    #[test]
    fn test_create_transcript_segments_trims_whitespace() {
        let transcripts = vec![
            ("  Hello with spaces  ".to_string(), 0.0, 1000.0),
        ];
        let segments = create_transcript_segments(&transcripts);

        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Hello with spaces");
    }

    #[test]
    fn test_create_transcript_segments_generates_unique_ids() {
        let transcripts = vec![
            ("Segment one".to_string(), 0.0, 1000.0),
            ("Segment two".to_string(), 1000.0, 2000.0),
        ];
        let segments = create_transcript_segments(&transcripts);

        assert_eq!(segments.len(), 2);
        assert_ne!(segments[0].id, segments[1].id);
        assert!(segments[0].id.starts_with("transcript-"));
        assert!(segments[1].id.starts_with("transcript-"));
    }

    static TEST_FLAG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn guard_rejects_a_second_job_and_resets_stale_cancellation_on_acquire() {
        let _lock = TEST_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        RETRANSCRIPTION_CANCELLED.store(true, Ordering::SeqCst);

        let guard = RetranscriptionGuard::acquire().expect("free at first");
        assert!(is_retranscription_in_progress());
        assert!(!RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst), "stale cancel cleared on acquire");

        // A cancel issued right after acquire must remain set until the job finishes
        cancel_retranscription();
        assert!(RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst));

        // A second start or a transcript switch is refused while the guard is held
        assert_eq!(RetranscriptionGuard::acquire().err().as_deref(), Some("Retranscription already in progress"));
        drop(guard);
        assert!(!is_retranscription_in_progress());
        drop(RetranscriptionGuard::acquire().expect("free again after release"));
        assert!(!RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst));
    }

    #[test]
    fn test_cancellation_flag() {
        let _lock = TEST_FLAG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Reset flag to known state
        RETRANSCRIPTION_CANCELLED.store(false, Ordering::SeqCst);

        // Test cancellation
        cancel_retranscription();
        assert!(RETRANSCRIPTION_CANCELLED.load(Ordering::SeqCst));

        // Reset for other tests
        RETRANSCRIPTION_CANCELLED.store(false, Ordering::SeqCst);
    }

    #[test]
    fn test_vad_redemption_time_constant() {
        // Batch processing uses 2000ms to bridge natural pauses in full-file VAD
        assert_eq!(VAD_REDEMPTION_TIME_MS, 2000);
    }

    #[test]
    fn test_find_audio_file_common_candidates() {
        let dir = tempfile::tempdir().unwrap();

        // No audio file → error
        assert!(find_audio_file(dir.path()).is_err());

        // Create audio.mp4 — should be found first
        std::fs::write(dir.path().join("audio.mp4"), b"fake").unwrap();
        let found = find_audio_file(dir.path()).unwrap();
        assert_eq!(found.file_name().unwrap(), "audio.mp4");
    }

    #[test]
    fn test_find_audio_file_non_mp4_extensions() {
        let dir = tempfile::tempdir().unwrap();

        // Create audio.wav (imported as .wav, not .mp4)
        std::fs::write(dir.path().join("audio.wav"), b"fake").unwrap();
        let found = find_audio_file(dir.path()).unwrap();
        assert_eq!(found.file_name().unwrap(), "audio.wav");
    }

    #[test]
    fn test_find_audio_file_fallback_scan() {
        let dir = tempfile::tempdir().unwrap();

        // Create a file with an audio extension but non-standard name
        std::fs::write(dir.path().join("my_recording.flac"), b"fake").unwrap();
        // Also add a non-audio file that should be ignored
        std::fs::write(dir.path().join("notes.txt"), b"text").unwrap();

        let found = find_audio_file(dir.path()).unwrap();
        assert_eq!(found.file_name().unwrap(), "my_recording.flac");
    }

    #[test]
    fn test_find_audio_file_priority_order() {
        let dir = tempfile::tempdir().unwrap();

        // Create both audio.m4a and audio.mp4 — mp4 should win (listed first in candidates)
        std::fs::write(dir.path().join("audio.m4a"), b"fake").unwrap();
        std::fs::write(dir.path().join("audio.mp4"), b"fake").unwrap();
        let found = find_audio_file(dir.path()).unwrap();
        assert_eq!(found.file_name().unwrap(), "audio.mp4");
    }

    #[test]
    fn test_find_audio_file_empty_folder() {
        let dir = tempfile::tempdir().unwrap();
        let result = find_audio_file(dir.path());
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("No audio file found"));
    }

    #[test]
    fn test_find_audio_file_nonexistent_folder() {
        let result = find_audio_file(Path::new("/nonexistent/path/12345"));
        assert!(result.is_err());
    }

    #[test]
    fn test_audio_extensions_constant() {
        // Verify all expected formats are covered
        assert!(AUDIO_EXTENSIONS.contains(&"mp4"));
        assert!(AUDIO_EXTENSIONS.contains(&"m4a"));
        assert!(AUDIO_EXTENSIONS.contains(&"wav"));
        assert!(AUDIO_EXTENSIONS.contains(&"mp3"));
        assert!(AUDIO_EXTENSIONS.contains(&"flac"));
        assert!(AUDIO_EXTENSIONS.contains(&"ogg"));
        assert!(AUDIO_EXTENSIONS.contains(&"aac"));
        // FFmpeg-backed formats
        assert!(AUDIO_EXTENSIONS.contains(&"mkv"));
        assert!(AUDIO_EXTENSIONS.contains(&"webm"));
        assert!(AUDIO_EXTENSIONS.contains(&"wma"));
        // Non-audio formats
        assert!(!AUDIO_EXTENSIONS.contains(&"txt"));
        assert!(!AUDIO_EXTENSIONS.contains(&"pdf"));
    }

    #[test]
    fn test_retranscription_metadata_repairs_stale_duration() {
        // #734: meetings imported before the HE-AAC decoder fix (#608) carry a
        // halved duration_seconds in metadata.json. Retranscription must
        // overwrite it with the just-decoded duration while preserving all
        // other fields and the detected_summary_language cleanup.
        let dir = tempfile::tempdir().unwrap();
        let stale_metadata = serde_json::json!({
            "version": "1.0",
            "meeting_id": "meeting-734",
            "created_at": "2026-08-01T00:00:00Z",
            "completed_at": "2026-08-01T00:05:00Z",
            "duration_seconds": 150.0,
            "audio_file": "audio.mp4",
            "transcript_file": "transcripts.json",
            "status": "completed",
            "detected_summary_language": "en",
            "source": "import"
        });
        std::fs::write(
            dir.path().join("metadata.json"),
            serde_json::to_string_pretty(&stale_metadata).unwrap(),
        )
        .unwrap();

        write_retranscription_metadata(dir.path(), "meeting-734", 300.0, "audio.mp4").unwrap();

        let raw = std::fs::read_to_string(dir.path().join("metadata.json")).unwrap();
        let repaired: serde_json::Value = serde_json::from_str(&raw).unwrap();

        assert_eq!(
            repaired["duration_seconds"], 300.0,
            "stale pre-#608 duration must be overwritten with the decoded value"
        );
        // Existing fields remain intact
        assert_eq!(repaired["meeting_id"], "meeting-734");
        assert_eq!(repaired["created_at"], "2026-08-01T00:00:00Z");
        assert_eq!(repaired["completed_at"], "2026-08-01T00:05:00Z");
        assert_eq!(repaired["audio_file"], "audio.mp4");
        assert_eq!(repaired["source"], "import");
        assert_eq!(repaired["status"], "completed");
        assert_eq!(repaired["transcript_file"], "transcripts.json");
        // Retranscription bookkeeping still added
        assert!(repaired.get("retranscribed_at").is_some(), "retranscribed_at must be set");
        // Existing cleanup unchanged
        assert!(
            repaired.get("detected_summary_language").is_none(),
            "detected_summary_language must still be removed"
        );
    }

    #[test]
    fn test_retranscription_metadata_creates_missing_file() {
        // No existing metadata: a fresh file is created with the decoded duration.
        let dir = tempfile::tempdir().unwrap();

        write_retranscription_metadata(dir.path(), "meeting-new", 42.5, "audio.mp4").unwrap();

        let raw = std::fs::read_to_string(dir.path().join("metadata.json")).unwrap();
        let created: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(created["duration_seconds"], 42.5);
        assert_eq!(created["meeting_id"], "meeting-new");
        assert_eq!(created["source"], "retranscription");
    }

    #[test]
    fn retranscription_metadata_replaces_stale_duration_without_losing_existing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let metadata_path = dir.path().join("metadata.json");
        std::fs::write(
            &metadata_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "meeting_id": "existing-meeting",
                "duration_seconds": 2523.2,
                "audio_file": "recording.m4a",
                "summary_language": "fr",
                "detected_summary_language": "en",
                "custom_field": "preserve me"
            }))
            .unwrap(),
        )
        .unwrap();

        write_retranscription_metadata(
            dir.path(),
            "ignored-for-existing-metadata",
            5046.4,
            "recording.m4a",
        )
        .unwrap();

        let metadata: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(metadata_path).unwrap()).unwrap();
        assert_eq!(metadata["duration_seconds"], 5046.4);
        assert_eq!(metadata["meeting_id"], "existing-meeting");
        assert_eq!(metadata["audio_file"], "recording.m4a");
        assert_eq!(metadata["summary_language"], "fr");
        assert_eq!(metadata["custom_field"], "preserve me");
        assert!(metadata.get("detected_summary_language").is_none());
    }
}

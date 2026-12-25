use std::sync::{Arc, Mutex};
use tokio::sync::Mutex as AsyncMutex;
use anyhow::Result;
use log::{info, warn, error};
use tauri::{AppHandle, Runtime, Emitter};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use serde::{Serialize, Deserialize};
use std::path::PathBuf;

use super::recording_state::AudioChunk;
use super::audio_processing::create_meeting_folder;
use super::incremental_saver::IncrementalAudioSaver;

/// Structured transcript segment for JSON export
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub id: String,
    pub text: String,
    pub audio_start_time: f64, // Seconds from recording start
    pub audio_end_time: f64,   // Seconds from recording start
    pub duration: f64,          // Segment duration in seconds
    pub display_time: String,   // Formatted time for display like "[02:15]"
    pub confidence: f32,
    pub sequence_id: u64,
}

/// Meeting metadata structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeetingMetadata {
    pub version: String,
    pub meeting_id: Option<String>,
    pub meeting_name: Option<String>,
    pub created_at: String,
    pub completed_at: Option<String>,
    pub duration_seconds: Option<f64>,
    pub devices: DeviceInfo,
    pub audio_file: String,
    pub transcript_file: String,
    pub sample_rate: u32,
    pub status: String,  // "recording", "completed", "error"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub microphone: Option<String>,
    pub system_audio: Option<String>,
}

/// Shown when audio saving is on but the meeting folder cannot be created.
pub const RECORDING_FOLDER_ERROR: &str = "Meetily could not create the recording folder. \
    Check that the recordings folder in Settings exists and can be written to.";

/// How long a stop waits for audio already sent to the saver to be written.
const ACCUMULATION_DRAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// A recording's transcript segments and folder, shared with the transcript listener so
/// that segments transcribed after a stop took the manager still reach transcripts.json
/// and the meeting saved on quit.
#[derive(Clone)]
pub struct TranscriptSink {
    segments: Arc<Mutex<Vec<TranscriptSegment>>>,
    folder: Option<PathBuf>,
}

impl TranscriptSink {
    /// Add or update a structured transcript segment (upserts based on sequence_id)
    /// Also saves incrementally to disk
    pub fn add(&self, segment: TranscriptSegment) {
        if let Ok(mut segments) = self.segments.lock() {
            // Check if segment with same sequence_id exists (update it)
            if let Some(existing) = segments.iter_mut().find(|s| s.sequence_id == segment.sequence_id) {
                *existing = segment.clone();
                info!("Updated transcript segment {} (seq: {}) - total segments: {}",
                      segment.id, segment.sequence_id, segments.len());
            } else {
                // New segment, add it
                segments.push(segment.clone());
                info!("Added new transcript segment {} (seq: {}) - total segments: {}",
                      segment.id, segment.sequence_id, segments.len());
            }
        } else {
            error!("Failed to lock transcript segments for adding segment {}", segment.id);
        }

        // NEW: Save incrementally to disk
        if let Some(folder) = &self.folder {
            if let Err(_) = RecordingSaver::write_transcripts_json(folder, &self.segments) {
                warn!("Failed to write incremental transcript update");
            }
        }
    }
}

/// New recording saver using incremental saving strategy
pub struct RecordingSaver {
    incremental_saver: Option<Arc<AsyncMutex<IncrementalAudioSaver>>>,
    meeting_folder: Option<PathBuf>,
    meeting_name: Option<String>,
    metadata: Option<MeetingMetadata>,
    transcript_segments: Arc<Mutex<Vec<TranscriptSegment>>>,
    auto_save: bool,
    accumulation_task: Option<JoinHandle<()>>,
    save_folder: PathBuf,
}

impl RecordingSaver {
    pub fn new() -> Self {
        Self {
            incremental_saver: None,
            meeting_folder: None,
            meeting_name: None,
            metadata: None,
            transcript_segments: Arc::new(Mutex::new(Vec::new())),
            auto_save: false,
            accumulation_task: None,
            save_folder: super::recording_preferences::get_default_recordings_folder(),
        }
    }

    /// Set the meeting name for this recording session
    pub fn set_meeting_name(&mut self, name: Option<String>) {
        self.meeting_name = name;
    }

    /// Set device information in metadata
    pub fn set_device_info(&mut self, mic_name: Option<String>, sys_name: Option<String>) {
        if let Some(ref mut metadata) = self.metadata {
            metadata.devices.microphone = mic_name;
            metadata.devices.system_audio = sys_name;

            // Write updated metadata to disk if folder exists
            if let Some(folder) = &self.meeting_folder {
                let metadata_clone = metadata.clone();
                if let Err(_) = self.write_metadata(folder, &metadata_clone) {
                    warn!("Failed to update metadata with device info");
                }
            }
        }
    }

    /// Add or update a structured transcript segment (upserts based on sequence_id)
    /// Also saves incrementally to disk
    pub fn add_transcript_segment(&self, segment: TranscriptSegment) {
        self.transcript_sink().add(segment);
    }

    /// Where the transcript listener adds segments. It does not depend on the manager
    /// being in the global state, so segments transcribed after a stop took it are kept.
    pub fn transcript_sink(&self) -> TranscriptSink {
        TranscriptSink {
            segments: self.transcript_segments.clone(),
            folder: self.meeting_folder.clone(),
        }
    }

    /// Legacy method for backward compatibility - converts text to basic segment
    pub fn add_transcript_chunk(&self, text: String) {
        let segment = TranscriptSegment {
            id: format!("seg_{}", chrono::Utc::now().timestamp_millis()),
            text,
            audio_start_time: 0.0,
            audio_end_time: 0.0,
            duration: 0.0,
            display_time: "[00:00]".to_string(),
            confidence: 1.0,
            sequence_id: 0,
        };
        self.add_transcript_segment(segment);
    }

    /// Start accumulation with optional incremental saving
    ///
    /// # Arguments
    /// * `auto_save` - If true, creates checkpoints and enables saving. If false, audio chunks are discarded.
    /// * `save_folder` - Base folder for meeting recordings (from user preferences)
    ///
    /// Fails when audio saving is on but the meeting folder cannot be created, instead of
    /// recording audio that has nowhere to go.
    pub fn start_accumulation(
        &mut self,
        auto_save: bool,
        mut receiver: mpsc::UnboundedReceiver<AudioChunk>,
        save_folder: PathBuf,
    ) -> Result<()> {
        if auto_save {
            info!("Initializing incremental audio saver for recording (auto-save ENABLED)");
        } else {
            info!("Starting recording without audio saving (auto-save DISABLED - transcripts only)");
        }

        // Use the user's configured save folder (falls back to default when unset)
        self.save_folder = if save_folder.as_os_str().is_empty() {
            super::recording_preferences::get_default_recordings_folder()
        } else {
            save_folder
        };

        // Initialize meeting folder and incremental saver ONLY if auto_save is enabled
        if auto_save {
            if let Some(name) = self.meeting_name.clone() {
                match self.initialize_meeting_folder(&name, true) {
                    Ok(()) => info!("Successfully initialized meeting folder with checkpoints"),
                    Err(e) => error!("Failed to initialize recording storage: {}", e),
                }
            }
            if self.incremental_saver.is_none() {
                return Err(anyhow::anyhow!(RECORDING_FOLDER_ERROR));
            }
        } else {
            // When auto_save is false, still create meeting folder for transcripts/metadata
            // but skip .checkpoints directory
            if let Some(name) = self.meeting_name.clone() {
                match self.initialize_meeting_folder(&name, false) {
                    Ok(()) => info!("Successfully initialized meeting folder (transcripts only)"),
                    Err(_) => {
                        error!("Failed to initialize recording storage");
                    }
                }
            }
        }

        // Start accumulation task. It runs until the pipeline drops its sender at the end
        // of the recording, so every chunk sent before that is written.
        self.auto_save = auto_save;
        let incremental_saver_arc = self.incremental_saver.clone();

        self.accumulation_task = Some(tokio::spawn(async move {
            info!("Recording saver accumulation task started (save_audio: {})", incremental_saver_arc.is_some());

            while let Some(chunk) = receiver.recv().await {
                // Without auto-save the chunk is discarded: transcription already has it
                if let Some(saver_arc) = &incremental_saver_arc {
                    let mut saver_guard = saver_arc.lock().await;
                    if saver_guard.add_chunk(chunk).is_err() {
                        error!("Failed to add chunk to incremental saver");
                    }
                }
            }

            info!("Recording saver accumulation task ended");
        }));
        Ok(())
    }

    /// Wait until the audio already sent to the saver is written. The pipeline has closed
    /// the channel by now, so the task ends once its queue is empty.
    async fn finish_accumulation(&mut self) {
        if let Some(mut task) = self.accumulation_task.take() {
            if tokio::time::timeout(ACCUMULATION_DRAIN_LIMIT, &mut task).await.is_err() {
                // ponytail: fixed cap; audio still queued after it is left out of the file
                error!("Audio was still queued after {:?}, saving without it", ACCUMULATION_DRAIN_LIMIT);
                task.abort();
            }
        }
    }

    /// The incremental saver, `None` when audio saving is off, or an error when it is on
    /// but there is no saver to finalize.
    fn audio_saver(&self) -> Result<Option<&Arc<AsyncMutex<IncrementalAudioSaver>>>, String> {
        match (&self.incremental_saver, self.auto_save) {
            (Some(saver), _) => Ok(Some(saver)),
            (None, false) => Ok(None),
            (None, true) => Err("The audio was not saved because the recording folder was not available".to_string()),
        }
    }

    /// Initialize meeting folder structure and metadata
    ///
    /// # Arguments
    /// * `meeting_name` - Name of the meeting
    /// * `create_checkpoints` - Whether to create .checkpoints/ directory and IncrementalAudioSaver
    fn initialize_meeting_folder(&mut self, meeting_name: &str, create_checkpoints: bool) -> Result<()> {
        // Use the user's configured recordings folder
        let base_folder = self.save_folder.clone();
        let meeting_folder = create_meeting_folder(&base_folder, meeting_name, create_checkpoints)?;

        // Only initialize incremental saver if checkpoints are needed (auto_save is true)
        if create_checkpoints {
            let incremental_saver = IncrementalAudioSaver::new(meeting_folder.clone(), 48000)?;
            self.incremental_saver = Some(Arc::new(AsyncMutex::new(incremental_saver)));
            info!("Incremental audio saver initialized");
        } else {
            info!("⚠️  Skipped incremental audio saver (auto-save disabled)");
        }

        // Create initial metadata
        let metadata = MeetingMetadata {
            version: "1.0".to_string(),
            meeting_id: None,  // Will be set by backend
            meeting_name: Some(meeting_name.to_string()),
            created_at: chrono::Utc::now().to_rfc3339(),
            completed_at: None,
            duration_seconds: None,
            devices: DeviceInfo {
                microphone: None,  // Could be enhanced to store actual device names
                system_audio: None,
            },
            audio_file: if create_checkpoints { "audio.mp4".to_string() } else { "".to_string() },
            transcript_file: "transcripts.json".to_string(),
            sample_rate: 48000,
            status: "recording".to_string(),
        };

        // Write initial metadata.json
        self.write_metadata(&meeting_folder, &metadata)?;

        self.meeting_folder = Some(meeting_folder);
        self.metadata = Some(metadata);

        Ok(())
    }

    /// Write metadata.json to disk (atomic write with temp file)
    fn write_metadata(&self, folder: &PathBuf, metadata: &MeetingMetadata) -> Result<()> {
        let metadata_path = folder.join("metadata.json");
        let temp_path = folder.join(".metadata.json.tmp");

        let json_string = serde_json::to_string_pretty(metadata)?;
        std::fs::write(&temp_path, json_string)?;
        std::fs::rename(&temp_path, &metadata_path)?;  // Atomic

        Ok(())
    }

    /// Write transcripts.json to disk (atomic write with temp file and validation)
    fn write_transcripts_json(folder: &PathBuf, segments: &Mutex<Vec<TranscriptSegment>>) -> Result<()> {
        // Hold the lock while writing: the listener and the stop may write at the same time,
        // and they share the temp file
        let segments = if let Ok(segments) = segments.lock() {
            segments
        } else {
            error!("Failed to lock transcript segments for writing");
            return Err(anyhow::anyhow!("Failed to lock transcript segments"));
        };

        info!("Writing {} transcript segments to JSON", segments.len());

        let transcript_path = folder.join("transcripts.json");
        let temp_path = folder.join(".transcripts.json.tmp");

        // Create JSON structure
        let json = serde_json::json!({
            "version": "1.0",
            "segments": *segments,
            "last_updated": chrono::Utc::now().to_rfc3339(),
            "total_segments": segments.len()
        });

        // Serialize to pretty JSON string
        let json_string = serde_json::to_string_pretty(&json)
            .map_err(|e| {
                error!("Failed to serialize transcripts to JSON: {}", e);
                anyhow::anyhow!("JSON serialization failed: {}", e)
            })?;

        // Write to temp file with error handling
        std::fs::write(&temp_path, &json_string)
            .map_err(|e| {
                error!("Failed to write transcript temp file");
                anyhow::anyhow!("Failed to write temp file: {}", e)
            })?;

        // Verify temp file was written correctly
        if !temp_path.exists() {
            error!("Temp transcript file does not exist after write");
            return Err(anyhow::anyhow!("Temp file verification failed"));
        }

        // Atomic rename
        std::fs::rename(&temp_path, &transcript_path)
            .map_err(|e| {
                error!("Failed to replace transcript file");
                anyhow::anyhow!("Failed to rename transcript file: {}", e)
            })?;

        info!("✅ Successfully wrote transcripts.json with {} segments", segments.len());
        Ok(())
    }

    // in frontend/src-tauri/src/audio/recording_saver.rs
    pub fn get_stats(&self) -> (usize, u32) {
        if let Some(ref saver) = self.incremental_saver {
            if let Ok(guard) = saver.try_lock() {
                (guard.get_checkpoint_count() as usize, 48000)
            } else {
                (0, 48000)
            }
        } else {
            (0, 48000)
        }
    }

    /// Stop and save using incremental saving approach
    ///
    /// # Arguments
    /// * `app` - Tauri app handle for emitting events
    /// * `recording_duration` - Actual recording duration in seconds (from RecordingState)
    pub async fn stop_and_save<R: Runtime>(
        &mut self,
        app: &AppHandle<R>,
        recording_duration: Option<f64>
    ) -> Result<Option<String>, String> {
        info!("Stopping recording saver");

        self.finish_accumulation().await;

        let Some(saver_arc) = self.audio_saver()? else {
            info!("⚠️  Auto-save was disabled - skipping audio finalization");
            info!("✅ Transcripts and metadata already saved incrementally");
            return Ok(None);
        };

        // Finalize incremental saver (merge checkpoints into final audio.mp4)
        let final_audio_path = {
            let mut saver = saver_arc.lock().await;
            match finalize_audio(&mut saver).await {
                Ok(path) => {
                    info!("Successfully finalized audio");
                    path
                }
                Err(e) => {
                    error!("Failed to finalize incremental saver");
                    return Err(e);
                }
            }
        };

        // Save final transcripts.json with validation
        if let Some(folder) = &self.meeting_folder {
            if let Err(e) = Self::write_transcripts_json(folder, &self.transcript_segments) {
                error!("Failed to write final transcripts");
                return Err(format!("Failed to save transcripts: {}", e));
            }

            // Verify transcripts were written correctly
            let transcript_path = folder.join("transcripts.json");
            if !transcript_path.exists() {
                error!("Transcript file was not created");
                return Err("Transcript file verification failed".to_string());
            }
            info!("Transcripts saved and verified");
        }

        // Update metadata to completed status with actual recording duration
        if let (Some(folder), Some(mut metadata)) = (&self.meeting_folder, self.metadata.clone()) {
            metadata.status = "completed".to_string();
            metadata.completed_at = Some(chrono::Utc::now().to_rfc3339());

            // Use actual recording duration from RecordingState (more accurate than transcript segments)
            // Falls back to last transcript segment if duration not provided
            metadata.duration_seconds = recording_duration.or_else(|| {
                if let Ok(segments) = self.transcript_segments.lock() {
                    segments.last().map(|seg| seg.audio_end_time)
                } else {
                    None
                }
            });

            if let Err(e) = self.write_metadata(folder, &metadata) {
                error!("Failed to update metadata to completed");
                return Err(format!("Failed to update metadata: {}", e));
            }

            info!("✅ Metadata updated with duration: {:?}s", metadata.duration_seconds);
        }

        // Emit save event with audio and transcript paths
        let save_event = serde_json::json!({
            "audio_file": final_audio_path.to_string_lossy(),
            "transcript_file": self.meeting_folder.as_ref()
                .map(|f| f.join("transcripts.json").to_string_lossy().to_string()),
            "meeting_name": self.meeting_name,
            "meeting_folder": self.meeting_folder.as_ref()
                .map(|f| f.to_string_lossy().to_string())
        });

        if let Err(e) = app.emit("recording-saved", &save_event) {
            warn!("Failed to emit recording-saved event: {}", e);
        }

        Ok(Some(final_audio_path.to_string_lossy().to_string()))
    }

    /// Get the meeting folder path (for passing to backend)
    pub fn get_meeting_folder(&self) -> Option<&PathBuf> {
        self.meeting_folder.as_ref()
    }

    /// Get accumulated transcript segments (for reload sync)
    pub fn get_transcript_segments(&self) -> Vec<TranscriptSegment> {
        if let Ok(segments) = self.transcript_segments.lock() {
            segments.clone()
        } else {
            Vec::new()
        }
    }

    /// Get meeting name (for reload sync)
    pub fn get_meeting_name(&self) -> Option<String> {
        self.meeting_name.clone()
    }
}

impl Default for RecordingSaver {
    fn default() -> Self {
        Self::new()
    }
}

/// Shown when a recording ends without any audio
const NO_AUDIO_CAPTURED: &str = "No audio was captured during this recording.";

/// Merge the recording's audio, or say in plain words that there is none.
async fn finalize_audio(saver: &mut IncrementalAudioSaver) -> Result<PathBuf, String> {
    if !saver.has_audio() {
        return Err(NO_AUDIO_CAPTURED.to_string());
    }
    saver.finalize().await.map_err(|e| format!("Failed to finalize audio: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::recording_state::DeviceType;

    fn start(saver: &mut RecordingSaver, auto_save: bool, folder: PathBuf) -> (mpsc::UnboundedSender<AudioChunk>, Result<()>) {
        saver.set_meeting_name(Some("Test".to_string()));
        let (sender, receiver) = mpsc::unbounded_channel();
        let started = saver.start_accumulation(auto_save, receiver, folder);
        (sender, started)
    }

    #[tokio::test]
    async fn auto_save_refuses_to_record_without_a_meeting_folder() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("not-a-folder");
        std::fs::write(&blocked, "").unwrap();

        let (_sender, started) = start(&mut RecordingSaver::new(), true, blocked.join("recordings"));
        assert_eq!(started.unwrap_err().to_string(), RECORDING_FOLDER_ERROR);

        // Without audio saving the meeting can still be recorded and transcribed
        let mut saver = RecordingSaver::new();
        let (_sender, started) = start(&mut saver, false, blocked.join("recordings"));
        assert!(started.is_ok());
        assert!(matches!(saver.audio_saver(), Ok(None)));
    }

    #[test]
    fn missing_audio_saver_is_an_error_only_when_auto_save_is_on() {
        let mut saver = RecordingSaver::new();
        assert!(matches!(saver.audio_saver(), Ok(None)));
        saver.auto_save = true;
        assert!(saver.audio_saver().is_err());
    }

    #[tokio::test]
    async fn segments_added_after_the_stop_took_the_manager_are_kept_and_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut saver = RecordingSaver::new();
        let (_sender, started) = start(&mut saver, false, dir.path().to_path_buf());
        started.unwrap();
        // The transcript listener holds a sink, not the manager
        let sink = saver.transcript_sink();
        let segment = |sequence_id: u64, text: &str| TranscriptSegment {
            id: format!("seg_{sequence_id}"),
            text: text.to_string(),
            audio_start_time: 0.0,
            audio_end_time: 1.0,
            duration: 1.0,
            display_time: "[00:00]".to_string(),
            confidence: 1.0,
            sequence_id,
        };
        sink.add(segment(1, "draft"));
        sink.add(segment(1, "final"));
        sink.add(segment(2, "later"));

        let texts: Vec<_> = saver.get_transcript_segments().into_iter().map(|s| s.text).collect();
        assert_eq!(texts, ["final", "later"]);
        let folder = saver.get_meeting_folder().unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(folder.join("transcripts.json")).unwrap()).unwrap();
        assert_eq!(written["total_segments"], 2);
    }

    #[tokio::test]
    async fn audio_queued_when_the_stop_begins_is_written_before_finalizing() {
        let dir = tempfile::tempdir().unwrap();
        let mut saver = RecordingSaver::new();
        let (sender, started) = start(&mut saver, true, dir.path().to_path_buf());
        started.unwrap();
        // One second of audio still queued, below the 30 s checkpoint size
        for chunk_id in 0..100 {
            sender
                .send(AudioChunk {
                    data: vec![0.1; 480],
                    sample_rate: 48000,
                    timestamp: chunk_id as f64 * 0.01,
                    chunk_id,
                    device_type: DeviceType::Microphone,
                })
                .unwrap();
        }
        drop(sender); // the pipeline drops its sender when the recording ends

        tokio::time::timeout(std::time::Duration::from_secs(5), saver.finish_accumulation())
            .await
            .expect("the saver did not stop when the channel closed");
        let saver_arc = saver.incremental_saver.as_ref().unwrap();
        assert_eq!(saver_arc.lock().await.buffered_samples(), 100 * 480);
    }

    #[tokio::test]
    async fn a_recording_without_audio_is_reported_in_plain_words() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".checkpoints")).unwrap();
        let mut saver = IncrementalAudioSaver::new(dir.path().to_path_buf(), 48000).unwrap();
        assert_eq!(finalize_audio(&mut saver).await.unwrap_err(), NO_AUDIO_CAPTURED);
        // Any audio goes on to the merge, whose errors keep their detail
        saver
            .add_chunk(AudioChunk {
                data: vec![0.1; 480],
                sample_rate: 48000,
                timestamp: 0.0,
                chunk_id: 0,
                device_type: DeviceType::Microphone,
            })
            .unwrap();
        assert!(saver.has_audio());
    }
}

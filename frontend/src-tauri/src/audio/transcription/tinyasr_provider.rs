// audio/transcription/tinyasr_provider.rs
//
// TinyASR transcription provider implementation.

use super::provider::{TranscriptionError, TranscriptionProvider, TranscriptResult};
use crate::tinyasr_engine::engine::{LoadedPack, Snapshot};
use async_trait::async_trait;
use std::sync::{Arc, Mutex};

/// Shortest audio worth decoding: 100 ms at 16 kHz.
const MIN_SAMPLES: usize = 1600;

/// TinyASR provider. One instance per session (recording, import or retranscription).
/// It owns an immutable snapshot of the pack taken at creation, so the engine loading,
/// unloading or deleting packs later never changes what this session transcribes with,
/// and the auto-detected language is remembered for this session only.
pub struct TinyAsrProvider {
    loaded: Arc<LoadedPack>,
    lid: Option<Arc<tinyasr::lid::Model>>,
    session_lang_cache: Mutex<Option<String>>,
}

impl TinyAsrProvider {
    pub fn new((loaded, lid): Snapshot) -> Self {
        Self { loaded, lid, session_lang_cache: Mutex::new(None) }
    }

    /// Err with a user-facing message when an explicit language is not in this pack.
    pub fn check_language(&self, language: Option<&str>) -> Result<(), String> {
        self.loaded.check_language(language)
    }
}

#[async_trait]
impl TranscriptionProvider for TinyAsrProvider {
    async fn transcribe(
        &self,
        audio: Vec<f32>,
        language: Option<String>,
    ) -> std::result::Result<TranscriptResult, TranscriptionError> {
        if audio.len() < MIN_SAMPLES {
            return Err(TranscriptionError::AudioTooShort { samples: audio.len(), minimum: MIN_SAMPLES });
        }
        let cached = self.session_lang_cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (text, detected) = self
            .loaded
            .transcribe(self.lid.clone(), audio, language.as_deref(), cached.as_deref())
            .await?;
        if let Some(detected) = detected {
            log::info!("TinyASR detected session language: {}", detected);
            *self.session_lang_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(detected);
        }
        Ok(TranscriptResult { text, confidence: None, is_partial: false })
    }

    async fn is_model_loaded(&self) -> bool {
        true
    }

    async fn get_current_model(&self) -> Option<String> {
        Some(self.loaded.name.clone())
    }

    fn provider_name(&self) -> &'static str {
        "TinyASR"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A local provider that, like TinyASR, keeps the trait's `is_cloud` default.
    struct Local;

    #[async_trait]
    impl TranscriptionProvider for Local {
        async fn transcribe(&self, _: Vec<f32>, _: Option<String>) -> Result<TranscriptResult, TranscriptionError> {
            Err(TranscriptionError::ModelNotLoaded)
        }
        async fn is_model_loaded(&self) -> bool {
            false
        }
        async fn get_current_model(&self) -> Option<String> {
            None
        }
        fn provider_name(&self) -> &'static str {
            "Local"
        }
    }

    #[test]
    fn only_cloud_providers_report_cloud() {
        // The worker refreshes cloud settings only for sessions whose provider is cloud.
        // A real TinyAsrProvider needs model files: `smoke_real_hf_en_pack` asserts it is not cloud.
        let cloud = super::super::CloudTranscriptionProvider::new("openai", "k".into(), "whisper-1".into());
        assert!(cloud.is_cloud());
        assert!(!Local.is_cloud());
    }
}

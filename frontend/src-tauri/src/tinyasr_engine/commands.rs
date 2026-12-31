use super::engine::{is_download_cancelled, Snapshot};
use super::{catalog, TinyAsrEngine, TinyAsrModelInfo, TinyAsrModelStatus};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::{command, AppHandle, Emitter, Manager, Runtime};

pub static TINYASR_ENGINE: Mutex<Option<Arc<TinyAsrEngine>>> = Mutex::new(None);
static MODELS_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

const NO_PACKS: &str = "No TinyASR language packs are downloaded. Download one in Settings → Transcription.";

/// Sets `app_data_dir/models/tinyasr`; call during app setup before `tinyasr_init`.
pub fn set_tinyasr_models_directory<R: Runtime>(app: &AppHandle<R>) {
    match app.path().app_data_dir() {
        Ok(dir) => {
            let dir = dir.join("models").join("tinyasr");
            log::info!("TinyASR models directory set to: {}", dir.display());
            *MODELS_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
        }
        Err(e) => log::error!("Failed to resolve app data dir for TinyASR models: {}", e),
    }
}

/// The engine, if initialized.
pub fn get_engine() -> Option<Arc<TinyAsrEngine>> {
    TINYASR_ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn init_engine() -> Result<Arc<TinyAsrEngine>, String> {
    let mut guard = TINYASR_ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(engine) = guard.as_ref() {
        return Ok(engine.clone());
    }
    let dir = MODELS_DIR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .ok_or("TinyASR models directory not initialized")?;
    let engine = Arc::new(TinyAsrEngine::new(dir).map_err(|e| format!("Failed to initialize TinyASR engine: {}", e))?);
    *guard = Some(engine.clone());
    Ok(engine)
}

fn engine() -> Result<Arc<TinyAsrEngine>, String> {
    get_engine().ok_or_else(|| "TinyASR engine not initialized".to_string())
}

fn available_packs(engine: &TinyAsrEngine) -> Vec<String> {
    engine
        .discover_models()
        .into_iter()
        .filter(|m| m.status == TinyAsrModelStatus::Available)
        .map(|m| m.name)
        .collect()
}

/// Exactly the configured pack, or an actionable error when it is unknown or not usable
/// (never a substitute). Without a configured pack, the first downloaded one (popular first).
fn select_pack(configured: Option<&str>, available: &[String]) -> Result<String, String> {
    match configured {
        Some(pack) if available.iter().any(|a| a == pack) => Ok(pack.to_string()),
        Some(pack) if catalog::find_pack(pack).is_none() => {
            Err(format!("Unknown TinyASR language pack '{}'. Choose a pack in Settings → Transcription.", pack))
        }
        Some(pack) => Err(format!(
            "The TinyASR language pack '{}' is not downloaded or is damaged. Download it in Settings → Transcription, or choose another pack.",
            pack
        )),
        None => available.first().cloned().ok_or_else(|| NO_PACKS.to_string()),
    }
}

async fn configured_pack<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    match crate::api::api::api_get_transcript_config(app.clone(), app.state(), None).await {
        Ok(Some(config)) if config.provider == "tinyasr" && !config.model.trim().is_empty() => Some(config.model),
        Ok(_) => None,
        Err(e) => {
            log::warn!("Failed to read transcript config, auto-selecting a TinyASR pack: {}", e);
            None
        }
    }
}

/// The pack `ensure_model_loaded` would load, without loading it or checking that a
/// named pack is usable: `pack_name`, else the configured pack, else the first downloaded one.
pub async fn resolve_pack_name<R: Runtime>(app: &AppHandle<R>, pack_name: Option<&str>) -> Result<String, String> {
    match pack_name.map(str::trim).filter(|m| !m.is_empty()) {
        Some(pack) => Ok(pack.to_string()),
        None => match configured_pack(app).await {
            Some(pack) => Ok(pack),
            None => {
                let engine = init_engine()?;
                select_pack(None, &available_packs(&engine))
            }
        },
    }
}

/// Loads `pack_name` exactly (else the configured pack, else the first downloaded one)
/// and returns its snapshot for one session's provider.
pub async fn ensure_model_loaded<R: Runtime>(app: &AppHandle<R>, pack_name: Option<&str>) -> Result<Snapshot, String> {
    let engine = init_engine()?;
    let configured = match pack_name.map(str::trim).filter(|m| !m.is_empty()) {
        Some(pack) => Some(pack.to_string()),
        None => configured_pack(app).await,
    };
    let target = select_pack(configured.as_deref(), &available_packs(&engine))?;
    engine
        .load_model(&target)
        .await
        .map_err(|e| format!("Failed to load TinyASR pack '{}': {}", target, e))
}

#[command]
pub async fn tinyasr_init() -> Result<(), String> {
    init_engine().map(|_| ())
}

#[command]
pub async fn tinyasr_get_available_models() -> Result<Vec<TinyAsrModelInfo>, String> {
    Ok(engine()?.discover_models())
}

#[command]
pub async fn tinyasr_load_model(model_name: String) -> Result<(), String> {
    engine()?
        .load_model(&model_name)
        .await
        .map(|_| ())
        .map_err(|e| format!("Failed to load TinyASR pack '{}': {}", model_name, e))
}

#[command]
pub async fn tinyasr_get_current_model() -> Result<Option<String>, String> {
    Ok(engine()?.get_current_model().await)
}

#[command]
pub async fn tinyasr_is_model_loaded() -> Result<bool, String> {
    Ok(engine()?.is_model_loaded().await)
}

#[command]
pub async fn tinyasr_has_available_models() -> Result<bool, String> {
    Ok(get_engine().is_some_and(|e| !available_packs(&e).is_empty()))
}

#[command]
pub async fn tinyasr_validate_model_ready<R: Runtime>(app: AppHandle<R>) -> Result<String, String> {
    let (pack, _) = ensure_model_loaded(&app, None).await?;
    Ok(pack.name.clone())
}

#[command]
pub async fn tinyasr_download_model<R: Runtime>(app_handle: AppHandle<R>, model_name: String) -> Result<(), String> {
    let engine = engine()?;
    let emit = |event: &str, payload: serde_json::Value| {
        if let Err(e) = app_handle.emit(event, payload) {
            log::error!("Failed to emit {}: {}", event, e);
        }
    };
    let on_progress = |progress: u8| {
        emit(
            "tinyasr-model-download-progress",
            serde_json::json!({ "modelName": model_name, "progress": progress, "status": "downloading" }),
        )
    };

    match engine.download_model(&model_name, &on_progress).await {
        Ok(()) => {
            log::info!("TinyASR pack '{}' downloaded", model_name);
            emit("tinyasr-model-download-complete", serde_json::json!({ "modelName": model_name }));
            Ok(())
        }
        Err(e) if is_download_cancelled(&e) => {
            log::info!("TinyASR download cancelled: {}", model_name);
            emit(
                "tinyasr-model-download-progress",
                serde_json::json!({ "modelName": model_name, "progress": 0, "status": "cancelled" }),
            );
            Ok(())
        }
        Err(e) => {
            log::error!("TinyASR download of '{}' failed: {}", model_name, e);
            emit(
                "tinyasr-model-download-error",
                serde_json::json!({ "modelName": model_name, "error": e.to_string() }),
            );
            Err(format!("Failed to download TinyASR pack '{}': {}", model_name, e))
        }
    }
}

/// Returns false when the pack was not downloading.
#[command]
pub async fn tinyasr_cancel_download(model_name: String) -> Result<bool, String> {
    Ok(engine()?.cancel_download(&model_name))
}

#[command]
pub async fn tinyasr_delete_model(model_name: String) -> Result<(), String> {
    engine()?
        .delete_model(&model_name)
        .await
        .map_err(|e| format!("Failed to delete TinyASR pack: {}", e))
}

#[command]
pub async fn tinyasr_get_models_directory() -> Result<String, String> {
    Ok(engine()?.models_dir().to_string_lossy().to_string())
}

#[command]
pub async fn tinyasr_open_models_folder() -> Result<(), String> {
    let folder_path = engine()?.models_dir().to_string_lossy().to_string();

    #[cfg(target_os = "windows")]
    crate::utils::spawn_and_reap(std::process::Command::new("explorer").arg(&folder_path))
        .map_err(|e| format!("Failed to open folder: {}", e))?;

    #[cfg(target_os = "macos")]
    crate::utils::spawn_and_reap(std::process::Command::new("open").arg(&folder_path))
        .map_err(|e| format!("Failed to open folder: {}", e))?;

    #[cfg(target_os = "linux")]
    crate::utils::spawn_and_reap(std::process::Command::new("xdg-open").arg(&folder_path))
        .map_err(|e| format!("Failed to open folder: {}", e))?;

    log::info!("Opened TinyASR models folder");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{select_pack, NO_PACKS};

    #[test]
    fn select_pack_uses_the_configured_pack_or_fails() {
        let available = vec!["en-es-it-pt".to_string(), "ja".to_string()];
        assert_eq!(select_pack(Some("ja"), &available), Ok("ja".to_string()));
        // A configured pack that is not downloaded is an error, never another pack
        let missing = select_pack(Some("ko"), &available).unwrap_err();
        assert!(missing.contains("'ko' is not downloaded"), "{missing}");
        assert!(select_pack(Some("ja"), &[]).is_err());
        assert!(select_pack(Some("../ja"), &available).unwrap_err().starts_with("Unknown"));
        // Only without a configured pack does the first downloaded one apply
        assert_eq!(select_pack(None, &available), Ok("en-es-it-pt".to_string()));
        assert_eq!(select_pack(None, &[]), Err(NO_PACKS.to_string()));
    }
}

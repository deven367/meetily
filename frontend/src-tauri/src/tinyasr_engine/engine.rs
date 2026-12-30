//! TinyASR engine: pack downloads, model lifecycle and inference.

use super::catalog::{self, Pack, LID, SHARED_ASSETS, VAD};
use crate::audio::transcription::TranscriptionError;
use anyhow::{anyhow, Result};
use futures_util::StreamExt;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

/// Auto-detected languages are remembered for the session only from clips this long (2 s),
/// so one short, ambiguous clip cannot pin the wrong language.
const CACHE_MIN_SAMPLES: usize = tinyasr::SAMPLE_RATE as usize * 2;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum TinyAsrModelStatus {
    Available,
    Missing,
    Downloading(u8),
    Error(String),
    Corrupted,
}

#[derive(Debug, Clone, Serialize)]
pub struct TinyAsrModelInfo {
    pub name: String,
    pub display_name: String,
    pub size_mb: u32,
    pub languages: Vec<String>,
    pub popular: bool,
    pub status: TinyAsrModelStatus,
    pub description: String,
}

#[derive(Debug, thiserror::Error)]
#[error("Download cancelled by user")]
pub struct DownloadCancelled;

pub fn is_download_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<DownloadCancelled>().is_some()
}

#[derive(Default)]
struct DownloadState {
    cancel: CancellationToken,
    progress: AtomicU8,
}

/// A loaded pack. Immutable: a session holding an `Arc` of it is never disturbed by
/// the engine loading, unloading or deleting packs afterwards.
pub struct LoadedPack {
    pub name: String,
    pub models: Arc<tinyasr::Models>,
    pub langs: Vec<String>,
}

/// What a session transcribes with: the pack and the optional language identifier.
pub type Snapshot = (Arc<LoadedPack>, Option<Arc<tinyasr::lid::Model>>);

pub struct TinyAsrEngine {
    models_dir: PathBuf,
    loaded: RwLock<Option<Snapshot>>,
    /// Serializes load/unload/delete so two loads never race.
    lifecycle: Mutex<()>,
    /// Serializes shared-asset downloads, which every pack download may need.
    shared_assets: Mutex<()>,
    downloads: std::sync::Mutex<HashMap<String, Arc<DownloadState>>>,
    failures: std::sync::Mutex<HashMap<String, String>>,
    /// Packs whose file failed to load; shown as Corrupted and re-downloaded on request.
    corrupted: std::sync::Mutex<HashSet<String>>,
}

/// Removes a pack's download reservation however the download ends.
struct DownloadGuard<'a> {
    engine: &'a TinyAsrEngine,
    name: String,
}

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        lock(&self.engine.downloads).remove(&self.name);
    }
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4)
}

fn is_installed(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

/// A `.tzf` pack file is non-empty and starts with its `TZF` magic.
fn has_tzf_magic(path: &Path) -> bool {
    let mut magic = [0u8; 3];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"TZF"
}

impl TinyAsrEngine {
    pub fn new(models_dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&models_dir)
            .map_err(|e| anyhow!("Failed to create TinyASR models directory: {}", e))?;
        Ok(Self {
            models_dir,
            loaded: RwLock::new(None),
            lifecycle: Mutex::new(()),
            shared_assets: Mutex::new(()),
            downloads: Default::default(),
            failures: Default::default(),
            corrupted: Default::default(),
        })
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    pub fn discover_models(&self) -> Vec<TinyAsrModelInfo> {
        let vad_installed = is_installed(&self.models_dir.join(VAD.file_name));
        let downloads = lock(&self.downloads);
        let failures = lock(&self.failures);
        let corrupted = lock(&self.corrupted);
        catalog::PACKS
            .iter()
            .map(|pack| {
                let path = self.models_dir.join(pack.file_name());
                let status = if let Some(d) = downloads.get(pack.name) {
                    TinyAsrModelStatus::Downloading(d.progress.load(Ordering::Relaxed))
                } else if path.exists() && (corrupted.contains(pack.name) || !has_tzf_magic(&path)) {
                    TinyAsrModelStatus::Corrupted
                } else if vad_installed && path.exists() {
                    TinyAsrModelStatus::Available
                } else if let Some(error) = failures.get(pack.name) {
                    TinyAsrModelStatus::Error(error.clone())
                } else {
                    TinyAsrModelStatus::Missing
                };
                model_info(pack, status)
            })
            .collect()
    }

    /// Loads `name` (kept if already loaded) and returns its snapshot.
    pub async fn load_model(&self, name: &str) -> Result<Snapshot> {
        let pack = catalog::find_pack(name).ok_or_else(|| anyhow!("Unknown TinyASR pack '{}'", name))?;
        let _lifecycle = self.lifecycle.lock().await;
        if let Some(loaded) = self.loaded.read().await.as_ref().filter(|(p, _)| p.name == name) {
            return Ok(loaded.clone());
        }

        let asr_path = self.models_dir.join(pack.file_name());
        let vad_path = self.models_dir.join(VAD.file_name);
        let lid_path = self.models_dir.join(LID.file_name);
        if !asr_path.exists() || !is_installed(&vad_path) {
            return Err(anyhow!("TinyASR pack '{}' is not downloaded", name));
        }
        if !has_tzf_magic(&asr_path) {
            lock(&self.corrupted).insert(name.to_string());
            return Err(anyhow!("TinyASR pack '{}' is corrupted; download it again", name));
        }

        // Free the previous pack before reading the next one (sessions keep their own snapshot)
        self.loaded.write().await.take();
        let threads = default_threads();
        // Err((pack file at fault, error)) so only a bad pack file is marked corrupted
        let loaded = tokio::task::spawn_blocking(move || -> std::result::Result<_, (bool, anyhow::Error)> {
            let asr = std::fs::read(&asr_path).map_err(|e| (false, anyhow!("Failed to read pack file: {}", e)))?;
            let vad = std::fs::read(&vad_path).map_err(|e| (false, anyhow!("Failed to read VAD model: {}", e)))?;
            let mut models = match tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &vad }) {
                Ok(models) => models,
                Err(e) if tinyasr::Vad::from_onnx(&vad).is_err() => {
                    // Remove it so the next download of any pack fetches it again
                    let _ = std::fs::remove_file(&vad_path);
                    return Err((false, anyhow!("The TinyASR voice activity model was corrupted and has been removed; download the pack again ({})", e)));
                }
                Err(e) => return Err((true, anyhow!("Invalid TinyASR pack: {}", e))),
            };
            models.set_threads(threads);
            // Language ID is optional: without it, multi-language packs use their first language
            let lid = match std::fs::read(&lid_path) {
                Ok(bytes) => match tinyasr::lid::Model::from_bytes(&bytes) {
                    Ok(mut lid) => {
                        lid.set_threads(threads);
                        Some(Arc::new(lid))
                    }
                    Err(e) => {
                        log::warn!("TinyASR language ID model is invalid and was removed, auto-detection disabled: {}", e);
                        let _ = std::fs::remove_file(&lid_path);
                        None
                    }
                },
                Err(_) => None,
            };
            let langs: Vec<String> = models.langs().into_iter().map(str::to_string).collect();
            if langs.is_empty() {
                return Err((true, anyhow!("TinyASR pack declares no languages")));
            }
            Ok((models, langs, lid))
        })
        .await
        .map_err(|e| anyhow!("TinyASR load task failed: {}", e))?;

        let (models, langs, lid) = match loaded {
            Ok(loaded) => loaded,
            Err((pack_corrupted, e)) => {
                if pack_corrupted {
                    lock(&self.corrupted).insert(name.to_string());
                }
                return Err(e);
            }
        };
        lock(&self.corrupted).remove(name);
        log::info!(
            "Loaded TinyASR pack '{}' ({} threads, languages: {}, language ID: {})",
            pack.name,
            threads,
            langs.join(","),
            lid.is_some()
        );
        let snapshot: Snapshot = (Arc::new(LoadedPack { name: name.to_string(), models: Arc::new(models), langs }), lid);
        *self.loaded.write().await = Some(snapshot.clone());
        Ok(snapshot)
    }

    pub async fn unload_model(&self) -> bool {
        let _lifecycle = self.lifecycle.lock().await;
        let unloaded = self.loaded.write().await.take().is_some();
        if unloaded {
            log::info!("TinyASR pack unloaded");
        }
        unloaded
    }

    pub async fn get_current_model(&self) -> Option<String> {
        self.loaded.read().await.as_ref().map(|(p, _)| p.name.clone())
    }

    pub async fn is_model_loaded(&self) -> bool {
        self.loaded.read().await.is_some()
    }

    pub async fn delete_model(&self, name: &str) -> Result<()> {
        let pack = catalog::find_pack(name).ok_or_else(|| anyhow!("Unknown TinyASR pack '{}'", name))?;
        if lock(&self.downloads).contains_key(name) {
            return Err(anyhow!("TinyASR pack '{}' is downloading", name));
        }
        let _lifecycle = self.lifecycle.lock().await;
        let mut loaded = self.loaded.write().await;
        if loaded.as_ref().is_some_and(|(p, _)| p.name == name) {
            loaded.take();
        }
        drop(loaded);
        // Shared assets stay: other packs use them
        match tokio::fs::remove_file(self.models_dir.join(pack.file_name())).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!("Failed to delete TinyASR pack '{}': {}", name, e)),
        }
        lock(&self.failures).remove(name);
        lock(&self.corrupted).remove(name);
        Ok(())
    }

    /// Requests cancellation; false when the pack is not downloading.
    pub fn cancel_download(&self, name: &str) -> bool {
        match lock(&self.downloads).get(name) {
            Some(state) => {
                state.cancel.cancel();
                true
            }
            None => false,
        }
    }

    fn reserve_download(&self, name: &str) -> Result<(DownloadGuard<'_>, Arc<DownloadState>)> {
        let mut downloads = lock(&self.downloads);
        if downloads.contains_key(name) {
            return Err(anyhow!("TinyASR pack '{}' is already downloading", name));
        }
        let state = Arc::new(DownloadState::default());
        downloads.insert(name.to_string(), state.clone());
        Ok((DownloadGuard { engine: self, name: name.to_string() }, state))
    }

    /// Downloads whatever the pack still needs (shared assets, then the pack itself).
    pub async fn download_model(&self, name: &str, on_progress: &(dyn Fn(u8) + Send + Sync)) -> Result<()> {
        let pack = catalog::find_pack(name).ok_or_else(|| anyhow!("Unknown TinyASR pack '{}'", name))?;
        let (_guard, state) = self.reserve_download(name)?;
        lock(&self.failures).remove(name);
        let result = self.download_pack(pack, &state, on_progress).await;
        match &result {
            Ok(()) => {
                lock(&self.corrupted).remove(name);
            }
            Err(e) if !is_download_cancelled(e) => {
                lock(&self.failures).insert(name.to_string(), e.to_string());
            }
            Err(_) => {}
        }
        result
    }

    async fn download_pack(&self, pack: &Pack, state: &DownloadState, on_progress: &(dyn Fn(u8) + Send + Sync)) -> Result<()> {
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .user_agent(concat!("Meetily/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(3600))
            .build()
            .map_err(|e| anyhow!("Failed to create HTTP client: {}", e))?;

        let missing = |file: &str| !is_installed(&self.models_dir.join(file));
        let pack_file = pack.file_name();
        // A corrupted pack is downloaded again; the atomic install replaces it
        let pack_path = self.models_dir.join(&pack_file);
        let pack_needed = !has_tzf_magic(&pack_path) || lock(&self.corrupted).contains(pack.name);
        let shared: Vec<_> = SHARED_ASSETS.iter().filter(|a| missing(a.file_name)).collect();
        let total = shared.iter().map(|a| a.gz_size).sum::<u64>()
            + if pack_needed { pack.gz_size } else { 0 };
        let total = total.max(1);
        let mut done = 0u64;
        let report = |bytes: u64| {
            let percent = (bytes * 100 / total).min(100) as u8;
            if state.progress.swap(percent, Ordering::Relaxed) != percent {
                on_progress(percent);
            }
        };

        {
            let _shared = tokio::select! {
                _ = state.cancel.cancelled() => return Err(DownloadCancelled.into()),
                guard = self.shared_assets.lock() => guard,
            };
            for asset in shared {
                // Another pack's download may have installed it while we waited
                if missing(asset.file_name) {
                    let url = catalog::asset_url(asset.file_name);
                    fetch_and_install(&client, &url, &self.models_dir, asset.file_name, asset.gz_size, &state.cancel, &mut |b| report(done + b)).await?;
                }
                done += asset.gz_size;
                report(done);
            }
        }
        if pack_needed {
            let url = catalog::asset_url(&pack_file);
            fetch_and_install(&client, &url, &self.models_dir, &pack_file, pack.gz_size, &state.cancel, &mut |b| report(done + b)).await?;
        }
        state.progress.store(100, Ordering::Relaxed);
        on_progress(100);
        Ok(())
    }
}

impl LoadedPack {
    /// Err with a user-facing message when an explicit language preference is not in this pack.
    pub fn check_language(&self, language: Option<&str>) -> std::result::Result<(), String> {
        let Some(want) = requested_language(language) else { return Ok(()) };
        if match_language(&self.langs, &want).is_some() {
            return Ok(());
        }
        Err(format!(
            "The TinyASR language pack '{}' does not support language '{}' (it supports: {}). Choose another language or download a matching pack.",
            self.name,
            want,
            self.langs.join(", ")
        ))
    }

    /// Transcribes 16 kHz mono audio. `cached` is the session's earlier detected language.
    /// Returns the text and, for auto mode, a detected language worth caching for the session.
    pub async fn transcribe(
        self: &Arc<Self>,
        lid: Option<Arc<tinyasr::lid::Model>>,
        samples: Vec<f32>,
        language: Option<&str>,
        cached: Option<&str>,
    ) -> std::result::Result<(String, Option<String>), TranscriptionError> {
        let langs = &self.langs;
        let fixed = match requested_language(language) {
            Some(want) => Some(match_language(langs, &want).ok_or(TranscriptionError::UnsupportedLanguage(want))?),
            None if langs.len() == 1 => Some(langs[0].clone()),
            None => cached.and_then(|c| match_language(langs, c)),
        };

        let pack = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut detected = None;
            let lang = match fixed {
                Some(lang) => lang,
                None => {
                    detected = lid.and_then(|lid| detect_language(&lid, &samples, &pack.langs));
                    detected.clone().unwrap_or_else(|| pack.langs[0].clone())
                }
            };
            let pieces = tinyasr::Transcription::new(&pack.models, &samples, &[lang.as_str()], tinyasr::DEFAULT_BEAM);
            let text = join_words(pieces.flatten());
            (text, detected.filter(|_| samples.len() >= CACHE_MIN_SAMPLES))
        })
        .await
        .map_err(|e| TranscriptionError::EngineFailed(format!("TinyASR inference task failed: {}", e)))
    }
}

fn model_info(pack: &Pack, status: TinyAsrModelStatus) -> TinyAsrModelInfo {
    let languages: Vec<String> = pack.languages.iter().map(|l| l.to_string()).collect();
    TinyAsrModelInfo {
        name: pack.name.to_string(),
        display_name: format!("TinyASR {}", languages.join(" · ").to_uppercase()),
        size_mb: pack.gz_size.div_ceil(1024 * 1024) as u32,
        description: format!(
            "Compact INT4 model for {} language{}; runs fully on-device on the CPU",
            languages.len(),
            if languages.len() == 1 { "" } else { "s" }
        ),
        languages,
        popular: pack.popular,
        status,
    }
}

/// Streams `url` to `<file>.gz.part`, checks it is exactly `gz_size` bytes, then installs it.
/// The `.gz.part` and `.tmp` files are removed whatever happens.
async fn fetch_and_install(
    client: &reqwest::Client,
    url: &str,
    dir: &Path,
    file: &str,
    gz_size: u64,
    cancel: &CancellationToken,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<()> {
    let part = dir.join(format!("{}.gz.part", file));
    let result = async {
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(DownloadCancelled.into()),
            response = client.get(url).send() => response
                .and_then(|r| r.error_for_status())
                .map_err(|e| anyhow!("Failed to download {}: {}", file, e))?,
        };
        let mut out = tokio::fs::File::create(&part).await?;
        let mut stream = response.bytes_stream();
        let mut received = 0u64;
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(DownloadCancelled.into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| anyhow!("Download of {} interrupted: {}", file, e))?;
            received += chunk.len() as u64;
            check_size(file, received, gz_size, false)?;
            out.write_all(&chunk).await?;
            on_bytes(received);
        }
        out.flush().await?;
        drop(out);
        check_size(file, received, gz_size, true)?;
        if cancel.is_cancelled() {
            return Err(DownloadCancelled.into());
        }
        let (part, dest, token) = (part.clone(), dir.join(file), cancel.clone());
        tokio::task::spawn_blocking(move || install_gz(&part, &dest, &token))
            .await
            .map_err(|e| anyhow!("Install task failed: {}", e))?
            .map_err(|e| match cancel.is_cancelled() {
                true => DownloadCancelled.into(),
                false => anyhow!("Failed to decompress {}: {}", file, e),
            })
    }
    .await;
    let _ = tokio::fs::remove_file(&part).await;
    result
}

/// Rejects a download that grew past, or (when `complete`) ended short of, its exact size.
fn check_size(file: &str, received: u64, expected: u64, complete: bool) -> Result<()> {
    if received > expected || (complete && received != expected) {
        return Err(anyhow!("{} has {} bytes, expected exactly {}", file, received, expected));
    }
    Ok(())
}

/// Decompresses `gz` into `<dest>.tmp`, then renames it to `dest` so `dest` is never partial.
/// A cancellation seen after decompressing leaves `dest` untouched.
fn install_gz(gz: &Path, dest: &Path, cancel: &CancellationToken) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp = dest.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let result = (|| {
        let mut decoder = flate2::read::GzDecoder::new(std::io::BufReader::new(std::fs::File::open(gz)?));
        let mut out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        std::io::copy(&mut decoder, &mut out)?;
        out.flush()?;
        out.get_ref().sync_all()?;
        drop(out);
        if cancel.is_cancelled() {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "download cancelled"));
        }
        std::fs::rename(&tmp, dest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Normalized explicit language, or None for auto-detection.
fn requested_language(language: Option<&str>) -> Option<String> {
    let lang = language?.trim().to_lowercase();
    match lang.as_str() {
        "" | "auto" | "auto-translate" => None,
        _ => Some(lang),
    }
}

fn base_code(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

/// The pack language for `want`: an exact code match, then the Norwegian written forms
/// ("nb" → "no-Bokmål", "nn" → "no-Nynorsk"), else the same base code ("pt-BR" → "pt", "no" → first "no-*").
fn match_language(langs: &[String], want: &str) -> Option<String> {
    let want = want.trim();
    let norwegian = |form: &str| {
        langs.iter().find(|l| base_code(l).eq_ignore_ascii_case("no") && l.to_lowercase().contains(form))
    };
    langs
        .iter()
        .find(|l| l.eq_ignore_ascii_case(want))
        .or_else(|| match want.to_ascii_lowercase().as_str() {
            "nb" => norwegian("bokm"),
            "nn" => norwegian("nynorsk"),
            _ => None,
        })
        .or_else(|| langs.iter().find(|l| base_code(l).eq_ignore_ascii_case(base_code(want))))
        .cloned()
}

fn detect_language(lid: &tinyasr::lid::Model, samples: &[f32], langs: &[String]) -> Option<String> {
    let allowed: Vec<&str> = langs.iter().map(String::as_str).collect();
    let probs = lid.predict_parallel(samples, tinyasr::lid::Mode::Fast);
    let restricted = lid.restrict(&probs, &allowed);
    let (code, _) = *lid.top(&restricted, 1).first()?;
    match_language(langs, code)
}

/// Joins words with spaces, except before words marked `join` (syllables, CJK characters).
fn join_words(words: impl IntoIterator<Item = tinyasr::Word>) -> String {
    let mut text = String::new();
    for word in words {
        if !text.is_empty() && !word.join {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word { text: text.to_string(), start: 0.0, end: 0.0, join }
    }

    fn langs(codes: &[&str]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    /// Serves `body` once over HTTP on localhost and returns its URL.
    async fn serve_once(body: Vec<u8>) -> String {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(&body).await.unwrap();
        });
        format!("http://{}/file.gz", addr)
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn language_requests_and_matching() {
        for auto in [None, Some(""), Some("  "), Some("auto"), Some("AUTO"), Some("auto-translate")] {
            assert_eq!(requested_language(auto), None, "{auto:?}");
        }
        assert_eq!(requested_language(Some(" PT-br ")), Some("pt-br".to_string()));

        let pack = langs(&["en", "es", "it", "pt"]);
        assert_eq!(match_language(&pack, "ES"), Some("es".to_string()));
        assert_eq!(match_language(&pack, "pt-br"), Some("pt".to_string()));
        assert_eq!(match_language(&pack, "pt_BR"), Some("pt".to_string()));
        assert_eq!(match_language(&pack, "fr"), None);
        assert_eq!(match_language(&pack, "e"), None);

        let kurdish = langs(&["ku-Sorani", "ku-Kurmanji"]);
        assert_eq!(match_language(&kurdish, "ku-kurmanji"), Some("ku-Kurmanji".to_string()));
        assert_eq!(match_language(&kurdish, "ku"), Some("ku-Sorani".to_string()));

        // Runtime codes from the real nl-sv-no-da-is-af and uz pack headers
        let nordic = langs(&["nl", "sv", "no-Bokmål", "no-Nynorsk", "da", "is", "af"]);
        assert_eq!(match_language(&nordic, "nb"), Some("no-Bokmål".to_string()));
        assert_eq!(match_language(&nordic, "NN"), Some("no-Nynorsk".to_string()));
        assert_eq!(match_language(&nordic, "no"), Some("no-Bokmål".to_string()));
        assert_eq!(match_language(&nordic, "no-nynorsk"), Some("no-Nynorsk".to_string()));
        assert_eq!(match_language(&langs(&["nb"]), "nb"), Some("nb".to_string()));
        assert_eq!(match_language(&langs(&["en"]), "nb"), None);
        let uz = langs(&["en", "uz-Latn", "uz-Latin-Russian", "uz-Cyrl"]);
        assert_eq!(match_language(&uz, "uz"), Some("uz-Latn".to_string()));
        assert_eq!(match_language(&uz, "uz-cyrl"), Some("uz-Cyrl".to_string()));
        assert_eq!(match_language(&uz, "en"), Some("en".to_string()));
    }

    #[test]
    fn join_words_respects_join_flags() {
        assert_eq!(join_words(Vec::new()), "");
        assert_eq!(join_words([word("Hello", false), word("world.", false)]), "Hello world.");
        // A joined first word gets no leading space either
        assert_eq!(join_words([word("你", true), word("好", true), word("。", true)]), "你好。");
        assert_eq!(join_words([word("ស្រ", false), word("លាញ់", true), word("ok", false)]), "ស្រលាញ់ ok");
        assert_eq!(join_words([word(" padded ", false)]), "padded");
    }

    #[test]
    fn size_checks_are_exact() {
        assert!(check_size("f", 5, 10, false).is_ok());
        assert!(check_size("f", 11, 10, false).is_err());
        assert!(check_size("f", 10, 10, true).is_ok());
        assert!(check_size("f", 9, 10, true).is_err());
    }

    #[test]
    fn install_gz_is_atomic_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let gz_path = dir.path().join("a.tzf.gz.part");
        let dest = dir.path().join("a.tzf");

        let token = CancellationToken::new();

        std::fs::write(&gz_path, gz(b"model bytes")).unwrap();
        install_gz(&gz_path, &dest, &token).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"model bytes");
        assert!(!dir.path().join("a.tzf.tmp").exists());

        // A corrupt archive leaves neither a tmp file nor a replaced destination
        std::fs::write(&gz_path, b"not gzip").unwrap();
        assert!(install_gz(&gz_path, &dir.path().join("b.tzf"), &token).is_err());
        assert!(!dir.path().join("b.tzf").exists());
        assert!(!dir.path().join("b.tzf.tmp").exists());

        // Cancelled after decompressing: the existing file is kept and the tmp file removed
        std::fs::write(&gz_path, gz(b"new bytes")).unwrap();
        token.cancel();
        assert!(install_gz(&gz_path, &dest, &token).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"model bytes");
        assert!(!dir.path().join("a.tzf.tmp").exists());
    }

    #[tokio::test]
    async fn fetch_installs_exact_size_downloads_only() {
        let client = reqwest::Client::new();
        let body = gz(b"vad weights");
        let cancel = CancellationToken::new();
        let mut last = 0;

        let dir = tempfile::tempdir().unwrap();
        let url = serve_once(body.clone()).await;
        fetch_and_install(&client, &url, dir.path(), "silero_vad.onnx", body.len() as u64, &cancel, &mut |b| last = b)
            .await
            .unwrap();
        assert_eq!(last, body.len() as u64);
        assert_eq!(std::fs::read(dir.path().join("silero_vad.onnx")).unwrap(), b"vad weights");
        assert_eq!(leftovers(dir.path()), ["silero_vad.onnx"]);

        for expected in [body.len() as u64 + 1, body.len() as u64 - 1] {
            let dir = tempfile::tempdir().unwrap();
            let url = serve_once(body.clone()).await;
            let error = fetch_and_install(&client, &url, dir.path(), "x.tzf", expected, &cancel, &mut |_| {})
                .await
                .unwrap_err();
            assert!(error.to_string().contains("expected exactly"), "{error}");
            assert!(leftovers(dir.path()).is_empty(), "{:?}", leftovers(dir.path()));
        }

        let dir = tempfile::tempdir().unwrap();
        let url = serve_once(body.clone()).await;
        cancel.cancel();
        let error = fetch_and_install(&client, &url, dir.path(), "x.tzf", body.len() as u64, &cancel, &mut |_| {})
            .await
            .unwrap_err();
        assert!(is_download_cancelled(&error));
        assert!(leftovers(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn engine_state_without_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TinyAsrEngine::new(dir.path().join("tinyasr")).unwrap();
        let status = |name: &str| engine.discover_models().into_iter().find(|m| m.name == name).unwrap().status;

        let models = engine.discover_models();
        assert_eq!(models.len(), catalog::PACKS.len());
        assert!(models.iter().all(|m| m.status == TinyAsrModelStatus::Missing));
        assert_eq!(models[0].languages, ["en", "es", "it", "pt"]);
        assert_eq!(models[0].size_mb, 31);

        // A pack is available only with the VAD model next to it
        std::fs::write(engine.models_dir().join("fr-de.tzf"), b"TZF7 not a real model").unwrap();
        assert_eq!(status("fr-de"), TinyAsrModelStatus::Missing);
        std::fs::write(engine.models_dir().join("silero_vad.onnx"), b"x").unwrap();
        assert_eq!(status("fr-de"), TinyAsrModelStatus::Available);
        // Empty files and files without the TZF magic are corrupted
        std::fs::write(engine.models_dir().join("zh.tzf"), b"").unwrap();
        assert_eq!(status("zh"), TinyAsrModelStatus::Corrupted);
        std::fs::write(engine.models_dir().join("ja.tzf"), b"<html>error page</html>").unwrap();
        assert_eq!(status("ja"), TinyAsrModelStatus::Corrupted);
        assert!(engine.load_model("ja").await.err().unwrap().to_string().contains("corrupted"));

        // Invalid bytes fail to load and leave nothing loaded. The VAD file is the invalid
        // one here, so it is removed (to be re-downloaded) and the pack is not blamed.
        assert!(engine.load_model("fr-de").await.err().unwrap().to_string().contains("voice activity"));
        assert!(!engine.models_dir().join("silero_vad.onnx").exists());
        assert_eq!(status("fr-de"), TinyAsrModelStatus::Missing);
        assert!(engine.load_model("../fr-de").await.is_err());
        assert!(engine.load_model("ko").await.err().unwrap().to_string().contains("not downloaded"));
        assert!(!engine.is_model_loaded().await);
        assert_eq!(engine.get_current_model().await, None);
        assert!(!engine.unload_model().await);

        // Download reservations: one per pack, released on drop, cancellable while held
        {
            let _reserved = engine.reserve_download("ko").unwrap();
            assert!(engine.reserve_download("ko").is_err());
            assert!(matches!(status("ko"), TinyAsrModelStatus::Downloading(0)));
            assert!(engine.cancel_download("ko"));
            assert!(engine.delete_model("ko").await.is_err());
        }
        assert!(!engine.cancel_download("ko"));
        assert_eq!(status("ko"), TinyAsrModelStatus::Missing);
        assert!(engine.download_model("nope", &|_| {}).await.is_err());

        // A pack file that fails to parse (with a valid-looking VAD) is marked corrupted
        lock(&engine.corrupted).insert("fr-de".to_string());
        assert_eq!(status("fr-de"), TinyAsrModelStatus::Corrupted);
        std::fs::write(engine.models_dir().join("silero_vad.onnx"), b"x").unwrap();
        engine.delete_model("fr-de").await.unwrap();
        engine.delete_model("fr-de").await.unwrap();
        assert_eq!(status("fr-de"), TinyAsrModelStatus::Missing);
        assert!(engine.models_dir().join("silero_vad.onnx").exists());
    }

    #[tokio::test]
    async fn cancel_while_waiting_for_shared_assets() {
        let dir = tempfile::tempdir().unwrap();
        let engine = TinyAsrEngine::new(dir.path().to_path_buf()).unwrap();
        // Another pack's download holds the shared-asset lock
        let _held = engine.shared_assets.lock().await;
        let (result, cancelled) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(engine.download_model("ko", &|_| {}), async {
                tokio::task::yield_now().await;
                engine.cancel_download("ko")
            })
        })
        .await
        .expect("cancellation must not wait for the shared-asset lock");
        assert!(cancelled);
        assert!(is_download_cancelled(&result.unwrap_err()));
        assert!(leftovers(dir.path()).is_empty());
        assert!(!matches!(
            engine.discover_models().into_iter().find(|m| m.name == "ko").unwrap().status,
            TinyAsrModelStatus::Error(_)
        ));
    }

    /// Real end-to-end check against Hugging Face (network, ~37 MB). Run with
    /// `cargo test --lib tinyasr_engine::engine::tests::smoke_real_hf_en_pack -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn smoke_real_hf_en_pack() {
        use crate::audio::transcription::{TinyAsrProvider, TranscriptionProvider};
        let dir = tempfile::tempdir().unwrap();
        let engine = TinyAsrEngine::new(dir.path().to_path_buf()).unwrap();
        let last = std::sync::Mutex::new(0u8);
        engine.download_model("en-es-it-pt", &|p| *last.lock().unwrap() = p).await.unwrap();
        assert_eq!(*last.lock().unwrap(), 100);
        for file in ["silero_vad.onnx", "tinylid.bin", "en-es-it-pt.tzf"] {
            let len = std::fs::metadata(dir.path().join(file)).unwrap().len();
            println!("installed {file}: {len} bytes");
        }
        assert!(has_tzf_magic(&dir.path().join("en-es-it-pt.tzf")));
        assert_eq!(engine.discover_models()[0].status, TinyAsrModelStatus::Available);

        let snapshot = engine.load_model("en-es-it-pt").await.unwrap();
        println!("runtime langs: {:?}, language ID loaded: {}", snapshot.0.models.langs(), snapshot.1.is_some());
        assert!(snapshot.0.models.langs().contains(&"en"));
        assert!(snapshot.1.is_some(), "tinylid.bin must load");
        let provider = TinyAsrProvider::new(snapshot);
        assert!(!provider.is_cloud(), "TinyASR must never take the cloud refresh path");
        assert!(provider.check_language(Some("en")).is_ok());
        assert!(provider.check_language(Some("ja")).is_err());

        // The provider's snapshot survives the engine unloading and deleting the pack
        assert!(engine.unload_model().await);
        engine.delete_model("en-es-it-pt").await.unwrap();
        assert!(!engine.is_model_loaded().await);

        // 2 s synthetic clip: a 220 Hz tone with a little noise
        let audio: Vec<f32> = (0..32_000)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin() + 0.01 * ((i * 7919 % 100) as f32 / 100.0 - 0.5)
            })
            .collect();
        let fixed = provider.transcribe(audio.clone(), Some("en".into())).await.unwrap();
        println!("fixed en transcript: {:?}", fixed.text);
        let auto = provider.transcribe(audio, None).await.unwrap();
        println!("auto transcript: {:?}", auto.text);
        assert!(provider.is_model_loaded().await);
        assert_eq!(provider.get_current_model().await.as_deref(), Some("en-es-it-pt"));
    }
}

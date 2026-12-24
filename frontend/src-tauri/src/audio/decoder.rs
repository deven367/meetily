// Audio file decoder for retranscription feature
// Uses Symphonia to decode MP4/AAC audio files, with ffmpeg fallback for
// formats Symphonia can't handle (MKV, WebM, WMA)

use anyhow::{anyhow, Result};
use log::{debug, error, info, warn};
use rayon::prelude::*;
use std::borrow::Cow;
use std::path::Path;
use std::process::{Command, Stdio};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::audio_processing::{audio_to_mono, resample};
use super::ffmpeg::find_ffmpeg_path;

/// Extensions requiring ffmpeg pre-conversion (Symphonia lacks these demuxers/codecs).
/// .ogg is included because Symphonia 0.5 has no Opus codec: .ogg files may carry
/// Vorbis *or* Opus (e.g. WhatsApp voice notes are Opus-in-Ogg) and the payload
/// cannot be told apart by extension. FFmpeg decodes both, same as webm.
const FFMPEG_ONLY_EXTENSIONS: &[&str] = &["mkv", "webm", "wma", "ogg"];

/// Sample rate the VAD and every transcription engine expect.
const WHISPER_SAMPLE_RATE: u32 = 16000;

/// Mono source-rate samples (5 min at 48kHz) buffered before conversion switches
/// from one resampler pass over the whole file to 60-second chunks. This also
/// bounds how much source-rate audio is ever held in memory.
const LARGE_FILE_THRESHOLD: usize = 14_400_000;

/// Progress callback for long-running operations
/// Returns current progress (0-100) and a message
pub type ProgressCallback = Box<dyn Fn(u32, &str) + Send>;

/// Decoded audio, already converted for speech detection and transcription
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    /// 16kHz mono samples in the range -1.0 to 1.0
    pub samples: Vec<f32>,
    /// Sample rate the decoder produced before conversion
    pub source_sample_rate: u32,
    /// Channel count the decoder produced before conversion
    pub source_channels: u16,
    /// Duration in seconds
    pub duration_seconds: f64,
}

/// Converts decoded audio to 16kHz mono while it is still being decoded.
///
/// Only audio waiting to be resampled is held at the source rate, so memory
/// follows the 16kHz output instead of the full-rate, multi-channel input
/// (2.8 GB for one hour of 48kHz stereo when the whole file was collected first).
///
/// Large files go through the sinc resampler in 60-second chunks, resampled in
/// parallel and merged with a 100ms cross-fade. Linear interpolation is not an
/// option: it has no anti-aliasing filter, and the artifacts make VAD miss
/// speech in long recordings.
struct WhisperConverter {
    source_rate: u32,
    /// Mono samples at the source rate that are not resampled yet
    pending: Vec<f32>,
    /// 16kHz mono result
    output: Vec<f32>,
    /// Loudest source sample, for the final normalization
    peak: f32,
    chunk_samples: usize,
    large_file_threshold: usize,
}

impl WhisperConverter {
    fn new(source_rate: u32, expected_frames: Option<u64>) -> Self {
        let mut output = Vec::new();
        if let Some(frames) = expected_frames {
            // Growing by doubling would briefly hold the result twice. The count comes
            // from the container, so a failed reservation is not an error.
            let expected = frames as f64 * WHISPER_SAMPLE_RATE as f64 / source_rate as f64;
            let _ = output.try_reserve_exact(expected as usize);
        }
        Self {
            source_rate,
            pending: Vec::new(),
            output,
            peak: 0.0,
            chunk_samples: source_rate as usize * 60,
            large_file_threshold: LARGE_FILE_THRESHOLD,
        }
    }

    /// Add interleaved samples. `samples` must hold whole frames.
    fn push(&mut self, samples: &[f32], channels: u16) -> Result<()> {
        let start = self.pending.len();
        if channels > 1 {
            self.pending.extend(audio_to_mono(samples, channels));
        } else {
            self.pending.extend_from_slice(samples);
        }
        for sample in &mut self.pending[start..] {
            if sample.is_finite() {
                self.peak = self.peak.max(sample.abs());
            } else {
                *sample = 0.0;
            }
        }

        if self.source_rate == WHISPER_SAMPLE_RATE {
            self.output.append(&mut self.pending);
        } else if self.pending.len() > self.large_file_threshold {
            self.resample_chunks(false)?;
        }
        Ok(())
    }

    /// Resample every complete chunk in `pending`, plus the partial tail when `last`.
    fn resample_chunks(&mut self, last: bool) -> Result<()> {
        // 100ms overlap in the input domain to cross-fade between chunks
        let overlap_input = self.source_rate as usize / 10;
        let overlap_output = (overlap_input as f64 * WHISPER_SAMPLE_RATE as f64
            / self.source_rate as f64) as usize;

        let pending = &self.pending;
        let source_rate = self.source_rate;
        let mut ranges = Vec::new();
        let mut start = 0usize;
        while start < pending.len() {
            let end = start + self.chunk_samples + overlap_input;
            if !last && end > pending.len() {
                break;
            }
            ranges.push(start..end.min(pending.len()));
            start += self.chunk_samples;
        }

        // Each chunk is independent and CPU-bound; merging depends on order
        let resampled = ranges
            .into_par_iter()
            .map(|range| resample(&pending[range], source_rate, WHISPER_SAMPLE_RATE))
            .collect::<Result<Vec<_>>>()?;
        for chunk in &resampled {
            append_with_cross_fade(&mut self.output, chunk, overlap_output);
        }

        self.pending.drain(..start.min(self.pending.len()));
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<f32>> {
        if self.source_rate != WHISPER_SAMPLE_RATE {
            if self.output.is_empty() && self.pending.len() <= self.large_file_threshold {
                self.output = resample(&self.pending, self.source_rate, WHISPER_SAMPLE_RATE)?;
            } else {
                self.resample_chunks(true)?;
            }
        }

        // Some files exceed the valid range and are scaled down as a whole. The peak is
        // only known now; resampling is linear, so scaling its output is equivalent.
        // The clamp also catches resampler overshoot (Gibbs phenomenon), which VAD rejects.
        let scale = if self.peak > 1.0 {
            info!("Audio samples exceed valid range (max: {:.3}), normalizing...", self.peak);
            1.0 / self.peak
        } else {
            1.0
        };
        for sample in &mut self.output {
            *sample = (*sample * scale).clamp(-1.0, 1.0);
        }
        Ok(self.output)
    }
}

/// Append `chunk`, blending its first `overlap` samples with the end of `output`
/// to hide the discontinuity between independently resampled chunks.
fn append_with_cross_fade(output: &mut Vec<f32>, chunk: &[f32], overlap: usize) {
    let fade_len = overlap.min(chunk.len()).min(output.len());
    let fade_start = output.len() - fade_len;
    for (i, (tail, head)) in output[fade_start..].iter_mut().zip(chunk).enumerate() {
        let t = i as f32 / fade_len as f32;
        *tail = *tail * (1.0 - t) + head * t;
    }
    output.extend_from_slice(&chunk[fade_len..]);
}

/// Check if a file extension requires ffmpeg pre-conversion
fn needs_ffmpeg_conversion(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| FFMPEG_ONLY_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Convert an audio file to WAV using ffmpeg for formats Symphonia can't decode.
///
/// Returns a `TempPath` that auto-deletes the temporary WAV file when dropped.
/// The caller must keep the `TempPath` alive until decoding of the WAV is complete.
fn convert_to_wav_with_ffmpeg(
    input_path: &Path,
    progress_callback: Option<&ProgressCallback>,
) -> Result<tempfile::TempPath> {
    let ffmpeg_path = find_ffmpeg_path().ok_or_else(|| {
        anyhow!(
            "FFmpeg not found. FFmpeg is required to decode .{} files. \
             It will be downloaded automatically on next launch, or install it manually.",
            input_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("this format")
        )
    })?;

    // Create temp file in the same directory as the input to avoid cross-device issues
    let parent_dir = input_path.parent().unwrap_or_else(|| Path::new("."));
    let temp_file = tempfile::Builder::new()
        .prefix(".meetily_decode_")
        .suffix(".wav")
        .tempfile_in(parent_dir)
        .map_err(|e| anyhow!("Failed to create temporary WAV file: {}", e))?;

    let temp_path = temp_file.into_temp_path();

    info!(
        "Converting .{} to temporary WAV via ffmpeg: {} -> {}",
        input_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("unknown"),
        input_path.display(),
        temp_path.display()
    );

    if let Some(cb) = progress_callback {
        cb(0, "Converting audio format with FFmpeg...");
    }

    let input_str = input_path
        .to_str()
        .ok_or_else(|| anyhow!("Invalid input path (non-UTF8)"))?;
    let output_str = temp_path
        .to_str()
        .ok_or_else(|| anyhow!("Invalid temp path (non-UTF8)"))?;

    let mut command = Command::new(&ffmpeg_path);
    command
        .args([
            "-i", input_str,
            "-vn",                  // Strip video tracks
            "-acodec", "pcm_s16le", // Output PCM WAV (Symphonia handles natively)
            "-y",                   // Overwrite without prompt
            output_str,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Hide console window on Windows
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    debug!("FFmpeg conversion command: {:?}", command);

    #[allow(clippy::zombie_processes)]
    let child = command
        .spawn()
        .map_err(|e| anyhow!("Failed to spawn ffmpeg process: {}", e))?;

    let output = child
        .wait_with_output()
        .map_err(|e| anyhow!("Failed to wait for ffmpeg process: {}", e))?;

    let stderr_text = String::from_utf8_lossy(&output.stderr);
    debug!("FFmpeg stderr: {}", stderr_text);

    if !output.status.success() {
        error!(
            "FFmpeg conversion failed (exit code: {}): {}",
            output.status, stderr_text
        );
        return Err(anyhow!(
            "FFmpeg conversion failed with exit code: {}. \
             The file may be corrupted or in an unsupported format.",
            output.status
        ));
    }

    // Verify output file exists and has content
    let output_meta = std::fs::metadata(&temp_path)
        .map_err(|e| anyhow!("FFmpeg output file not found: {}", e))?;

    if output_meta.len() == 0 {
        return Err(anyhow!(
            "FFmpeg produced an empty output file. The input may contain no audio."
        ));
    }

    if let Some(cb) = progress_callback {
        cb(100, "FFmpeg conversion complete");
    }

    info!(
        "FFmpeg conversion complete: {} bytes output",
        output_meta.len()
    );

    Ok(temp_path)
}

/// Decode an audio file (MP4, M4A, WAV, etc.) to 16kHz mono samples
pub fn decode_audio_file(path: &Path) -> Result<DecodedAudio> {
    decode_audio_file_with_progress(path, None)
}

/// Decode an audio file to 16kHz mono samples with optional progress callback
pub fn decode_audio_file_with_progress(
    path: &Path,
    progress_callback: Option<ProgressCallback>,
) -> Result<DecodedAudio> {
    let mut converter: Option<WhisperConverter> = None;
    let source = decode_packets(path, progress_callback.as_ref(), |samples, source| {
        converter
            .get_or_insert_with(|| {
                WhisperConverter::new(source.sample_rate, source.expected_frames)
            })
            .push(samples, source.channels)
    })?;
    let samples = converter
        .ok_or_else(|| anyhow!("No audio samples decoded from file"))?
        .finish()?;

    info!("Converted to 16kHz mono: {} samples", samples.len());

    Ok(DecodedAudio {
        samples,
        source_sample_rate: source.sample_rate,
        source_channels: source.channels,
        duration_seconds: source.duration_seconds(),
    })
}

/// Measure the duration of a file whose metadata doesn't state it, by decoding
/// the file without keeping any audio.
pub(super) fn measure_audio_duration(path: &Path) -> Result<f64> {
    Ok(decode_packets(path, None, |_, _| Ok(()))?.duration_seconds())
}

/// Format and length of the audio a decoder produced
#[derive(Debug, Clone, Copy)]
struct SourceAudio {
    sample_rate: u32,
    channels: u16,
    /// Frame count stated by the container, if any
    expected_frames: Option<u64>,
    /// Frames decoded so far
    frames: u64,
}

impl SourceAudio {
    fn duration_seconds(&self) -> f64 {
        self.frames as f64 / self.sample_rate as f64
    }
}

/// Decode a file packet by packet, handing each packet's interleaved samples to `sink`
fn decode_packets(
    path: &Path,
    progress_callback: Option<&ProgressCallback>,
    mut sink: impl FnMut(&[f32], &SourceAudio) -> Result<()>,
) -> Result<SourceAudio> {
    info!("Decoding audio file: {}", path.display());

    // FFmpeg pre-conversion for unsupported formats (MKV, WebM, WMA).
    // If the file is in a format Symphonia can't decode, use ffmpeg to convert
    // it to a temporary WAV file first, then decode the WAV with Symphonia.
    // The _temp_wav_guard keeps the temp file alive until decoding completes,
    // then auto-deletes it when dropped (even on error/panic).
    let (_temp_wav_guard, decode_path): (Option<tempfile::TempPath>, Cow<'_, Path>) =
        if needs_ffmpeg_conversion(path) {
            info!(
                "Format requires ffmpeg pre-conversion: .{}",
                path.extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("unknown")
            );
            let temp_path = convert_to_wav_with_ffmpeg(path, progress_callback)?;
            let wav_path = temp_path.to_path_buf();
            (Some(temp_path), Cow::Owned(wav_path))
        } else {
            (None, Cow::Borrowed(path))
        };

    // Open the file (use decode_path which may be the temp WAV)
    let file = std::fs::File::open(decode_path.as_ref())
        .map_err(|e| anyhow!("Failed to open audio file '{}': {}", decode_path.display(), e))?;

    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    // Set up format hint based on file extension
    let mut hint = Hint::new();
    if let Some(ext) = decode_path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    // Probe the file format
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| anyhow!("Failed to probe audio format: {}", e))?;

    let mut format = probed.format;

    // Find the first audio track
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("No audio track found in file"))?;

    let track_id = track.id;

    // Get audio parameters
    let sample_rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| anyhow!("Unknown sample rate"))?;

    let channels = track
        .codec_params
        .channels
        .map(|c| c.count() as u16)
        .unwrap_or(1);

    debug!(
        "Audio track: {}Hz, {} channels (from metadata)",
        sample_rate, channels
    );

    // Create the decoder
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("Failed to create decoder: {}", e))?;

    let mut source = SourceAudio {
        sample_rate,
        channels,
        expected_frames: track.codec_params.n_frames,
        frames: 0,
    };

    // Decode all packets
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut last_progress = 0u32;

    loop {
        // Get the next packet
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                // End of file
                break;
            }
            Err(e) => {
                warn!("Error reading packet: {}", e);
                break;
            }
        };

        // Skip packets from other tracks
        if packet.track_id() != track_id {
            continue;
        }

        // Decode the packet
        match decoder.decode(&packet) {
            Ok(decoded) => {
                // Initialize sample buffer if needed
                if sample_buf.is_none() {
                    let spec = *decoded.spec();
                    let duration = decoded.capacity() as u64;
                    // Detect actual channel count from decoded audio (metadata may be wrong/missing)
                    let actual_channels = spec.channels.count() as u16;
                    if actual_channels != source.channels {
                        info!(
                            "Channel count corrected: metadata={} actual={} (using actual)",
                            source.channels, actual_channels
                        );
                        source.channels = actual_channels;
                    }
                    // Detect actual sample rate from decoded audio. The container can
                    // declare a different rate than the decoder produces: HE-AAC (SBR)
                    // files declare e.g. 48000 Hz, but Symphonia has no SBR support and
                    // decodes the AAC-LC core at half that rate. Trusting the container
                    // rate makes the audio play at 2x speed and halves the duration.
                    let actual_rate = spec.rate;
                    if actual_rate != source.sample_rate {
                        info!(
                            "Sample rate corrected: metadata={} actual={} (using actual)",
                            source.sample_rate, actual_rate
                        );
                        source.sample_rate = actual_rate;
                    }
                    sample_buf = Some(SampleBuffer::<f32>::new(duration, spec));
                }

                // Hand the samples on without collecting them here
                if let Some(ref mut buf) = sample_buf {
                    buf.copy_interleaved_ref(decoded);
                    source.frames += buf.samples().len() as u64 / source.channels as u64;
                    sink(buf.samples(), &source)?;
                }

                // Emit progress updates (every 10%)
                if let (Some(callback), Some(expected)) = (progress_callback, source.expected_frames) {
                    let current_progress = ((source.frames as f64 / expected as f64) * 100.0) as u32;
                    if current_progress >= last_progress + 10 && current_progress <= 100 {
                        last_progress = current_progress;
                        callback(current_progress, &format!("Decoding audio: {}%", current_progress));
                    }
                }
            }
            Err(e) => {
                warn!("Error decoding packet: {}", e);
                continue;
            }
        }
    }

    // Ensure we report 100% completion
    if let Some(callback) = progress_callback {
        callback(100, "Decoding complete");
    }

    if source.frames == 0 {
        return Err(anyhow!("No audio samples decoded from file"));
    }

    info!(
        "Decoded {} frames ({:.2}s) at {}Hz, {} channels",
        source.frames,
        source.duration_seconds(),
        source.sample_rate,
        source.channels
    );

    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Convert a whole buffer the way the decoder does, `packet` samples at a time.
    /// `limits` shrinks (chunk_samples, large_file_threshold) to exercise large-file mode.
    fn convert(
        samples: &[f32],
        rate: u32,
        channels: u16,
        packet: usize,
        limits: Option<(usize, usize)>,
    ) -> Vec<f32> {
        let mut converter = WhisperConverter::new(rate, None);
        if let Some((chunk_samples, large_file_threshold)) = limits {
            converter.chunk_samples = chunk_samples;
            converter.large_file_threshold = large_file_threshold;
        }
        for packet in samples.chunks(packet) {
            converter.push(packet, channels).unwrap();
        }
        converter.finish().unwrap()
    }

    fn sine(frequency: f32, rate: u32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|i| {
                (2.0 * std::f32::consts::PI * frequency * i as f32 / rate as f32).sin() * 0.5
            })
            .collect()
    }

    fn he_aac_fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/he_aac_48k_5s.m4a")
    }

    #[test]
    fn test_decode_he_aac_uses_decoded_rate_not_container_rate() {
        // HE-AAC (SBR) fixture: the container declares 48 kHz stereo, but
        // Symphonia has no SBR support and decodes only the AAC-LC core at
        // 24 kHz. Trusting the container rate halves the duration and makes
        // the audio play at 2x speed, which truncated long imported
        // recordings to half their length.
        let decoded = decode_audio_file(&he_aac_fixture()).expect("failed to decode HE-AAC fixture");

        assert_eq!(
            decoded.source_sample_rate, 24000,
            "sample rate must come from the decoder output, not container metadata"
        );
        assert!(
            (decoded.duration_seconds - 5.16).abs() < 0.5,
            "duration must be ~5s (was reported as ~2.6s before the fix), got {:.2}s",
            decoded.duration_seconds
        );

        // The 16 kHz conversion must preserve the real duration as well.
        let duration_16k = decoded.samples.len() as f64 / 16000.0;
        assert!(
            (duration_16k - 5.16).abs() < 0.5,
            "whisper-format duration must be ~5s, got {:.2}s",
            duration_16k
        );
    }

    #[test]
    fn streaming_decode_matches_collecting_the_whole_file_first() {
        let mut collected = Vec::new();
        let source = decode_packets(&he_aac_fixture(), None, |samples, _| {
            collected.extend_from_slice(samples);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            collected.len() as u64,
            source.frames * source.channels as u64
        );

        let mono = if source.channels > 1 {
            audio_to_mono(&collected, source.channels)
        } else {
            collected
        };
        let peak = mono.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01 && peak <= 1.0, "unexpected fixture peak {peak}");
        let expected: Vec<f32> = resample(&mono, source.sample_rate, WHISPER_SAMPLE_RATE)
            .unwrap()
            .into_iter()
            .map(|sample| sample.clamp(-1.0, 1.0))
            .collect();

        let decoded = decode_audio_file(&he_aac_fixture()).unwrap();
        assert_eq!(decoded.samples, expected);
        assert_eq!(decoded.source_channels, source.channels);
        assert_eq!(decoded.duration_seconds, source.duration_seconds());
        assert_eq!(
            measure_audio_duration(&he_aac_fixture()).unwrap(),
            decoded.duration_seconds
        );
    }

    #[test]
    fn test_convert_mono_16k_is_unchanged() {
        assert_eq!(
            convert(&[0.1, 0.2, 0.3], 16000, 1, 2, None),
            vec![0.1, 0.2, 0.3]
        );
    }

    #[test]
    fn test_convert_stereo_to_mono() {
        let result = convert(&[0.2, 0.4, 0.6, 0.8], 16000, 2, 2, None);
        assert_eq!(result.len(), 2); // Should be mono now
        // Average of (0.2, 0.4) = 0.3 and (0.6, 0.8) = 0.7
        assert!((result[0] - 0.3).abs() < 0.001);
        assert!((result[1] - 0.7).abs() < 0.001);
    }

    #[test]
    fn test_convert_resamples_48k_to_16k() {
        // 0.1 seconds at 48kHz: 4800 / 3 = ~1600 samples
        let result = convert(&[0.5; 4800], 48000, 1, 1024, None);
        assert!(
            result.len() > 1000 && result.len() < 2000,
            "Expected ~1600 samples, got {}",
            result.len()
        );
    }

    #[test]
    fn test_convert_empty_input() {
        assert!(convert(&[], 48000, 1, 1024, None).is_empty());
    }

    #[test]
    fn large_files_hold_only_unresampled_source_audio() {
        let mut converter = WhisperConverter::new(48000, None);
        converter.chunk_samples = 9600;
        converter.large_file_threshold = 24000;
        let packet = vec![0.25; 1024];
        let mut largest = 0;
        for _ in 0..94 {
            converter.push(&packet, 1).unwrap();
            largest = largest.max(converter.pending.len());
        }
        assert!(
            largest <= 24000,
            "held {largest} source samples after a push, above the 24000 limit"
        );
        // 94 * 1024 samples at 48kHz
        let length = converter.finish().unwrap().len() as f64;
        assert!((length - 96256.0 / 3.0).abs() < 2000.0, "got {length} samples");
    }

    #[test]
    fn large_file_output_does_not_depend_on_packet_size() {
        let input = sine(300.0, 48000, 60000);
        let limits = Some((9600, 24000));
        let one_push = convert(&input, 48000, 1, input.len(), limits);
        assert_eq!(convert(&input, 48000, 1, 1024, limits), one_push);
        assert_eq!(convert(&input, 48000, 1, 4801, limits), one_push);
    }

    #[test]
    fn test_large_file_mode_preserves_length_and_signal() {
        // Chunk boundaries fall every second here, so they are crossed several times
        let input = sine(300.0, 48000, 5 * 48000);
        let chunked = convert(&input, 48000, 1, 1024, Some((48000, 96000)));
        let single_pass = convert(&input, 48000, 1, 1024, None);

        let len_diff = (single_pass.len() as i64 - chunked.len() as i64).unsigned_abs();
        assert!(
            len_diff < 1000,
            "Length mismatch: single_pass={}, chunked={}",
            single_pass.len(),
            chunked.len()
        );
        let rms = |samples: &[f32]| {
            (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
        };
        assert!(
            (rms(&single_pass) - rms(&chunked)).abs() < 0.03,
            "RMS mismatch: single_pass={}, chunked={}",
            rms(&single_pass),
            rms(&chunked)
        );
        assert!(chunked.iter().all(|s| (-1.0..=1.0).contains(s)));
    }

    #[test]
    fn test_cross_fade_blends_overlap_and_keeps_the_rest() {
        let mut output = vec![1.0; 6];
        append_with_cross_fade(&mut output, &[0.0; 6], 4);
        assert_eq!(output, vec![1.0, 1.0, 1.0, 0.75, 0.5, 0.25, 0.0, 0.0]);

        let mut output = Vec::new();
        append_with_cross_fade(&mut output, &[0.5; 3], 4);
        assert_eq!(output, vec![0.5; 3]);

        // A tail shorter than the overlap was already covered by the previous chunk
        let mut output = vec![1.0; 6];
        append_with_cross_fade(&mut output, &[1.0; 2], 4);
        assert_eq!(output, vec![1.0; 6]);
    }

    #[test]
    fn test_normalize_already_in_range() {
        let samples = [0.5, -0.5, 0.0, 0.9, -0.9];
        assert_eq!(convert(&samples, 16000, 1, 2, None), samples);
    }

    #[test]
    fn test_normalize_scales_the_whole_file_by_its_peak() {
        // The peak (2.0) arrives after the first packet but scales it too
        let result = convert(&[0.5, -0.5, 2.0, -1.5], 16000, 1, 2, None);
        assert_eq!(result, vec![0.25, -0.25, 1.0, -0.75]);
    }

    #[test]
    fn test_normalize_replaces_non_finite_samples() {
        let result = convert(
            &[0.5, f32::NAN, 0.3, f32::INFINITY, -0.3],
            16000,
            1,
            2,
            None,
        );
        assert_eq!(result, vec![0.5, 0.0, 0.3, 0.0, -0.3]);
    }

    #[test]
    fn test_needs_ffmpeg_conversion() {
        assert!(needs_ffmpeg_conversion(Path::new("video.mkv")));
        assert!(needs_ffmpeg_conversion(Path::new("audio.webm")));
        assert!(needs_ffmpeg_conversion(Path::new("audio.wma")));
        assert!(needs_ffmpeg_conversion(Path::new("voice-note.ogg")));
        // Case insensitive
        assert!(needs_ffmpeg_conversion(Path::new("meeting.MKV")));
        assert!(needs_ffmpeg_conversion(Path::new("audio.WMA")));
        assert!(needs_ffmpeg_conversion(Path::new("audio.WebM")));
        assert!(needs_ffmpeg_conversion(Path::new("note.OGG")));
        // Symphonia-native formats should NOT need ffmpeg
        assert!(!needs_ffmpeg_conversion(Path::new("audio.mp4")));
        assert!(!needs_ffmpeg_conversion(Path::new("audio.wav")));
        assert!(!needs_ffmpeg_conversion(Path::new("audio.mp3")));
        assert!(!needs_ffmpeg_conversion(Path::new("audio.flac")));
        assert!(!needs_ffmpeg_conversion(Path::new("audio.aac")));
        assert!(!needs_ffmpeg_conversion(Path::new("audio.m4a")));
        // No extension
        assert!(!needs_ffmpeg_conversion(Path::new("noext")));
    }
}

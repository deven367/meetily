use anyhow::{anyhow, Context, Result};
use silero_rs::{VadConfig, VadSession, VadTransition};
use log::{debug, info, warn};
use std::collections::VecDeque;
use std::time::Duration;

/// Silero VAD only operates at 16kHz; input is resampled to this rate, and every
/// sample count and timestamp inside this module is expressed in it.
const VAD_SAMPLE_RATE: u32 = 16000;

/// Longest segment the live processor holds open (#756). Speech that never pauses
/// long enough for the VAD to end it is cut at this length (after a pause in
/// progress, at most the redemption time later), so a transcript still appears about
/// every 20 s. That stays inside Whisper's 30 s window and under the
/// batch paths' 25 s split, the range every engine here handles well.
const MAX_LIVE_SEGMENT_SAMPLES: usize = 20 * VAD_SAMPLE_RATE as usize;
/// A forced cut goes in the quietest 30 ms frame of the last tenth of the limit, so a
/// cut segment is 18-20 s long and is less likely to split a word.
const CUT_SEARCH_SAMPLES: usize = MAX_LIVE_SEGMENT_SAMPLES / 10;
/// After a failed session rebuild, chunks (30 ms each, ~5 s) to skip before trying
/// again, so a failure costs one model load per 5 s rather than one per chunk.
const SESSION_RETRY_CHUNKS: usize = 5_000 / 30;

/// Represents a complete speech segment detected by VAD
#[derive(Debug, Clone)]
pub struct SpeechSegment {
    pub samples: Vec<f32>,
    pub start_timestamp_ms: f64,
    pub end_timestamp_ms: f64,
    pub confidence: f32,
}

/// Processes audio in 30ms chunks but returns complete speech segments
pub struct ContinuousVadProcessor {
    config: VadConfig,
    session: VadSession,
    /// The session ended with a flush; the next chunk needs a new one.
    session_ended: bool,
    /// Set once building that new session has failed: chunks left before the retry.
    session_retry_wait: Option<usize>,
    /// Samples consumed by ended sessions. Sessions count from zero, so this
    /// turns their timestamps into positions on the continuous timeline.
    timeline_offset_samples: usize,
    chunk_size: usize,
    sample_rate: u32,
    buffer: Vec<f32>,
    speech_segments: VecDeque<SpeechSegment>,
    in_speech: bool,
    processed_samples: usize,
    speech_start_sample: usize,
    /// Start of the open speech not emitted yet: `speech_start_sample` until a cut.
    segment_start_sample: usize,
    /// Cut open speech at `MAX_LIVE_SEGMENT_SAMPLES` (the live path). The batch helpers
    /// turn this off; they split long segments themselves.
    cut_long_speech: bool,
    last_logged_state: bool,
}

impl ContinuousVadProcessor {
    pub fn new(input_sample_rate: u32, redemption_time_ms: u32) -> Result<Self> {
        crate::ensure_onnx_runtime_available()?;

        // Use STRICT settings to prevent silence from reaching Whisper
        let mut config = VadConfig::default();
        config.sample_rate = VAD_SAMPLE_RATE as usize;

        // CONTINUOUS SPEECH FIX: Tuned for capturing complete 5+ second utterances
        // Previous: 0.55/0.40 with 400ms redemption was fragmenting speech into 40ms segments
        // New: More lenient thresholds + longer redemption for continuous speech
        config.positive_speech_threshold = 0.50;  // Silero default - good for continuous speech
        config.negative_speech_threshold = 0.35;  // Silero default - allows natural pauses

        // Use the caller's redemption time without additional capping. The batch
        // paths (`import.rs`, `retranscription.rs`) pass 2000ms to bridge natural
        // pauses; the live path (`pipeline.rs`) passes 500ms to reduce pause-induced
        // latency. Speech that never pauses that long is cut at
        // `MAX_LIVE_SEGMENT_SAMPLES` instead (#756).
        config.redemption_time = Duration::from_millis(redemption_time_ms as u64);
        config.pre_speech_pad = Duration::from_millis(300);   // Pre-speech padding for context
        config.post_speech_pad = Duration::from_millis(400);  // Increased: more context at end

        // CRITICAL FIX: Increased min_speech_time to prevent tiny 40ms fragments
        // Previous: 100ms allowed too-short segments that Whisper rejects
        // New: 250ms ensures segments are substantial enough for Whisper (>100ms requirement)
        config.min_speech_time = Duration::from_millis(250);  // Prevent tiny fragments

        debug!("Creating VAD session with: sample_rate={}Hz, redemption={}ms, min_speech={}ms, input_rate={}Hz",
               VAD_SAMPLE_RATE, redemption_time_ms, 250, input_sample_rate);

        let session = VadSession::new(config)
            .map_err(|e| anyhow!("Failed to create VAD session: {:?}", e))?;

        // VAD uses 30ms chunks at 16kHz (480 samples)
        let vad_chunk_size = (VAD_SAMPLE_RATE as f32 * 0.03) as usize; // 480 samples

        info!("VAD processor created: input={}Hz, vad={}Hz, chunk_size={} samples",
              input_sample_rate, VAD_SAMPLE_RATE, vad_chunk_size);

        Ok(Self {
            config,
            session,
            session_ended: false,
            session_retry_wait: None,
            timeline_offset_samples: 0,
            chunk_size: vad_chunk_size,
            sample_rate: input_sample_rate, // Store input rate for resampling ratio in resample_to_16k()
            buffer: Vec::with_capacity(vad_chunk_size * 2),
            speech_segments: VecDeque::new(),
            in_speech: false,
            processed_samples: 0,
            speech_start_sample: 0,
            segment_start_sample: 0,
            cut_long_speech: true,
            last_logged_state: false,
        })
    }

    /// Process incoming audio samples and return any complete speech segments
    /// Handles resampling from input sample rate to 16kHz for VAD processing
    pub fn process_audio(&mut self, samples: &[f32]) -> Result<Vec<SpeechSegment>> {
        // Resample to 16kHz if needed
        let resampled_audio = if self.sample_rate == 16000 {
            samples.to_vec()
        } else {
            self.resample_to_16k(samples)?
        };

        self.buffer.extend_from_slice(&resampled_audio);

        // Process complete 30ms chunks (480 samples at 16kHz)
        while self.buffer.len() >= self.chunk_size {
            let chunk: Vec<f32> = self.buffer.drain(..self.chunk_size).collect();
            // On an error the segments completed so far stay queued for the next call
            self.process_chunk(&chunk)?;
        }

        Ok(self.speech_segments.drain(..).collect())
    }

    /// Improved resampling from input sample rate to 16kHz with anti-aliasing
    /// Uses linear interpolation and basic low-pass filtering for better quality
    fn resample_to_16k(&self, samples: &[f32]) -> Result<Vec<f32>> {
        if self.sample_rate == 16000 {
            return Ok(samples.to_vec());
        }

        // Calculate downsampling ratio
        let ratio = self.sample_rate as f64 / 16000.0;
        let output_len = (samples.len() as f64 / ratio) as usize;
        let mut resampled = Vec::with_capacity(output_len);

        // Apply simple low-pass filter before downsampling to reduce aliasing
        let cutoff_freq = 0.4; // Normalized frequency (0.4 * Nyquist)
        let mut filtered_samples = Vec::with_capacity(samples.len());
        
        // Simple moving average filter (basic low-pass)
        let filter_size = (self.sample_rate as f64 / (cutoff_freq * self.sample_rate as f64)) as usize;
        let filter_size = std::cmp::max(1, std::cmp::min(filter_size, 5)); // Limit filter size
        
        for i in 0..samples.len() {
            let start = if i >= filter_size { i - filter_size } else { 0 };
            let end = std::cmp::min(i + filter_size + 1, samples.len());
            let sum: f32 = samples[start..end].iter().sum();
            filtered_samples.push(sum / (end - start) as f32);
        }

        // Linear interpolation downsampling
        for i in 0..output_len {
            let source_pos = i as f64 * ratio;
            let source_index = source_pos as usize;
            let fraction = source_pos - source_index as f64;
            
            if source_index + 1 < filtered_samples.len() {
                // Linear interpolation
                let sample1 = filtered_samples[source_index];
                let sample2 = filtered_samples[source_index + 1];
                let interpolated = sample1 + (sample2 - sample1) * fraction as f32;
                resampled.push(interpolated);
            } else if source_index < filtered_samples.len() {
                resampled.push(filtered_samples[source_index]);
            }
        }

        Ok(resampled)
    }

    /// Close any speech in progress and return the final speech segments.
    ///
    /// This ends the VAD session. Audio processed afterwards starts a new one that
    /// shares no speech, padding, or model state with the audio before the flush;
    /// its timestamps continue on the same timeline.
    pub fn flush(&mut self) -> Result<Vec<SpeechSegment>> {
        let consumed_samples = self.processed_samples + self.buffer.len();
        // Taken before the flush: a session rebuilt while flushing moves its skipped
        // samples into the offset itself, and adding them again would shift every
        // later timestamp.
        let timeline_end = self.timeline_offset_samples + consumed_samples;
        let segments = self.flush_session();
        if consumed_samples > 0 {
            self.session_ended = true;
            self.timeline_offset_samples = timeline_end;
            self.buffer.clear();
            self.in_speech = false;
            self.processed_samples = 0;
            self.speech_start_sample = 0;
            self.segment_start_sample = 0;
            self.last_logged_state = false;
        }
        segments
    }

    fn timeline_offset_ms(&self) -> f64 {
        self.timeline_offset_samples as f64 / VAD_SAMPLE_RATE as f64 * 1000.0
    }

    /// A session sample position on the recording timeline. Exact for whole
    /// milliseconds, so it agrees with Silero's millisecond timestamps.
    fn timeline_ms(&self, sample: usize) -> f64 {
        self.timeline_offset_ms() + sample as f64 * 1000.0 / VAD_SAMPLE_RATE as f64
    }

    /// The open speech not emitted yet, `[segment_start_sample, end_sample)`, read from
    /// the Silero session, which holds the whole utterance until it ends.
    fn open_speech(&self, end_sample: usize) -> Result<&[f32]> {
        let held = self.session.get_current_speech();
        held.get(
            self.segment_start_sample - self.speech_start_sample
                ..end_sample.saturating_sub(self.speech_start_sample),
        )
        .filter(|samples| !samples.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "VAD invariant violated: open speech [{}, {}) is empty or outside the {} samples Silero holds from {}",
                self.segment_start_sample,
                end_sample,
                held.len(),
                self.speech_start_sample
            )
        })
    }

    /// Queue the open speech up to `end_sample` as a segment; the next one starts there.
    fn emit_open_speech(&mut self, end_sample: usize, confidence: f32) -> Result<()> {
        let samples = self.open_speech(end_sample)?.to_vec();
        let segment = SpeechSegment {
            samples,
            start_timestamp_ms: self.timeline_ms(self.segment_start_sample),
            end_timestamp_ms: self.timeline_ms(end_sample),
            confidence,
        };
        debug!("VAD: emitting open speech - start={}ms, end={}ms, samples={}",
               segment.start_timestamp_ms, segment.end_timestamp_ms, segment.samples.len());
        self.speech_segments.push_back(segment);
        self.segment_start_sample = end_sample;
        Ok(())
    }

    /// Emit open speech that reached the limit, up to its quietest recent frame; the
    /// rest starts the next segment. The Silero session keeps running, so no model is
    /// reloaded and the speech that continues is neither dropped nor detected again.
    // ponytail: Silero still holds the whole utterance (64 KB/s, ~230 MB per hour
    // without a 500 ms pause) until it ends. Its `take_until` would trim it, but then
    // panics at the next SpeechEnd (its state keeps the old start); bounding that needs
    // a silero fix or a session rollover, which costs a model reload.
    fn cut_open_speech(&mut self) -> Result<()> {
        let open = self.open_speech(self.processed_samples)?;
        let search = &open[open.len().saturating_sub(CUT_SEARCH_SAMPLES)..];
        // Frame energies from the end, the newest first, so a tie keeps the latest.
        let quietest = search
            .rchunks_exact(self.chunk_size)
            .map(|frame| frame.iter().map(|sample| sample * sample).sum::<f32>())
            .enumerate()
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(0, |(frame, _)| frame);
        let cut = open.len() - quietest * self.chunk_size - self.chunk_size / 2;
        self.emit_open_speech(self.segment_start_sample + cut, 0.9)
    }

    fn flush_session(&mut self) -> Result<Vec<SpeechSegment>> {
        debug!("VAD flush: in_speech={}, buffer_len={}, speech_segments_queued={}",
              self.in_speech, self.buffer.len(), self.speech_segments.len());

        let mut completed_segments = Vec::new();
        // Preserve the real post-resampling endpoint before padding the final VAD frame.
        let real_end_sample = self.processed_samples + self.buffer.len();

        // Process any remaining buffered audio
        if !self.buffer.is_empty() {
            let remaining = self.buffer.clone();
            self.buffer.clear();

            // Pad to chunk size if needed
            let mut padded_chunk = remaining;
            if padded_chunk.len() < self.chunk_size {
                padded_chunk.resize(self.chunk_size, 0.0);
            }

            self.process_chunk(&padded_chunk)?;
        }

        // Force end any ongoing speech (0.8: estimated confidence for a forced end)
        if self.in_speech {
            self.emit_open_speech(real_end_sample, 0.8)?;
            self.in_speech = false;
        }

        // Extract all remaining segments
        while let Some(segment) = self.speech_segments.pop_front() {
            completed_segments.push(segment);
        }

        Ok(completed_segments)
    }

    fn process_chunk(&mut self, chunk: &[f32]) -> Result<()> {
        // Created here rather than in flush(), so stopping never loads a model
        // that will not be used.
        // Until one is built, chunks are skipped but still counted on the timeline; the
        // recording does not go through here.
        if self.session_ended {
            if let Some(wait) = self.session_retry_wait.filter(|wait| *wait > 0) {
                self.session_retry_wait = Some(wait - 1);
                self.processed_samples += chunk.len();
                return Ok(());
            }
            match VadSession::new(self.config) {
                Ok(session) => {
                    if self.session_retry_wait.take().is_some() {
                        info!("VAD session created after an earlier failure; live transcription resumed");
                    }
                    self.session = session;
                    self.session_ended = false;
                    self.timeline_offset_samples += self.processed_samples;
                    self.processed_samples = 0;
                }
                Err(e) => {
                    if self.session_retry_wait.is_none() {
                        warn!("Failed to create VAD session, live transcription paused; retrying every 5s: {:?}", e);
                    }
                    self.session_retry_wait = Some(SESSION_RETRY_CHUNKS);
                    self.processed_samples += chunk.len();
                    return Err(anyhow!("Failed to create VAD session: {:?}", e));
                }
            }
        }

        // Before this chunk would take the open speech past the limit; checked here so
        // the cut only ever sees audio already processed, never the flush's padding.
        // Not during a pause: the cut would land in it and leave the silence after it
        // as a segment of its own. The pause either ends the speech or is over within
        // the redemption time, and the cut then lands inside it.
        if self.cut_long_speech
            && self.in_speech
            && (self.processed_samples + chunk.len()).saturating_sub(self.segment_start_sample)
                > MAX_LIVE_SEGMENT_SAMPLES
            && self.session.current_silence_samples() == 0
        {
            // A failed cut must not keep this chunk from the VAD: every later chunk would
            // fail the same way and the utterance could never end.
            // ponytail: gives up cutting for the rest of the recording after one failure.
            if let Err(e) = self.cut_open_speech() {
                warn!("VAD could not cut long speech; segments stay open until a pause: {}", e);
                self.cut_long_speech = false;
            }
        }

        let transitions = self.session.process(chunk).context("VAD processing failed")?;


        // Handle VAD transitions
        for transition in transitions {
            match transition {
                VadTransition::SpeechStart { timestamp_ms } => {
                    // Only log if state changed
                    if !self.last_logged_state {
                        debug!("VAD: Speech started at {}ms", timestamp_ms);
                        self.last_logged_state = true;
                    }
                    self.in_speech = true;
                    // `timestamp_ms` is ALREADY session-absolute: silero computes it as
                    // `processed_duration() - pre_speech_pad`, where `processed_duration()`
                    // is every sample the network has seen this session. Adding our own
                    // session-absolute `processed_samples` to it double-counted the
                    // position, producing a start timestamp of roughly 2x the true one.
                    //
                    // The only reader is the end-of-recording flush below, so the bug
                    // surfaced once per recording, on the final segment — which landed at
                    // ~2x the file duration and sorted to the end of the transcript.
                    self.speech_start_sample = timestamp_ms * VAD_SAMPLE_RATE as usize / 1000;
                    self.segment_start_sample = self.speech_start_sample;
                }
                VadTransition::SpeechEnd { start_timestamp_ms, end_timestamp_ms, mut samples } => {
                    // Only log if we were previously in speech state
                    if self.last_logged_state {
                        debug!("VAD: Speech ended at {}ms (duration: {}ms)", end_timestamp_ms, end_timestamp_ms - start_timestamp_ms);
                        self.last_logged_state = false;
                    }
                    self.in_speech = false;

                    // Forced cuts already emitted the speech before `segment_start_sample`.
                    let emitted = self
                        .segment_start_sample
                        .saturating_sub(start_timestamp_ms * VAD_SAMPLE_RATE as usize / 1000);
                    samples.drain(..emitted.min(samples.len()));

                    if !samples.is_empty() {
                        let segment = SpeechSegment {
                            samples,
                            start_timestamp_ms: self.timeline_ms(self.segment_start_sample),
                            end_timestamp_ms: self.timeline_offset_ms() + end_timestamp_ms as f64,
                            confidence: 0.9, // VAD confidence
                        };

                        self.speech_segments.push_back(segment);

                    }
                }
            }
        }

        self.processed_samples += chunk.len();
        Ok(())
    }
}

/// Legacy function for backward compatibility - now uses the optimized approach
pub fn extract_speech_16k(samples_mono_16k: &[f32]) -> Result<Vec<f32>> {
    let mut processor = ContinuousVadProcessor::new(16000, 400)?;
    processor.cut_long_speech = false;

    // Process all audio
    let mut all_segments = processor.process_audio(samples_mono_16k)?;
    let final_segments = processor.flush()?;
    all_segments.extend(final_segments);

    // Concatenate all speech segments
    let mut result = Vec::new();
    let num_segments = all_segments.len();
    for segment in &all_segments {
        result.extend_from_slice(&segment.samples);
    }

    // Apply balanced energy filtering for very short segments
    if result.len() < 1600 { // Less than 100ms at 16kHz
        let input_energy: f32 = samples_mono_16k.iter().map(|&x| x * x).sum::<f32>() / samples_mono_16k.len() as f32;
        let rms = input_energy.sqrt();
        let peak = samples_mono_16k.iter().map(|&x| x.abs()).fold(0.0f32, f32::max);

        // BALANCED FIX: Lowered thresholds to preserve quiet speech while still filtering silence
        // Previous aggressive values (0.08/0.15) were discarding valid quiet speech
        // New values (0.03/0.08) are more balanced - catch quiet speech, reject pure silence
        if rms < 0.2 || peak < 0.20 {
            info!("-----VAD detected silence/noise (RMS: {:.6}, Peak: {:.6}), skipping to prevent hallucinations-----", rms, peak);
            return Ok(Vec::new());
        } else {
            info!("VAD detected speech with sufficient energy (RMS: {:.6}, Peak: {:.6})", rms, peak);
            return Ok(samples_mono_16k.to_vec());
        }
    }

    debug!("VAD: Processed {} samples, extracted {} speech samples from {} segments",
           samples_mono_16k.len(), result.len(), num_segments);

    Ok(result)
}

/// Simple convenience function to get speech chunks from audio
/// Uses the optimized ContinuousVadProcessor with configurable redemption time
pub fn get_speech_chunks(samples_mono_16k: &[f32], redemption_time_ms: u32) -> Result<Vec<SpeechSegment>> {
    get_speech_chunks_with_progress(samples_mono_16k, redemption_time_ms, |_, _| true)
}

/// Get speech chunks with progress callback and cancellation support
/// The callback receives (progress_percent, segments_found) and returns false to cancel
pub fn get_speech_chunks_with_progress<F>(
    samples_mono_16k: &[f32],
    redemption_time_ms: u32,
    mut progress_callback: F,
) -> Result<Vec<SpeechSegment>>
where
    F: FnMut(u32, usize) -> bool,
{
    let mut processor = ContinuousVadProcessor::new(16000, redemption_time_ms)?;
    processor.cut_long_speech = false;

    let total_samples = samples_mono_16k.len();

    // For large files (>1 minute at 16kHz = 960,000 samples), process in chunks with progress logging
    const LARGE_FILE_THRESHOLD: usize = 960_000;
    const CHUNK_SIZE: usize = 160_000; // 10 seconds at 16kHz

    let mut all_segments = Vec::new();

    if total_samples > LARGE_FILE_THRESHOLD {
        info!("VAD: Processing large file ({} samples = {:.1}s), will log progress...",
              total_samples, total_samples as f64 / 16000.0);

        let mut processed = 0;
        let mut last_progress = 0u32;
        let mut chunk_count = 0;
        let total_chunks = (total_samples + CHUNK_SIZE - 1) / CHUNK_SIZE;

        for chunk in samples_mono_16k.chunks(CHUNK_SIZE) {
            chunk_count += 1;

            let start_time = std::time::Instant::now();
            let segments = processor.process_audio(chunk)?;
            let elapsed = start_time.elapsed();

            // Debug log for chunk processing details
            debug!("VAD: Chunk {}/{} processed in {:?}, found {} segments",
                  chunk_count, total_chunks, elapsed, segments.len());

            // Warn if chunk processing took too long (>1 second)
            if elapsed.as_secs() > 1 {
                warn!("VAD: Chunk {} took {:?} - possible performance issue", chunk_count, elapsed);
            }

            all_segments.extend(segments);

            processed += chunk.len();
            let progress = ((processed * 100) / total_samples) as u32;

            // Call progress callback every 5%
            if progress >= last_progress + 5 {
                debug!("VAD: Progress {}% ({} segments found so far)", progress, all_segments.len());

                // Check for cancellation
                if !progress_callback(progress, all_segments.len()) {
                    info!("VAD: Cancelled by callback at {}%", progress);
                    return Err(anyhow!("VAD processing cancelled"));
                }

                last_progress = progress;
            }
        }

        let final_segments = processor.flush()?;
        all_segments.extend(final_segments);

        info!("VAD: Complete! Found {} speech segments", all_segments.len());
    } else {
        // Small file - process all at once
        all_segments = processor.process_audio(samples_mono_16k)?;
        let final_segments = processor.flush()?;
        all_segments.extend(final_segments);
    }

    Ok(all_segments)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Generate synthetic speech-like audio with alternating speech/silence
    fn generate_test_audio_with_speech(duration_seconds: f32, sample_rate: u32) -> Vec<f32> {
        let total_samples = (duration_seconds * sample_rate as f32) as usize;
        let mut samples = vec![0.0f32; total_samples];

        // Create speech-like patterns: bursts of sine waves with varying amplitude
        // Speech every 10 seconds for 5 seconds
        let speech_interval = 10.0; // seconds between speech starts
        let speech_duration = 5.0;  // seconds of speech

        for i in 0..total_samples {
            let time = i as f32 / sample_rate as f32;
            let cycle_time = time % speech_interval;

            // Speech occurs in the first `speech_duration` seconds of each cycle
            if cycle_time < speech_duration {
                // Generate speech-like signal: multiple frequencies with amplitude modulation
                let freq1 = 200.0 + (time * 50.0).sin() * 100.0; // Varying fundamental
                let freq2 = freq1 * 2.0; // Harmonic
                let freq3 = freq1 * 3.0; // Another harmonic

                let amplitude = 0.3 + 0.1 * (time * 5.0).sin(); // Amplitude modulation
                samples[i] = amplitude * (
                    0.5 * (2.0 * std::f32::consts::PI * freq1 * time).sin() +
                    0.3 * (2.0 * std::f32::consts::PI * freq2 * time).sin() +
                    0.2 * (2.0 * std::f32::consts::PI * freq3 * time).sin()
                );
            }
            // else: silence (already 0.0)
        }

        samples
    }

    #[test]
    fn test_vad_chunked_vs_single_processing() {
        // Generate 60 seconds of audio with speech patterns at 16kHz
        let audio = generate_test_audio_with_speech(60.0, 16000);
        println!("Generated {} samples ({:.1}s)", audio.len(), audio.len() as f32 / 16000.0);

        // Process all at once (like small files)
        let segments_single = get_speech_chunks(&audio, 2000).expect("Single processing failed");
        println!("Single processing found {} segments", segments_single.len());

        // Process in chunks (like large files)
        let segments_chunked = get_speech_chunks_with_progress(&audio, 2000, |progress, segments| {
            println!("Chunked progress: {}%, {} segments", progress, segments);
            true // Don't cancel
        }).expect("Chunked processing failed");
        println!("Chunked processing found {} segments", segments_chunked.len());

        // Both should find the same number of segments (approximately)
        // Allow some variance due to chunk boundary effects
        let diff = (segments_single.len() as i32 - segments_chunked.len() as i32).abs();
        assert!(diff <= 1,
            "Chunked and single processing found different segment counts: {} vs {} (diff: {})",
            segments_single.len(), segments_chunked.len(), diff);
    }

    #[test]
    fn test_vad_large_file_progress() {
        // Generate 120 seconds (2 minutes) of audio - triggers large file threshold
        let audio = generate_test_audio_with_speech(120.0, 16000);
        let total_samples = audio.len();
        println!("Generated {} samples ({:.1}s)", total_samples, total_samples as f32 / 16000.0);

        // This should trigger the large file path (>960,000 samples)
        assert!(total_samples > 960_000, "Audio should be large enough to trigger chunked processing");

        let mut progress_updates = Vec::new();
        let segments = get_speech_chunks_with_progress(&audio, 2000, |progress, segments| {
            progress_updates.push((progress, segments));
            true // Don't cancel
        }).expect("Processing failed");

        println!("Found {} segments with {} progress updates", segments.len(), progress_updates.len());

        // The synthetic signal is not real speech, so Silero may merge it into
        // one long segment. This test is specifically for the large-file path:
        // it must still emit speech and report monotonic progress through 100%.
        assert!(!segments.is_empty(), "Expected at least one speech segment");
        assert!(
            segments.iter().all(|segment| !segment.samples.is_empty()
                && segment.end_timestamp_ms > segment.start_timestamp_ms),
            "Expected all speech segments to contain audio with positive duration"
        );

        // Should have received progress updates
        assert!(!progress_updates.is_empty(), "Expected progress updates for large file");
        assert_eq!(
            progress_updates.last().map(|(progress, _)| *progress),
            Some(100),
            "Expected progress to reach 100%"
        );
        assert!(
            progress_updates
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0),
            "Expected progress updates to increase monotonically: {:?}",
            progress_updates
        );
    }

    #[test]
    fn test_vad_cancellation() {
        let audio = generate_test_audio_with_speech(120.0, 16000);

        // Cancel at 50%
        let result = get_speech_chunks_with_progress(&audio, 2000, |progress, _| {
            progress < 50 // Cancel when reaching 50%
        });

        // Should return error due to cancellation
        assert!(result.is_err(), "Expected cancellation error");
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("cancelled"), "Error should mention cancellation: {}", err_msg);
    }

    #[test]
    fn test_vad_continuous_processor_state_across_chunks() {
        // Test that VAD state is correctly maintained across chunk boundaries
        let mut processor = ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");

        // Generate audio with a speech segment that spans a chunk boundary
        let chunk_size = 160_000; // 10 seconds
        let audio = generate_test_audio_with_speech(30.0, 16000); // 30 seconds

        // Process in 10-second chunks
        let mut all_segments = Vec::new();
        for (i, chunk) in audio.chunks(chunk_size).enumerate() {
            let segments = processor.process_audio(chunk).expect("Processing failed");
            println!("Chunk {}: processed {} samples, found {} segments", i, chunk.len(), segments.len());
            all_segments.extend(segments);
        }

        // Flush remaining
        let final_segments = processor.flush().expect("Flush failed");
        all_segments.extend(final_segments);

        println!("Total segments found: {}", all_segments.len());

        // Should find speech segments
        assert!(all_segments.len() >= 1, "Expected at least 1 speech segment");
    }

    #[test]
    fn test_vad_400ms_vs_2000ms_segmentation() {
        // Demonstrates why 2000ms redemption is needed for batch processing:
        // 400ms creates excessive fragmentation, 2000ms bridges natural pauses.
        //
        // Audio pattern: 60s with 5s speech / 5s silence cycles
        // Natural pauses within speech (sentence gaps) are 500ms-1.5s
        let audio = generate_test_audio_with_speech(60.0, 16000);

        let segments_400 = get_speech_chunks(&audio, 400).expect("400ms processing failed");
        let segments_2000 = get_speech_chunks(&audio, 2000).expect("2000ms processing failed");

        println!(
            "400ms redemption: {} segments, 2000ms redemption: {} segments",
            segments_400.len(),
            segments_2000.len()
        );

        // 2000ms should produce fewer or equal segments (bridges more pauses)
        assert!(
            segments_2000.len() <= segments_400.len(),
            "2000ms redemption ({} segments) should not produce more segments than 400ms ({} segments)",
            segments_2000.len(),
            segments_400.len()
        );

        // Verify segments have reasonable durations with 2000ms
        for (i, seg) in segments_2000.iter().enumerate() {
            let duration_ms = seg.end_timestamp_ms - seg.start_timestamp_ms;
            println!("2000ms segment {}: {:.0}ms duration", i, duration_ms);
            // Each segment should be at least 250ms (min_speech_time)
            assert!(duration_ms >= 200.0, "Segment {} too short: {:.0}ms", i, duration_ms);
        }
    }
    /// Leading silence, then speech that runs to the end of the buffer.
    ///
    /// This is the shape that matters for the flush path: an utterance that begins
    /// late in a long session and is still in progress when recording stops.
    fn generate_late_speech_audio(
        silence_seconds: f32,
        speech_seconds: f32,
        sample_rate: u32,
    ) -> Vec<f32> {
        let silence_samples = (silence_seconds * sample_rate as f32) as usize;
        let speech = generate_test_audio_with_speech(speech_seconds, sample_rate);

        let mut samples = vec![0.0f32; silence_samples];
        samples.extend_from_slice(&speech);
        samples
    }

    /// `speech_start_sample` records where the current utterance began, so it can
    /// never point past the number of samples the VAD has actually seen.
    ///
    /// It used to, because it was computed as `processed_samples + timestamp_ms` where
    /// silero's `timestamp_ms` is ALREADY session-absolute
    /// (`processed_duration() - pre_speech_pad`), which doubled the position. The only
    /// reader is the force-end branch in `flush()`, so in production the corruption
    /// escaped as one phantom segment per recording, timestamped past the end of the
    /// audio. The error grows with how late the utterance starts, which is why it took
    /// a long recording to surface.
    #[test]
    fn test_speech_start_sample_never_exceeds_processed_samples() {
        // 20s of silence, then 3s of speech still running when the buffer ends.
        let audio = generate_late_speech_audio(20.0, 3.0, 16000);

        let mut processor =
            ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");
        processor
            .process_audio(&audio)
            .expect("process_audio failed");

        assert!(
            processor.in_speech,
            "expected to still be mid-speech at the end of the buffer; the invariant \
             below would not be exercised otherwise"
        );

        assert!(
            processor.speech_start_sample <= processor.processed_samples,
            "speech_start_sample ({}) is past processed_samples ({}) - \
             session-absolute timestamp double-count regression. \
             In seconds: start={:.2}s vs processed={:.2}s",
            processor.speech_start_sample,
            processor.processed_samples,
            processor.speech_start_sample as f64 / VAD_SAMPLE_RATE as f64,
            processor.processed_samples as f64 / VAD_SAMPLE_RATE as f64,
        );
    }

    /// A forced segment's timestamps and samples must describe the same real audio interval.
    #[test]
    fn test_flush_segment_timestamps_stay_within_audio_duration() {
        let audio = generate_late_speech_audio(20.0, 3.0, 16000);
        let audio_duration_ms = (audio.len() as f64 / VAD_SAMPLE_RATE as f64) * 1000.0;

        assert_eq!(audio.len(), 368_000);
        assert_eq!(
            audio.len() % 480,
            320,
            "fixture must require 160 samples of terminal VAD padding"
        );

        let mut processor =
            ContinuousVadProcessor::new(16000, 2000).expect("Failed to create processor");

        let segments = processor
            .process_audio(&audio)
            .expect("process_audio failed");
        assert!(
            segments.is_empty(),
            "process_audio completed a segment, so flush() would not exercise force-end"
        );
        assert!(
            processor.in_speech,
            "expected to still be mid-speech before flush()"
        );

        let flushed = processor.flush().expect("flush failed");
        assert_eq!(
            flushed.len(),
            1,
            "force-end must emit exactly one segment"
        );

        let segment = &flushed[0];
        let start_sample = ((segment.start_timestamp_ms / 1000.0)
            * VAD_SAMPLE_RATE as f64)
            .round() as usize;

        assert!(
            segment.start_timestamp_ms <= audio_duration_ms,
            "segment starts at {:.0}ms, beyond the {:.0}ms of audio supplied",
            segment.start_timestamp_ms,
            audio_duration_ms
        );
        assert_eq!(
            segment.end_timestamp_ms, 23_000.0,
            "forced segment must end at the real audio endpoint"
        );
        assert!(
            segment.end_timestamp_ms <= audio_duration_ms,
            "segment ends at {:.0}ms, beyond the {:.0}ms of audio supplied",
            segment.end_timestamp_ms,
            audio_duration_ms
        );
        assert!(
            segment.end_timestamp_ms >= segment.start_timestamp_ms,
            "segment ends before it starts: {:.0}ms -> {:.0}ms",
            segment.start_timestamp_ms,
            segment.end_timestamp_ms
        );
        assert_eq!(
            segment.samples.as_slice(),
            &audio[start_sample..],
            "forced payload must contain the exact real audio interval named by its timestamps"
        );
        assert_eq!(segment.samples.len(), audio.len() - start_sample);

        let timestamp_sample_count = (((segment.end_timestamp_ms
            - segment.start_timestamp_ms)
            / 1000.0)
            * VAD_SAMPLE_RATE as f64)
            .round() as usize;
        assert_eq!(
            timestamp_sample_count,
            segment.samples.len(),
            "timestamp duration and payload length must describe the same sample interval"
        );

        let payload_end_ms = segment.start_timestamp_ms
            + (segment.samples.len() as f64 / VAD_SAMPLE_RATE as f64) * 1000.0;
        assert!(
            (payload_end_ms - segment.end_timestamp_ms).abs() < 0.001,
            "payload ends at {payload_end_ms:.3}ms, timestamp ends at {:.3}ms",
            segment.end_timestamp_ms
        );

        assert!(
            processor.flush().expect("second flush failed").is_empty(),
            "flush() must not emit the same forced segment twice"
        );
    }

    /// A sustained vowel. Silero keeps hearing it as speech, unlike
    /// `generate_test_audio_with_speech`, which it stops recognising after 1.6s.
    pub(in crate::audio) fn generate_sustained_vowel(duration_seconds: f32, sample_rate: u32) -> Vec<f32> {
        const FORMANTS_HZ: [f32; 3] = [300.0, 2300.0, 3000.0];
        const PITCH_HZ: f32 = 200.0;
        const VIBRATO: f32 = 0.05;
        let tau = 2.0 * std::f32::consts::PI;
        (0..(duration_seconds * sample_rate as f32).round() as usize)
            .map(|i| {
                let time = i as f32 / sample_rate as f32;
                let phase = PITCH_HZ
                    * (tau * time + VIBRATO / 5.0 * (1.0 - (tau * 5.0 * time).cos()));
                let voice: f32 = (1..30)
                    .map(|harmonic| {
                        let harmonic = harmonic as f32;
                        let gain: f32 = FORMANTS_HZ
                            .iter()
                            .map(|formant| {
                                (-((harmonic * PITCH_HZ - formant) / 150.0).powi(2) / 2.0).exp()
                            })
                            .sum();
                        (gain + 0.02) * (harmonic * phase).sin()
                    })
                    .sum();
                let loudness = 1.0 - 0.7 * (0.5 + 0.5 * (tau * 4.0 * time).cos());
                (0.15 * voice * loudness).clamp(-0.99, 0.99)
            })
            .collect()
    }

    /// Pausing flushes mid-sentence: the open segment must come out at once, and audio
    /// after the pause must not be merged with it or repeat any of it.
    #[test]
    fn flush_mid_speech_emits_segment_and_next_audio_starts_a_clean_session() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        // 100 samples past a frame boundary, so the flush has to pad its last frame
        let before = &generate_sustained_vowel(3.0, 16000)[..46_180];
        assert!(processor.process_audio(before).unwrap().is_empty());
        assert!(processor.in_speech, "fixture must pause mid-speech");

        let first = processor.flush().unwrap();
        assert_eq!(first.len(), 1);
        let first_end_ms = 46_180.0 / 16.0;
        assert_eq!(first[0].end_timestamp_ms, first_end_ms);
        assert!(!processor.in_speech);
        assert!(processor.flush().unwrap().is_empty());

        // Speech resumes immediately, so pre-speech padding would reach back across the pause
        let after = generate_sustained_vowel(3.0, 16000);
        let mut second = processor.process_audio(&after).unwrap();
        second.extend(processor.flush().unwrap());
        assert_eq!(second.len(), 1);
        assert!(
            second[0].start_timestamp_ms >= first_end_ms,
            "resumed segment starts at {}ms, before the pause at {first_end_ms}ms",
            second[0].start_timestamp_ms
        );
        assert_eq!(second[0].end_timestamp_ms, first_end_ms + 3000.0);
        let start = ((second[0].start_timestamp_ms - first_end_ms) * 16.0).round() as usize;
        assert_eq!(
            second[0].samples.as_slice(),
            &after[start..],
            "resumed segment must contain only audio from after the pause"
        );
    }

    #[test]
    fn segment_closed_by_silence_after_a_flush_stays_on_the_timeline() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        assert!(processor.process_audio(&[0.0; 32_000]).unwrap().is_empty());
        assert!(processor.flush().unwrap().is_empty());

        let mut audio = generate_sustained_vowel(3.0, 16000);
        audio.resize(6 * 16000, 0.0);
        let segments = processor.process_audio(&audio).unwrap();
        assert!(!segments.is_empty());
        assert!(segments[0].start_timestamp_ms >= 2000.0);
        assert!(segments.last().unwrap().end_timestamp_ms <= 8000.0);
    }

    /// Feed `audio` in 100 ms pieces, as the live pipeline does, and return each
    /// segment with the number of samples fed when it came out.
    fn feed_live(processor: &mut ContinuousVadProcessor, audio: &[f32]) -> Vec<(SpeechSegment, usize)> {
        let mut emitted = Vec::new();
        let mut fed = 0;
        for piece in audio.chunks(1600) {
            fed += piece.len();
            emitted.extend(processor.process_audio(piece).unwrap().into_iter().map(|segment| (segment, fed)));
        }
        emitted
    }

    /// Each segment starts where the previous one ended, its timestamps span its
    /// samples, and together they hold `audio` from the first start exactly once. No
    /// tolerance: every segment is sliced from the same buffer at whole samples.
    fn assert_tiles(segments: &[SpeechSegment], audio: &[f32]) {
        for pair in segments.windows(2) {
            assert_eq!(pair[1].start_timestamp_ms, pair[0].end_timestamp_ms, "gap or overlap");
        }
        for segment in segments {
            let duration_samples =
                ((segment.end_timestamp_ms - segment.start_timestamp_ms) * 16.0).round() as usize;
            assert!(duration_samples > 0);
            assert_eq!(duration_samples, segment.samples.len(), "timestamps and samples disagree");
        }
        let start = (segments[0].start_timestamp_ms * 16.0).round() as usize;
        let joined: Vec<f32> = segments.iter().flat_map(|segment| segment.samples.iter().copied()).collect();
        assert!(
            start + joined.len() <= audio.len() && joined[..] == audio[start..start + joined.len()],
            "segments must hold the audio from {start} exactly once ({} samples)",
            joined.len()
        );
    }

    /// While a session cannot be built, chunks are skipped without retrying each one,
    /// and the session built later keeps its speech on the recording timeline.
    #[test]
    fn failed_session_rebuild_waits_between_attempts_and_keeps_the_timeline() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        assert!(processor.process_audio(&[0.0; 16_000]).unwrap().is_empty());
        assert!(processor.flush().unwrap().is_empty());
        // As left by a failed rebuild
        processor.session_retry_wait = Some(SESSION_RETRY_CHUNKS);

        assert!(processor.process_audio(&[0.0; 48_000]).unwrap().is_empty());
        assert!(processor.session_ended, "rebuild retried before its wait was over");

        let mut audio = vec![0.0; 48_000];
        audio.extend(generate_sustained_vowel(3.0, 16000));
        let mut segments = processor.process_audio(&audio).unwrap();
        segments.extend(processor.flush().unwrap());
        assert!(processor.session_retry_wait.is_none());
        assert_eq!(segments.len(), 1);
        assert!((segments[0].end_timestamp_ms - 10_000.0).abs() < 1e-6, "{}", segments[0].end_timestamp_ms);
        let start = ((segments[0].start_timestamp_ms - 4000.0) * 16.0).round() as usize;
        assert!(segments[0].samples[..] == audio[start..], "segment is not where its timestamps say");
    }

    #[test]
    fn session_rebuilt_during_a_flush_counts_its_skipped_audio_once() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        assert!(processor.process_audio(&[0.0; 16_000]).unwrap().is_empty());
        assert!(processor.flush().unwrap().is_empty());
        // As left by a failed rebuild that is two chunks from its retry
        processor.session_retry_wait = Some(2);
        // Two skipped chunks and 100 samples that the flush pads and rebuilds on
        assert!(processor.process_audio(&[0.0; 1060]).unwrap().is_empty());
        assert!(processor.flush().unwrap().is_empty());
        assert!(processor.session_retry_wait.is_none(), "the flush did not rebuild the session");

        let mut audio = vec![0.0; 16_000];
        audio.extend(generate_sustained_vowel(3.0, 16000));
        let mut segments = processor.process_audio(&audio).unwrap();
        segments.extend(processor.flush().unwrap());
        assert_eq!(segments.len(), 1);
        let expected_end_ms = (16_000 + 1060 + 64_000) as f64 / 16.0;
        assert!((segments[0].end_timestamp_ms - expected_end_ms).abs() < 1e-6, "{}", segments[0].end_timestamp_ms);
    }

    /// #756: speech that never pauses comes out in segments of at most the limit while
    /// it is still being fed, instead of in one piece once it stops.
    #[test]
    fn uninterrupted_speech_is_cut_at_the_limit_while_it_is_fed() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        let mut audio = generate_sustained_vowel(45.0, 16000);
        // A 90 ms gap, too short to end the speech, where the first cut should go
        audio[19 * 16000..19 * 16000 + 1440].fill(0.0);
        audio.resize(47 * 16000, 0.0);
        let emitted = feed_live(&mut processor, &audio);
        assert!(processor.flush().unwrap().is_empty(), "the trailing silence must end the speech");

        let lengths: Vec<_> = emitted.iter().map(|(segment, _)| segment.samples.len()).collect();
        assert_eq!(emitted.len(), 3, "two cuts, then the end of speech: {lengths:?}");
        for (segment, fed) in &emitted {
            assert!(segment.samples.len() <= MAX_LIVE_SEGMENT_SAMPLES, "{lengths:?}");
            let end = (segment.end_timestamp_ms * 16.0).round() as usize;
            assert!(end <= *fed && fed - end <= CUT_SEARCH_SAMPLES + 1600, "came out {} samples after its end", fed - end);
        }
        for (cut, _) in &emitted[..2] {
            assert!(cut.samples.len() >= MAX_LIVE_SEGMENT_SAMPLES - CUT_SEARCH_SAMPLES, "{lengths:?}");
        }
        let segments: Vec<_> = emitted.into_iter().map(|(segment, _)| segment).collect();
        let first_cut_ms = segments[0].end_timestamp_ms;
        assert!((19_000.0..=19_090.0).contains(&first_cut_ms), "first cut at {first_cut_ms}ms, not in the gap");
        assert!(segments[2].end_timestamp_ms <= 47_000.0);
        assert_tiles(&segments, &audio);
    }

    /// Pausing after a forced cut emits only the speech since the cut, and the audio
    /// after the pause still starts a clean segment on the same timeline.
    #[test]
    fn pause_after_a_forced_cut_emits_only_the_rest() {
        let mut processor = ContinuousVadProcessor::new(16000, 500).unwrap();
        let audio = generate_sustained_vowel(25.0, 16000);
        let mut segments: Vec<_> = feed_live(&mut processor, &audio).into_iter().map(|(segment, _)| segment).collect();
        assert_eq!(segments.len(), 1, "one forced cut before the pause");
        let flushed = processor.flush().unwrap();
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0].end_timestamp_ms, 25_000.0);
        segments.extend(flushed);
        assert_tiles(&segments, &audio);

        let after = generate_sustained_vowel(3.0, 16000);
        let mut resumed = processor.process_audio(&after).unwrap();
        resumed.extend(processor.flush().unwrap());
        assert_eq!(resumed.len(), 1);
        assert!(resumed[0].start_timestamp_ms >= 25_000.0);
        assert_eq!(resumed[0].end_timestamp_ms, 28_000.0);
        let start = ((resumed[0].start_timestamp_ms - 25_000.0) * 16.0).round() as usize;
        assert!(resumed[0].samples[..] == after[start..]);
    }

    /// Import and retranscription split long segments themselves (`split_segment_at_silence`).
    #[test]
    fn batch_helpers_do_not_cut_long_speech() {
        let mut audio = generate_sustained_vowel(25.0, 16000);
        audio.resize(27 * 16000, 0.0);
        let segments = get_speech_chunks(&audio, 2000).unwrap();
        assert_eq!(segments.len(), 1);
        assert!(segments[0].samples.len() > MAX_LIVE_SEGMENT_SAMPLES);
    }
}

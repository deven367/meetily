# Meetily

[![Build and Test - macOS](https://github.com/deven367/meetily/actions/workflows/build-macos.yml/badge.svg?branch=main&event=push)](https://github.com/deven367/meetily/actions/workflows/build-macos.yml?query=branch%3Amain+event%3Apush)

Personal fork of [Zackriya-Solutions/meetily](https://github.com/Zackriya-Solutions/meetily) (based on `v0.5.1`) that adds opt-in cloud transcription (**OpenAI** and **OpenRouter**) and bug fixes. Issues are disabled here.

## Install (macOS, Apple Silicon)

Requires **macOS 14.2+**. Builds are unsigned and come from [GitHub Actions](https://github.com/deven367/meetily/actions/workflows/build-macos.yml) (manual runs only; artifacts expire after 30 days):

1. Download the `meetily-macos-aarch64-release-*` artifact from the latest manual workflow run.
2. Unzip it, open the `.dmg`, and drag **meetily** to **Applications**.
3. Allow the unsigned app on first launch via **System Settings → Privacy & Security → Open Anyway**, or run:

   ```sh
   xattr -dr com.apple.quarantine /Applications/meetily.app
   ```

> **Note:** The in-app updater no longer points at upstream, so it cannot replace this fork with an upstream release. The fork publishes no releases: update by installing a newer build the same way.

For official signed installers (Windows, macOS, Linux, without this fork's changes), see [upstream releases](https://github.com/Zackriya-Solutions/meetily/releases).

## What this fork adds

Everything below is in this fork and not in upstream `v0.5.1`. Numbers link to the upstream issue each item addresses.

### Cloud transcription (opt-in)

Local transcription (Whisper / Parakeet) stays the default. To use a cloud model instead, select **OpenAI** or **OpenRouter** in transcript settings and enter an API key. Audio only leaves your machine when a cloud provider is selected.

- Works for live recording, audio import, and retranscription of a saved meeting.
- Model lists load from the provider's API, so new models appear without an app update.
- A dropped connection or a rejected API key no longer stops or loses the recording: transient failures are retried, the audio keeps recording, and a key fixed in settings is picked up mid-recording. Retranscribe the meeting afterwards to fill in what was missed.
- Cloud transcription and all summary providers connect through rustls, which fixes TLS failures on macOS ([#932](https://github.com/Zackriya-Solutions/meetily/issues/932)).

### Recording

- Microphone and system audio stay aligned over long recordings instead of drifting apart ([#851](https://github.com/Zackriya-Solutions/meetily/issues/851)).
- Pausing mid-sentence transcribes the open speech segment right away instead of holding it until resume ([#835](https://github.com/Zackriya-Solutions/meetily/issues/835)).
- Speech that never pauses still gets a live transcript: after 20 seconds the open segment is cut at a quiet moment and transcribed, instead of waiting for the first pause ([#756](https://github.com/Zackriya-Solutions/meetily/issues/756)).
- The bars next to the recording timer show the real microphone and system level instead of an animation ([#970](https://github.com/Zackriya-Solutions/meetily/issues/970)).
- Quitting during a recording, or right after stopping one, saves the audio and the meeting entry first; on a Dock quit or logout the audio is written before transcription finishes ([#871](https://github.com/Zackriya-Solutions/meetily/issues/871)).
- A recording that cannot be saved says so: an unwritable recordings folder fails the start with an explanation, and a failed audio save shows an error instead of a silent success ([#781](https://github.com/Zackriya-Solutions/meetily/issues/781)).
- If the end of a recording could not be transcribed, the stop says so and points to retranscription instead of looking clean ([#775](https://github.com/Zackriya-Solutions/meetily/issues/775)).
- A new recording cannot start while the previous one is still being saved, which used to save the first meeting with the wrong transcript.
- Stop always saves the meeting, even with an empty transcript; a failed stop no longer leaves the app stuck in a recording state, and Stop cannot hang on a stalled device scan ([#885](https://github.com/Zackriya-Solutions/meetily/issues/885)).
- The custom recordings folder is honoured by every way of starting a recording.
- Helper processes (`open`, `osascript`, `ffmpeg`) are reaped instead of piling up as zombies ([#891](https://github.com/Zackriya-Solutions/meetily/issues/891)).

### Import and retranscription

- Opus-in-Ogg files (for example WhatsApp voice notes) can be imported.
- Large files are decoded as a stream: peak memory for a 15-minute 48 kHz stereo WAV fell from 893 MB to 269 MB ([#1010](https://github.com/Zackriya-Solutions/meetily/issues/1010)).
- Retranscription keeps the existing transcript when the new pass produces no text ([#778](https://github.com/Zackriya-Solutions/meetily/issues/778)).
- Retranscriptions are saved per model and language, preserving the original and every previous transcript so switching between them is instant and free; **Retranscribe Fresh** is still available when you want to re-run the same model.
- A cloud import or retranscription leaves the loaded local Whisper model in memory.
- An import that finds no speech, or speech that could not be transcribed, shows a warning instead of "0 segments created" ([#774](https://github.com/Zackriya-Solutions/meetily/issues/774)); a transcript file that could not be written to the meeting folder is reported ([#777](https://github.com/Zackriya-Solutions/meetily/issues/777)).

### Summaries

- Long transcripts are chunked without gaps; previously the text between two chunks was never sent to the model ([#602](https://github.com/Zackriya-Solutions/meetily/issues/602)).
- Urdu is available as a summary language, including auto-detection ([#827](https://github.com/Zackriya-Solutions/meetily/issues/827)).
- The summary request timeout is 15 minutes instead of 5 and can be changed with `MEETILY_SUMMARY_TIMEOUT_SECS` ([#863](https://github.com/Zackriya-Solutions/meetily/issues/863)).
- A model picked for one meeting applies to that meeting only; it no longer becomes the default for every later meeting ([#981](https://github.com/Zackriya-Solutions/meetily/issues/981)).
- The last used summary template is remembered ([#422](https://github.com/Zackriya-Solutions/meetily/issues/422)), and the summary prompt includes the meeting's title and date ([#717](https://github.com/Zackriya-Solutions/meetily/issues/717)).
- Custom OpenAI-compatible endpoints whose models require `max_completion_tokens` (for example Azure gpt-5 and o-series) work ([#364](https://github.com/Zackriya-Solutions/meetily/issues/364)).

### Models and UI

- A Whisper model that is still downloading shows as downloading, not as corrupted ([#735](https://github.com/Zackriya-Solutions/meetily/issues/735)), and download progress no longer shows `NaN%` ([#742](https://github.com/Zackriya-Solutions/meetily/issues/742)).
- Import, retranscribe, and update dialogs keep their buttons on screen with long file names ([#654](https://github.com/Zackriya-Solutions/meetily/issues/654)).
- Onboarding can skip the 2.6 GB built-in summary model when you plan to use your own provider ([#899](https://github.com/Zackriya-Solutions/meetily/issues/899)).
- The transcript can be saved as a `.txt` or `.md` file, not only copied ([#441](https://github.com/Zackriya-Solutions/meetily/issues/441)).
- Automatic meeting titles use one local-time format ([#807](https://github.com/Zackriya-Solutions/meetily/issues/807)).
- The macOS menu-bar icon is a monochrome image that follows the light or dark menu bar, instead of the full-colour app icon ([#421](https://github.com/Zackriya-Solutions/meetily/issues/421)).

### Build

- Unsigned Apple Silicon builds from GitHub Actions in about five minutes, with Rust and frontend unit tests on every run.
- The app declares macOS 14.2 as its minimum version, compiles without warnings, and bundles its font instead of fetching it at build time.

## Links

- [Building from source](docs/BUILDING.md) ([Linux](docs/building_in_linux.md) · [GPU acceleration](docs/GPU_ACCELERATION.md))
- [Architecture](docs/architecture.md)
- [MIT License](LICENSE.md)

# Meetily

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
- Quitting with Cmd+Q or from the tray during a recording finalizes and saves it first ([#871](https://github.com/Zackriya-Solutions/meetily/issues/871)).
- Stop always saves the meeting, even with an empty transcript, and a failed stop no longer leaves the app stuck in a recording state.
- The custom recordings folder is honoured by every way of starting a recording.
- Helper processes (`open`, `osascript`, `ffmpeg`) are reaped instead of piling up as zombies ([#891](https://github.com/Zackriya-Solutions/meetily/issues/891)).

### Import and retranscription

- Opus-in-Ogg files (for example WhatsApp voice notes) can be imported.
- Large files are decoded as a stream: peak memory for a 15-minute 48 kHz stereo WAV fell from 893 MB to 269 MB ([#1010](https://github.com/Zackriya-Solutions/meetily/issues/1010)).
- Retranscription keeps the existing transcript when the new pass produces no text ([#778](https://github.com/Zackriya-Solutions/meetily/issues/778)).
- A cloud import or retranscription leaves the loaded local Whisper model in memory.

### Summaries

- Long transcripts are chunked without gaps; previously the text between two chunks was never sent to the model ([#602](https://github.com/Zackriya-Solutions/meetily/issues/602)).
- Urdu is available as a summary language, including auto-detection ([#827](https://github.com/Zackriya-Solutions/meetily/issues/827)).
- The summary request timeout is 15 minutes instead of 5 and can be changed with `MEETILY_SUMMARY_TIMEOUT_SECS` ([#863](https://github.com/Zackriya-Solutions/meetily/issues/863)).

### Models and UI

- A Whisper model that is still downloading shows as downloading, not as corrupted ([#735](https://github.com/Zackriya-Solutions/meetily/issues/735)), and download progress no longer shows `NaN%` ([#742](https://github.com/Zackriya-Solutions/meetily/issues/742)).
- Import, retranscribe, and update dialogs keep their buttons on screen with long file names ([#654](https://github.com/Zackriya-Solutions/meetily/issues/654)).

### Build

- Unsigned Apple Silicon builds from GitHub Actions in about five minutes, with Rust and frontend unit tests on every run.
- The app declares macOS 14.2 as its minimum version, compiles without warnings, and bundles its font instead of fetching it at build time.

## Links

- [Building from source](docs/BUILDING.md) ([Linux](docs/building_in_linux.md) · [GPU acceleration](docs/GPU_ACCELERATION.md))
- [Architecture](docs/architecture.md)
- [MIT License](LICENSE.md)

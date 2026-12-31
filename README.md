# Meetily

[![Build and Test - macOS](https://github.com/deven367/meetily/actions/workflows/build-macos.yml/badge.svg?branch=main&event=push)](https://github.com/deven367/meetily/actions/workflows/build-macos.yml?query=branch%3Amain+event%3Apush)

Personal fork of [Zackriya-Solutions/meetily](https://github.com/Zackriya-Solutions/meetily) (based on `v0.5.1`) adding lightweight local **TinyASR** transcription, opt-in cloud transcription (**OpenAI** and **OpenRouter**), **per-model transcript caching**, and reliability fixes. Issues are disabled here.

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

Everything below is in this fork and not in upstream `v0.5.1`. Issue numbers link to the upstream issues addressed.

### Transcription & caching

Local transcription (Whisper, Parakeet, or TinyASR) stays the default; audio only leaves your machine when a cloud provider is explicitly selected.

- **Local TinyASR engine:** Lightweight on-device transcription backed by `TelegramMessenger/TinyASR`, with an in-app model manager covering 38 downloadable language packs (~30–40 MB compressed each, plus ~6 MB of shared VAD and language-ID assets). Works across live recording, audio import, and retranscription.
- **Opt-in cloud transcription (OpenAI & OpenRouter):** Works for live recording, import, and retranscription; loads live model lists from the provider API; retries transient failures and picks up updated API keys mid-recording without dropping audio; prevents non-Latin script drift and sentinel language bugs (`auto` / `auto-translate`); and uses `rustls` to fix macOS TLS failures ([#932](https://github.com/Zackriya-Solutions/meetily/issues/932)).
- **Per-model transcript caching:** Retranscriptions are cached per `(provider, model, language)` in SQLite, preserving the original recording and every prior pass so switching between transcripts in the transcript panel or Retranscribe dialog is instant and free. **Retranscribe Fresh** remains available when you want to re-run the same model.

### Recording & audio pipeline

- **Sync & live segmentation:** Microphone and system audio stay aligned over long recordings ([#851](https://github.com/Zackriya-Solutions/meetily/issues/851)), pausing mid-sentence flushes the open speech segment immediately ([#835](https://github.com/Zackriya-Solutions/meetily/issues/835)), continuous speech cuts at quiet moments after 20 seconds instead of waiting for a pause ([#756](https://github.com/Zackriya-Solutions/meetily/issues/756)), and timer bars reflect live mic and system levels instead of an animation ([#970](https://github.com/Zackriya-Solutions/meetily/issues/970)).
- **Safe saving & shutdown:** Quitting during or right after a recording persists audio and meeting metadata first, including on Dock quit or logout ([#871](https://github.com/Zackriya-Solutions/meetily/issues/871)); Stop always saves even empty transcripts, avoids getting stuck or hanging on device scans ([#885](https://github.com/Zackriya-Solutions/meetily/issues/885)), and blocks starting a new recording while the previous one is still saving.
- **Error reporting & process hygiene:** Unwritable folders fail on start and failed audio saves surface errors ([#781](https://github.com/Zackriya-Solutions/meetily/issues/781)); incomplete end-of-recording transcription warns and points to retranscription ([#775](https://github.com/Zackriya-Solutions/meetily/issues/775)); custom recordings folders are honoured across all start paths; and helper processes (`open`, `osascript`, `ffmpeg`) are reaped cleanly ([#891](https://github.com/Zackriya-Solutions/meetily/issues/891)).

### Import & retranscription

- **Formats & memory:** Imports Opus-in-Ogg files (such as WhatsApp voice notes) and decodes large files as a stream, cutting peak memory for a 15-minute 48 kHz stereo WAV from 893 MB to 269 MB ([#1010](https://github.com/Zackriya-Solutions/meetily/issues/1010)).
- **Fallbacks & warnings:** Keeps the existing transcript if a retranscription produces no text ([#778](https://github.com/Zackriya-Solutions/meetily/issues/778)), leaves loaded local Whisper models in memory during cloud runs, warns on silent or untranscribable imports instead of reporting "0 segments created" ([#774](https://github.com/Zackriya-Solutions/meetily/issues/774)), and reports failed `transcripts.json` writes ([#777](https://github.com/Zackriya-Solutions/meetily/issues/777)).

### Summaries

- **Chunking & prompts:** Long transcripts chunk without dropping text between boundaries ([#602](https://github.com/Zackriya-Solutions/meetily/issues/602)), summary prompts include the meeting's title and date ([#717](https://github.com/Zackriya-Solutions/meetily/issues/717)), and the last-used template is remembered ([#422](https://github.com/Zackriya-Solutions/meetily/issues/422)).
- **Providers & configuration:** Per-meeting model choices stay scoped to that meeting ([#981](https://github.com/Zackriya-Solutions/meetily/issues/981)), custom OpenAI-compatible endpoints requiring `max_completion_tokens` (such as Azure gpt-5 and o-series) work ([#364](https://github.com/Zackriya-Solutions/meetily/issues/364)), timeouts default to 15 minutes (configurable via `MEETILY_SUMMARY_TIMEOUT_SECS`) ([#863](https://github.com/Zackriya-Solutions/meetily/issues/863)), and Urdu summaries are supported with auto-detection ([#827](https://github.com/Zackriya-Solutions/meetily/issues/827)).

### UI, models & build

- **Transcripts & titles:** Save transcripts directly as `.txt` or `.md` files ([#441](https://github.com/Zackriya-Solutions/meetily/issues/441)) with one consistent local-time format for automatic meeting titles ([#807](https://github.com/Zackriya-Solutions/meetily/issues/807)).
- **Models & onboarding:** In-progress Whisper downloads show cleanly without `NaN%` or false corruption states ([#735](https://github.com/Zackriya-Solutions/meetily/issues/735), [#742](https://github.com/Zackriya-Solutions/meetily/issues/742)), and onboarding can skip the 2.6 GB built-in summary model when using your own provider ([#899](https://github.com/Zackriya-Solutions/meetily/issues/899)).
- **macOS UI polish:** Long filenames keep dialog buttons on screen ([#654](https://github.com/Zackriya-Solutions/meetily/issues/654)), and the menu-bar icon uses a monochrome macOS template image that adapts to light and dark menu bars ([#421](https://github.com/Zackriya-Solutions/meetily/issues/421)).
- **Build & CI:** Unsigned Apple Silicon builds finish in GitHub Actions in ~5 minutes with Rust (MSRV 1.80) tests, frontend TypeScript checks, and Bun tests; the app targets macOS 14.2+, compiles warning-free, and bundles its font locally.

## Links

- [Building from source](docs/BUILDING.md) ([Linux](docs/building_in_linux.md) · [GPU acceleration](docs/GPU_ACCELERATION.md))
- [Architecture](docs/architecture.md)
- [MIT License](LICENSE.md)

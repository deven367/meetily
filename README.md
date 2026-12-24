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

> **Note:** Ignore in-app update prompts—they still point to upstream and will overwrite this fork.

For official signed installers (Windows, macOS, Linux, without this fork's changes), see [upstream releases](https://github.com/Zackriya-Solutions/meetily/releases).

## Cloud Transcription

Local transcription (Whisper / Parakeet) is the default. To use cloud transcription instead, select **OpenAI** or **OpenRouter** in transcript settings and enter an API key. Models load automatically from the provider, and audio only leaves your machine when a cloud provider is selected.

## Links

- [Building from source](docs/BUILDING.md) ([Linux](docs/building_in_linux.md) · [GPU acceleration](docs/GPU_ACCELERATION.md))
- [Architecture](docs/architecture.md)
- [MIT License](LICENSE.md)

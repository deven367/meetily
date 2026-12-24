# Meetily — Work Progress & Handoff

Personal fork of `Zackriya-Solutions/meetily` (removed from fork network; upstream
issues referenced by number for traceability). Last updated: 2026-12-24.

## Environment notes (this machine: macOS, Apple Silicon)

- **`gh` must target the fork:** a read-only remote `zackriya` (upstream, push URL disabled) exists.
  Never name a remote `upstream` (gh then defaults to it); pass `-R deven367/meetily` to `gh run`/`gh workflow`.
- **No full Xcode** (CommandLineTools only) → local `cargo check`/`test` of `src-tauri`
  FAILS in the `cidre` build script. Rust verification is via GitHub Actions, with a
  fast Linux pre-check on omarchy (below).
- **CI (macOS-only, unsigned)**: `build-macos.yml` runs on `workflow_dispatch` (per
  branch: build-type debug/release + upload-artifacts) and, since PR #20, on pushes to
  `main` (no upload, skipped for Markdown-only pushes; it keeps the caches that feature
  branches restore, because a run only reads caches from its own branch or `main`).
  Two parallel jobs: `test` (`cargo test --lib` with an empty placeholder sidecar) and
  `build-macos` (real llama-helper sidecar, binary cached by PR #22, then the Tauri
  build). A test failure fails the run but no longer blocks the DMG. Do not re-add
  `cache-on-failure` (a partial cache sticks under the exact key). Measured 2026-12-23:
  DMG after 28 m 38 s before; 8 m 16 s warm after #20; 5 m 07 s with the helper cache
  hit. pnpm pinned to 10 (lockfile is v9.0; pnpm 8 silently ignored it).
  Since PR #34: the test job runs cargo once (a second invocation recompiled the crate,
  23-64 s); the pnpm cache key hashes `frontend/pnpm-lock.yaml` literally (a `**` glob
  made the post step walk `target/`, 10-19 s); the frontend builds on Node 22
  (preinstalled on the image).
- **CI timing is runner-dependent (about 2x)**: on identical source the release compile
  of the app crate took 1m49 to 4m24 and the frontend build 44 to 112 s, moving together.
  Compare per-step or cargo-reported times, never job totals. For compile-time
  experiments use alternating rebuilds on omarchy (`touch src/lib.rs`, then
  `cargo build --release --bins`, about 72 s each).
- **Branch caches outlive their branch** and count toward the 10 GB limit (7.3 GB of dead
  caches found 2026-12-24). After deleting a branch: `gh cache list -R deven367/meetily`,
  then `gh cache delete <id>` for its ref.
- **Known CI flake**: the frontend build downloads Source Sans 3 from Google
  (`next/font/google` in `src/app/layout.tsx`). A failed fetch ends in
  `An error occurred in next/font` (run 51501430561). Rerun the job.
- **Linux Rust pre-check on omarchy** (`ssh omarchy`, Docker, no host toolchain):
  checkout `~/builds/meetily`, image `meetily-ci:local`, wrapper
  `~/builds/meetily-cache/run.sh <label> frontend/src-tauri '<cmd>'`. After
  `git fetch && git checkout <ref>` there, `PATH=/cache/bin:$PATH cargo test --lib` takes
  10-50 s warm. Covers platform-neutral Rust only; macOS-only code needs the macOS run.
- **Tooling quirks**: T3's PR watch does not wake when these dispatch runs finish (wait
  with a background `gh run watch <id> --exit-status`); a PR in a GitHub stack must be
  merged with the stack option.

- Frontend type check: `cd frontend && npx tsc --noEmit | grep -v '^tests/'` must print
  nothing. Since the upstream merge the bare command reports 26 errors, all under
  `tests/` (the local install lacks `bun:test` / `react-test-renderer` types; `bun` is
  not installed, and CI does not run the frontend tests).

## Initial 7 open PRs reviewed and merged (2026-08-31)

|PR|Branch|Upstream issue|Fix|Verification|
|---|---|---|---|---|
#7|fix/734-he-aac-duration|#734 + backport of #608|HE-AAC (SBR) decode used container sample rate → duration/timing halved (48k metadata, 24k core). Detect actual rate from decoded audio; repair `metadata.json.duration_seconds` on retranscription (existing-metadata branch); regression tests + binary fixture|GH build 33364579270 green; merged as 39761cb|
#8|fix/735-whisper-download-status|#735|`getAvailableModels` mapped in-flight downloads to `Corrupted` (download card stuck at "Download Model"). Now `Downloading`, with percent from `status.progress` once >0|GH build 33366060454 green; merged as 660338a|
#2|fix/742-parakeet-nan-progress|#742|`ModelStatus::Downloading` wire shape `{"Downloading":{"progress":N}}` vs flat `{Downloading:N}` → NaN% card. Normalizer flattens it (parakeet.ts + whisper.ts)|frontend-only, tsc clean; merged as 0ddd1fc|
#3|fix/675-short-transcript-dropped|#675|0.3 confidence gate dropped short segments (incl. final utterances). Removed; keep-all segments|GH build 33356626616 green; reviewer APPROVE; merged as 99639cc|
#4|fix/654-import-dialog-overflow|#654|Grid item without `min-w-0` pushed 765px filename row out of 500px dialog (content off-screen). `min-w-0` + `overflow-x-hidden`; same overflow clamped in UpdateDialog + LegacyDatabaseImport|Reviewer APPROVE + 2 follow-ups applied; tsc clean; merged as fede43b|
#6|fix/481-storage-locations-display|#481 (residual)|"Data Storage Locations" recordings card showed the default folder. Now shows the effective `save_folder` from `get_recording_preferences` (matches what "Open Folder" opens)|tsc clean; merged as 9f77de5|
#5|feat/cloud-transcription|(feature, fixes #509-adjacent cloud gap)|OpenAI gpt-4o-transcribe + OpenRouter cloud transcription: `CloudTranscriptionProvider` (16kHz WAV via base64), settings UI (provider/model/key, lock, Save), DB persistence (transcript_settings row + per-provider key column + openRouterApiKey migration), recording-start readiness gate, enhance/retranscribe path, 7176f74 follow-ups|Reviewer findings all addressed (key deletion, model reset on switch, no stale key after provider change); GH builds 33364216593 green; merged as ccba4a2|

Note: #5 was the PR under the first DMG the user tested. Build 54ff557 predated
the Save-flow commit 7942c64, so the API key was never persisted. Later builds
contain the Save button, key persistence, and all review fixes.

## Latest retest DMG built

- Build `33427019722` is green: frozen pnpm install, llama-helper sidecar,
  `cargo test --lib` (includes the new `chunk_text` regression tests), unsigned
  Tauri release build, artifact verification, and artifact upload all passed on
  Apple Silicon.
- Artifact: `meetily-macos-aarch64-release-0.4.0` (96,728,192 bytes) →
  `https://github.com/deven367/meetily/actions/runs/33427019722`.
- Source: `fix/602-summary-chunk-gap` @ `e7fbc4a`, merged by PR #14 as
  `6984e53`.
- This build contains all prior fixes plus PR #14 (summary chunking gap fix).
- PR #14 fixes upstream #602: `chunk_text` shortened chunks to sentence/word
  boundaries but advanced a fixed window step, so text between the emitted end
  and the next chunk start was never sent to the summary model (long
  Ollama/BuiltInAI summaries silently lost transcript ranges). The chunk now
  advances from the actually emitted boundary; overlap is measured from the
  emitted tail and forward progress is guaranteed even when overlap >= chunk
  size. Regression tests: issue repro, ASCII+Japanese no-gap tiling invariant,
  overlap==window termination.
- PR #13 (merged, build `33412338482`) fixed the cloud transcription transport:
  explicit rustls + `Request`-class retry. Behavioral verification (user):
  OpenRouter works with the VPN both enabled and disabled; OpenAI works with
  the VPN disabled; OpenAI alone fails through the VPN, which is provider/VPN
  routing or policy outside Meetily, not an open app transport bug. Reopen
  only if OpenAI also regresses without the VPN or the user asks for that
  specific VPN path.
  Why PR #13 was needed: Cargo features enabled both native TLS and rustls,
  while reqwest defaults to the native backend unless the client calls
  `.use_rustls_tls()`. Reference:
  `https://github.com/seanmonstar/reqwest/discussions/2428`.
- Superseded green DMGs:
  - `33412338482`: PR #13 rustls transport build (user-verified retest).
  - `33405999934`: PR #12 retry/timeout build; user retest still failed.
  - `33400134849`: full Save-flow build before the transport changes.
- Historical failed builds (all root-caused and fixed):
  - `33395280631`: test step ran before the required llama-helper sidecar.
    Fixed by 540756f (step order).
  - `33396765239`: Tauri Rust/JS updater versions diverged because CI pinned
    pnpm 8, which ignored the v9 lockfile. Fixed by PR #9 (76e482f, pnpm 10).
  - `33399170566`: pnpm 10 frozen install exposed stale ProseMirror overrides.
    Fixed by PR #11 (lockfile regenerated).

Known behavior matrix (user-verified, 2026-08-31):
- OpenRouter transcription: works, VPN on or off.
- OpenAI transcription: works with VPN off; fails through the VPN (external).
- Long local summaries (Ollama/BuiltInAI): previously dropped ranges between
  chunks; fixed by PR #14, CI-verified.

## Current state (2026-12-23, evening)

- `main` @ `443b37b` (no behavior change since `d99d0ea`; #31, #32 and #34 are CI and docs only, #33 removes compiler warnings) is **upstream v0.5.1 + the fork's features**, app version 0.5.1
  (#28 and #29 merged 2026-12-24 after the user's retest passed; its tree is identical
  to the tested commit `3fc2357`; push build = run 51489872131).
  Landed today: #15 (transcript panel width, later superseded by upstream's split
  view), #16 (README cloud transcription), #18 (CI on the macos-26 runner), #19
  (merge of upstream v0.5.1), #17 (`minimumSystemVersion` 14.2), then the stack
  #24, #25, #21, #27 described below.
- **Retest DMG handed to the user (awaiting their result):** run 51447945837, built
  from `754f3e1` (same app source as `main` @ `f772d20`; `main` differs only in
  workflow files). 310 tests pass. Artifact `meetily-macos-aarch64-release-0.5.1`,
  expires 2027-01-22; copy at `~/Downloads/meetily_0.5.1_aarch64_fork-754f3e1.dmg`.
  Checked in the bundle: version 0.5.1, `LSMinimumSystemVersion` 14.2, app and
  llama-helper `minos 14.2`.
- **CI on the macos-26 image** (PR #18, run 51436196618): Rust pinned to 1.99.1;
  llama-helper built with `CMAKE_DISABLE_FIND_PACKAGE_OpenSSL=TRUE` and deployment
  target 14.2 (artifact check: helper and app `minos 14.2`); unit tests get the
  build script's bundled FFmpeg on PATH (the image ships none).
- **Upstream merge** (PR #19, merge commit `f21695b`, run 51437390338: 310 tests
  pass). Conflict resolutions are listed in the merge commit message. An independent
  review passed all criteria. Fork behavior kept: cloud transcription end to end
  (`cloud_provider.rs` byte-identical; start gate rebuilt on upstream's hook and reads
  the provider from the DB), `save_folder` through both start paths, HE-AAC duration
  repair (now upstream's), download status + nested `{Downloading:{progress}}`
  normalizers, Opus-in-Ogg import, dialog overflow fixes. Upstream behavior change:
  a failed recording-preferences load now aborts the start instead of using defaults.
- **Stack merged into `main`** (build of the whole stack = run 51447945837, build of
  the first three = run 51447660910, unit-test step now ~10 s instead of 303 s):
  - #24 `fix/cloud-retry-test-hang`: the cloud retry test held its first connection
    open and only passed after the 300 s timeout (5 min per CI run).
  - #25 `fix/932-llm-rustls-v2`: summary/model-listing/Ollama/custom-endpoint clients
    use rustls via `summary/llm_client.rs::llm_http_client()`, native-TLS fallback if
    the client cannot be built. The crate-wide `rustls-tls-native-roots` feature also
    adds OS roots to the cloud transcription client.
  - #21 `fix/cloud-chunk-failure-keeps-recording`: a failed cloud request is reported
    with `phase: "chunk"` instead of `"active"`, so the UI no longer runs its stop flow
    (unsaved, backend still recording) after a network blip.
  - #27 `fix/778-keep-transcript-on-empty-retranscription`: retranscription returns an
    error before the delete when no segment produced text (upstream #778).
- **Merged: PR #28 `fix/cloud-transcription-save-first`** (merge `b5c33b7`; user report
  2026-12-23: a rejected cloud key lost the recording; a key fixed mid-recording was
  not used). Build = run 51475809297 on `19a1cf7`: green, 311 tests pass (3 ignored),
  including the new `cloud_engine_settings` test. DMG copied to
  `~/Downloads/meetily_0.5.1_aarch64_fork-19a1cf7.dmg`.
  - Cause 1: `RecordingControls` ran `onRecordingStop(false)` on a `transcription-error`
    with `phase: "active"`: UI stopped, backend kept recording, no audio finalize, no
    meeting row. Removed for every phase and provider; the user's Stop saves as usual.
  - `useRecordingStop` now always saves the meeting row on Stop (zero segments
    included), so the audio is reachable for Enhance (retranscribe).
  - Cause 2: the worker built the cloud provider once. It now re-reads provider/model/key
    via `SettingsRepository` before each chunk and rebuilds on a change
    (`engine.rs::cloud_engine_settings`, unit-tested). Cloud settings only.
  - Deliberately not done: live retry of chunks that failed before the key fix
    (Enhance covers them); finalizing audio before the transcript drain in
    `stop_recording` (drain is capped at 10 min; only matters on a hung network);
    `RecordingControls` still calls `onRecordingStop(false)` when `stop_recording`
    itself throws, so that path saves no meeting row.
  - Manual check on its DMG: rejected key -> recording continues with one toast; fix the
    key in Settings -> later speech is transcribed; Stop -> meeting saved, audio plays;
    Enhance fills in the earlier part.
- **Merged: PR #29 `feat/cloud-transcription-model-fetch`** (merge `d99d0ea`; GitHub stack
  30 = #28, #29; user request 2026-12-23). Build = run 51477392595 on `3fc2357`: green,
  313 tests pass (3 ignored), including the two new `cloud_provider` tests. DMG (contains
  #28 too) copied to `~/Downloads/meetily_0.5.1_aarch64_fork-3fc2357.dmg`. **User retest
  of this DMG passed (2026-12-23)**; merged with the stack option, branches deleted.
  - New command `api_get_cloud_transcription_models(provider, apiKey?)`: OpenAI via
    `/v1/models` + id heuristic (`transcribe`/`whisper`, not `diarize`); OpenRouter via
    `/api/v1/models?output_modalities=transcription` (public catalog, 45 models on
    2026-12-23; without the parameter no STT model is returned).
  - `is_valid_model` is a shape check now (OpenRouter ids contain `/`); the hardcoded
    Rust list is gone, the static fallback lives in `useTranscriptionModels.ts`.
  - `TranscriptSettings` auto-loads (provider select, key load, 600 ms after typing);
    Import/Retranscribe dialogs use the same lists.
  - Not filtered: OpenRouter variants such as `:batch`. No caching.
- PRs #20 and #22 (`enhance/ci-parallel-tests`, `enhance/ci-cache-llama-helper`) belong
  to another session. Do not touch them from here.
- Not yet verified by a person: everything above is CI-verified only. Manual checks
  for the DMG: record with a cloud provider and with a local model; start with no API
  key (expect the key toast, no model dialog); Wi-Fi off for a few seconds mid-recording
  on a cloud provider (toast, recording continues); retranscribe and import with a
  cloud model; change the recordings folder and record; summary with each provider in
  use; drag the transcript/summary splitter.

## Known follow-ups from the merge review (not started)

- Cloud import/retranscribe unloads the local Whisper model afterwards
  (`unload_engine_after_batch(false)` in `retranscription.rs` / `import.rs`).
- The folder-change toast shows device details (`RecordingSettings.tsx`). Cosmetic.
- The updater still points at upstream's release feed (`tauri.conf.json`); a fork build
  could be offered an upstream update that lacks cloud transcription.

## Triage (refreshed 2026-12-23 against fork code; all still open upstream)

Superseded by the upstream merge: #592 (layout + reasoning strip), #915. Not
reproducible in this code: #752. Skip: #698 (Windows), #1006 (archived backend), #726
(needs macOS 26 repro).

|Issue|What|Evidence (pre-merge paths)|Size|
|---|---|---|---|
#827|Urdu missing from summary languages|`src/lib/summary-languages.ts`, `summary/processor.rs::language_name_from_code`|S|
#891|Zombie processes from fire-and-forget `Command::spawn()` (`open`, `osascript`)|`utils.rs:21`, `api/api.rs:1054-1070`, others; `.status()` swap|S|
#851|Mic/system drift: `can_mix` uses `||` instead of both-ready|`audio/pipeline.rs:87-90`; hot path, needs a ring-buffer unit test|S, risky|
#835|Pause mid-sentence leaves the VAD segment open|`audio/recording_manager.rs::pause_recording`; port upstream PR #836|M|
#871|Quit / Cmd+Q during recording start/stop loses the tail|`tray.rs:51`, no `ExitRequested` arm in `lib.rs`|M|
#970|Audio-level meter is a fake sine wave|`audio/simple_level_monitor.rs:50`; upstream PR #1008 (~450 lines)|L|
#1010|Import of a 1 h file peaks at 2.8 GB|`audio/decoder.rs:547` accumulates all samples|M-L|
#863|Summary request timeout fixed at 300 s|`summary/llm_client.rs:8`|S|
#911 / #912|Ignored `[patch.crates-io]`; `build-gpu.sh` ignores `CARGO_TARGET_DIR`|`Cargo.toml:210`, `build-gpu.sh:154`|S|

## Next agent course of action

0. **Merged 2026-12-24: PR #32 (README) and PR #31 (CI), `main` @ `afa7c99`.**
   - #32: fork notice, install steps for the unsigned fork build (Actions artifact,
     Open Anyway), "by default" on the local-only claims, upstream links to v0.5.1.
     Links checked; the Open Anyway steps were not tried on a quarantined copy.
   - #31: actions on Node 24 (checkout v7, cache v6, setup-node v7, upload-artifact v7,
     github-script v9, pnpm/action-setup **v5**; v6 installs pnpm 11 despite
     `version: 10`, pnpm/action-setup#225); `build.yml` pnpm 8 -> 10; Gatekeeper wording
     in the build summary and `WORKFLOWS_OVERVIEW.md`. Verified by run 51496061492 on
     `19db836`: green, 313 tests, no Node 20 annotation, pnpm 10.34.10, v4 caches
     restored by cache v6. Push build on `main` = run 51497003275.
   - Still unverified: `release.yml` / `build.yml` only run through Release (creates a
     draft release), so the github-script v9 bump and the pnpm 10 pin there have not run.
   - Signed DMG (user asked 2026-12-23, undecided): needs the user's Apple Developer ID
     cert + notarization secrets; upstream's signing steps were removed in `818eb53` and
     can be restored from `zackriya/main`. Free alternative: self-signed cert (untested).
   - **Merged 2026-12-24: PR #33 (zero Rust warnings) and PR #34 (CI speed), `main` @
     `443b37b`.** Push build = run 51503052826: green, 313 tests, 0 cargo/rustc warning
     lines (70 before). Opus 5.5 reviewed both: MERGE.
     - #33: the `[patch.crates-io]` (src-tauri) and `[profile.release]` (llama-helper)
       sections are deleted; Cargo ignored both in non-root members, `Cargo.lock` is
       unchanged. 26 informational build-script `cargo:warning=` lines are `eprintln!`
       now, 19 real ones stay. The rest is cfg gates, allows and unused items; the two
       unread `audio/pipeline.rs` fields are kept on purpose (channel/drop timing).
     - Measured and rejected: `crate-type = ["rlib"]` for the app lib (omarchy, 4
       alternating rebuilds each: 71.0 s vs 72.0 s mean; two CI pairs disagreed).
     - Not done: `cargo fmt` would rewrite 115 of 149 Rust files (about 10k lines) and
       turn every upstream merge into conflicts; clippy is not in the omarchy image, so
       there is no count. `build.yml` / `release.yml` still use Node 20.
1. Record the user's retest result for the DMG from run 51447945837 here (the stack
   #24, #25, #21, #27 is merged).
2. Turn each confirmed regression from the retest into its own PR. Done so far: #28
   and #29 (merged, see Current state). Open offer to the user: close the remaining
   save gap where `stop_recording` itself throws (`RecordingControls` still calls
   `onRecordingStop(false)` there, so no meeting row is saved).
3. Then take triage items top-down (#827 Urdu, #891 zombies, #851 drift with a
   ring-buffer unit test), one PR each. Re-check line numbers: the table predates the
   upstream merge.
4. Treat cloud transcription transport (rustls, retry) as closed unless a new
   reproducible regression appears.
5. Working pattern: fix -> PR -> review -> macOS release build -> merge -> delete branch.

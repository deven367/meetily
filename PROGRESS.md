# Meetily — Work Progress & Handoff

Personal fork of `Zackriya-Solutions/meetily` (removed from fork network; upstream
issues referenced by number for traceability). Last updated: 2026-12-30.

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
  Three parallel jobs: `test` (`cargo test --lib` with an empty placeholder sidecar),
  `frontend-check` (type-checks and bun tests, on Ubuntu) and `build-macos` (real
  llama-helper sidecar, binary cached by PR #22, then the Tauri build). A test failure fails the run but no longer blocks the DMG. Do not re-add
  `cache-on-failure` (a partial cache sticks under the exact key). Measured 2026-12-23:
  DMG after 28 m 38 s before; 8 m 16 s warm after #20; 5 m 07 s with the helper cache
  hit. pnpm pinned to 9.15.9 (lockfile is v9.0; pnpm 8 silently ignored it).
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
- **Linux Rust pre-check on omarchy** (`ssh omarchy`, Docker, no host toolchain):
  checkout `~/builds/meetily`, image `meetily-ci:local`, wrapper
  `~/builds/meetily-cache/run.sh <label> frontend/src-tauri '<cmd>'`. After
  `git fetch && git checkout <ref>` there, `PATH=/cache/bin:$PATH cargo test --lib` takes
  10-50 s warm. Covers platform-neutral Rust only; macOS-only code needs the macOS run.
- **Tooling quirks**: T3's PR watch does not wake when these dispatch runs finish (wait
  with a background `gh run watch <id> --exit-status`); a PR in a GitHub stack must be
  merged with the stack option.

- Frontend checks (since PR #37): `cd frontend && npx tsc --noEmit && npx tsc -p tsconfig.test.json`
  must both exit 0; the `frontend-check` CI job runs both. CI then runs every test file in
  its own process with bun 1.3.14; locally,
  without bun installed: `for f in $(find tests -name '*.test.*'); do npx --yes bun@1.3.14 test "$f"; done`.
- **Two Linux build slots on omarchy** (since 2026-12-24), so two agents can compile Rust
  at once, one per slot: `~/builds/meetily` + `run.sh`, and `~/builds/meetily-b` +
  `run-b.sh` (own target dir). Never share a slot between two agents.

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

## Current state (2026-12-24, late)

- `main` is upstream v0.5.1 plus the fork, through PR #49, plus #45. Everything below is verified by
  unit tests, type checks and the macOS CI build only: **nothing merged on 2026-12-24 has
  been tried in the running app.** Test counts on `main` after #49 and #45: 426 on Linux, 363 on
  macOS (the Linux count includes Linux-only tests). A manual checklist is at the end of
  this section.
- Merged 2026-12-24 (numbers after "upstream" are upstream issues):
  - #35 CI speed, #36 audio lifecycle (drift, pause flush, quit, zombies, decoder RAM),
    #37 updater endpoint, stop recovery, Urdu, summary timeout. See the README list.
  - #38 README: "What this fork adds".
  - #39 real microphone/system levels in the recording indicator (upstream 970); the
    sine-wave `simple_level_monitor` and its three commands are deleted.
  - #40 onboarding can skip the summary model (899), no-speech import warning (774),
    one local-time meeting title format (807).
  - #41 per-meeting model choice (981; new command `api_save_api_key`), remembered
    template (422), save transcript to a file (441, via the existing `save_transcript`
    command: the fs plugin is a dependency but is not registered).
  - #42 `max_completion_tokens` retry (364), meeting title and save time in the final
    summary prompt (717), 2 s bound on the device monitor join (885).
  - #43 warnings for untranscribed imports (774) and unwritten transcript files (777;
    new event `retranscription-warning`).
  - #44 no data loss on quit, failed stop or failed save (781 and the audit below).
  - #46 live speech is cut at 20 s at a quiet frame (756); the Silero session keeps
    running across a cut. A failed VAD session rebuild is retried every 5 s.
  - #47 quit-save follow-ups: a stopped recording is remembered in Rust until the
    frontend saves it, so a quit in between saves it; every recording has a meeting id
    from start (`recording-started` and `recording-stopped` carry `meeting_id`,
    `api_save_transcript` takes an optional `meetingId`), and a save under an id that
    already has a row returns that meeting.
  - #49 no start while the previous recording is being saved (one predicate,
    `isFinishingRecording`; the tray asks the page before reloading and the page calls
    the new `refresh_tray_menu` command when it refuses); `transcript_incomplete` on
    `recording-stopped` when the end of the transcript was lost (775).
  - #45 macOS menu-bar icon as a monochrome template image that follows the light or
    dark menu bar (421): the pencil mascot at 22x36 px, embedded as raw RGBA with a
    build-time size check. Windows and Linux keep the app icon.
- Merged 2026-12-30: #52 CI type-checks the frontend (`frontend-check` job), `rust-version`
  is 1.80, and the README carries a status badge for pushes to `main`. No app change.
- **Audit of #36/#37 (2026-12-24)** found that quitting during a recording never wrote
  the meeting row, that a Dock quit could exit before the audio was written, and that a
  failed stop could leave the app stuck. #44 and #47 fix these.
- **Independent reviews** (fresh context, given the branch and criteria only) ran on
  #44, #46 and #47. Each found something the tests had not: #44 the gaps that became
  #47; #46 a timeline offset counted twice when a VAD session is rebuilt during a flush;
  #47 a save that used the current recording's id instead of the stopped one's. The last
  two were fixed before merging.
- **#45 has not been seen in a real menu bar.** The icon was checked by drawing it through
  AppKit offscreen, in light and dark, and an independent review found no defects. DMG
  from run 51723456568 (same tree as `main` after the merge).
- **Manual checklist for the next DMG** (riskiest first): quit during a recording, then
  relaunch (meeting listed once, audio plays, no recovery prompt); Stop then quit within
  a few seconds (same); 30 s of speech without a pause (a segment after about 20 s, no
  repeated or missing words at the cut); pause and resume mid-sentence (timestamps still
  match the audio); recording bars follow the voice and system audio; per-meeting model
  leaves the Settings default alone; Save next to Copy writes the transcript; an import
  with no speech warns; Start is disabled for a few seconds after Stop, also from the tray;
  the menu-bar icon is the pencil mascot and matches a light and a dark menu bar.

## Open items

|Item|What|Note|
|---|---|---|
|Upstream 518|Deleting a meeting leaves its files on disk|Destructive: needs a path guard (only inside the recordings root) and a confirmation. Ask before building.|
|Silero buffer|The VAD library holds the whole open utterance until a pause (about 230 MB per hour of non-stop audio)|Needs a silero-rs fix (`take_until` panics at the next speech end) or a session rollover.|
|Stuck "stopping" status|A stop that fails after its first progress event without emitting `recording-stopped` leaves starting blocked until restart|Failure inside a failure; needs a reset when the backend reports not recording.|
|Untested wiring|The quit-time saves and the stop save's meeting id have helper tests only|The crate has no Tauri test harness; needs one or a manual checklist.|
|Mixer|Gaps of 500 ms or less leave a mic/system offset of up to 500 ms; a late burst pads both streams|Minor; needs capture timestamps to fix properly.|
|Onboarding|The "skip summary model" choice is not persisted across an app restart mid-onboarding|Minor.|
|Summaries|A quit-saved meeting skips the frontend's summary-language pinning|Minor.|
|Signing|Builds are unsigned|Needs an Apple Developer ID certificate and notarization secrets.|
|Dead code|`audio/level_monitor.rs`, the monitoring calls in `DeviceSelection.tsx`, `useModelConfiguration.ts`|Unreferenced; left alone to keep upstream merges clean.|

## Working pattern

Fix -> PR -> independent review for anything touching recording, saving or exit ->
macOS build green on the PR head -> merge -> delete the branch (and its Actions caches).
Take new work from the table above, then from upstream's open issues (last full triage:
2026-12-24, 245 open, about 47 read in full).

## State as of 2026-12-23 (history)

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

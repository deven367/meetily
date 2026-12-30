# GitHub Actions Workflows Overview

This document provides a quick overview of all available CI/CD workflows in this repository.

**Note:** Workflows use **manual triggers** (`workflow_dispatch`). The one exception is `build-macos.yml`, which also runs on pushes to `main` so that feature branches can restore its caches. There are no pull request triggers. Builds are **macOS-only** (Apple Silicon, `aarch64-apple-darwin`) and **unsigned** — no code-signing or notarization secrets are required.

## Workflow Files

### 1. **build-macos.yml** - macOS Standalone Builds
**Purpose:** Validate the Apple Silicon app and optionally package it for download

**Key Features:**
- Unsigned build (ad-hoc signing, no Apple Developer Certificate)
- Builds the `llama-helper` sidecar with Metal support
- Runs Rust tests on macOS, and the frontend type-checks and Bun tests on Ubuntu, alongside the build. Both count toward the workflow result.
- Verifies the signed app, both sidecars and templates on every build.
- When uploads are enabled, creates a compressed ULFO disk image containing the app and an Applications shortcut. The download uses the default Finder layout. Both the DMG and app are retained for 30 days.
- Pushes and dispatches with uploads disabled stop at the app bundle, skipping DMG creation and the release archive.

**Triggers:**
- Manual dispatch (`build-type`: debug/release, `upload-artifacts`: yes/no)
- Push to `main` (release build, no artifact upload; skipped when only Markdown files change): keeps the caches warm, because a run can only restore caches from its own branch or from `main`

**Use When:**
- You want a DMG to download from the Actions tab

**Outputs (artifacts):**
- `meetily_0.x.x_aarch64.dmg`
- `meetily.app`

---

### 2. **build.yml** - Reusable Build Workflow
**Purpose:** Shared macOS build used by other workflows

**Key Features:**
- Reusable workflow (`workflow_call`), not directly triggered
- Both `build-macos.yml` and `release.yml` use this workflow. CI runs the standalone Tauri CLI. Releases retain the Tauri action for installer creation and direct draft uploads.
- An exact cache hit for `frontend/out` skips Node, pnpm, installation and Next on the macOS runner. The key includes tracked paths and Git blob IDs under `frontend/` except `src-tauri/`, `tests/`, and `tsconfig.test.json`. Bump the export key version when changing external build inputs.
- On a miss, Node 22 and pnpm 9.15.9 use the frozen lockfile. The pnpm store and Next compiler cache can be reused across source edits. Only the compiler cache accepts earlier source revisions.
- The cached CLI archive is SHA-256 checked. When updating the locked Tauri CLI, update the archive version and checksum together in `build.yml`.
- Rust 1.99.1 retains the build output layout expected by the locked Tauri and ONNX build scripts. The build and test jobs cache Rust dependencies separately. Workspace `Cargo.toml` compiles `meetily` (`rlib`-only) at `opt-level = "z"` for downloadable DMGs/releases (while keeping dependencies at `-O3` and build scripts/proc-macros at `-O0`), `test` builds with `debug = 0`, and non-upload CI pushes override `meetily` to `opt-level = 0` (~3.6× faster Rust compile on the same `-O3` dependency cache).
- FFmpeg and the Metal helper have binary caches. Only helper sources, workspace manifest, lockfile and the explicit build parameters in the helper key invalidate its cache. The helper compiles in runner temporary storage to keep CMake output out of the app cache.

---

### 3. **release.yml** - Production Release
**Purpose:** Create an official release with the macOS DMG

**Key Features:**
- Creates a GitHub Release (draft)
- Version tags from `tauri.conf.json`
- Uploads release assets via the reusable `build.yml` workflow
- **Auto-increment versioning**: If tag exists, auto-increments (e.g., `0.1.1` -> `0.1.1.1` -> `0.1.1.2`, up to `.100`)

**Triggers:**
- Manual dispatch only

**Use When:**
- Ready to publish a new version

**Outputs:**
- GitHub Release (draft) with `meetily_0.x.x_aarch64.dmg`

**Version Behavior:**
- If `v0.1.1` tag doesn't exist: creates `v0.1.1`
- If `v0.1.1` exists: creates `v0.1.1.1`
- Maximum: `v0.1.1.100` (then update `tauri.conf.json`)

---

### 4. **pr-main-check.yml** - Validation Check
**Purpose:** Quick validation of version and configuration

**Key Features:**
- No builds triggered
- Validates version format
- Shows current branch info
- Provides next steps guidance

**Triggers:**
- Manual dispatch only

---

## How to Run Workflows

1. **Go to Actions tab** in GitHub repository
2. **Select workflow** from left sidebar
3. **Click "Run workflow"** button
4. **Select branch** to run against
5. **Configure options** (build type, artifacts, etc.)
6. **Click "Run workflow"** to start
7. **Monitor progress** in the Actions tab

---

## Quick Decision Guide

### "I need a DMG to test or distribute..."
- **Use `build-macos.yml`** (manual dispatch)
- Download the artifact from the run

### "I'm ready to release..."
- **Use `release.yml`** (manual dispatch)
- Creates a draft GitHub Release with the DMG
- Review, then publish when ready

---

## Workflow Dependencies

```
build.yml (reusable)
    |-- release.yml
    |-- build-macos.yml

Standalone
    |-- pr-main-check.yml (validation only)
```

---

## Comparison Matrix

| Workflow | Platform | Signing | Retention | Use Case |
|----------|----------|---------|-----------|----------|
| `build-macos.yml` | macOS | None | 30 days | Get a DMG |
| `build.yml` | macOS | None | - | Reusable (internal) |
| `release.yml` | macOS | None | Permanent | Official release |
| `pr-main-check.yml` | - | - | - | Validation only |

---

## Required Secrets

**None.** Builds are unsigned. The Tauri updater key (`TAURI_SIGNING_PRIVATE_KEY`) from the upstream repository is not required: `createUpdaterArtifacts` is disabled in `tauri.conf.json`, so no `.sig` files are produced and automatic updates are not available in these builds.

**User note:** macOS blocks unsigned apps on first launch. Allow the app in System Settings → Privacy & Security → Open Anyway. Right-click → Open no longer bypasses the block on macOS 15 and later.

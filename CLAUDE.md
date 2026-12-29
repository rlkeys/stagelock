# CLAUDE.md — StageLock: Show Control & Playback Engine (Windows / macOS)

## 1. Project Overview
Lightweight, free, open-source (**GPLv3**), ultra-low-latency desktop app for running live shows.
Core features:
- Synchronized multichannel playback of audio stems (backing tracks, guides, click) in WAV, AIFF, FLAC and MP3, with no VST plugins or destructive editing.
- Click (metronome) synthesized in real time from a tempo map (BPM and time signatures) per song.
- Video playback in a secondary window (stage screen) strictly slaved to the audio sample clock.
- Stage redundancy (Master/Slave between two computers over OSC/MIDI) and a continuous life tone (1 kHz) for automatic switchers (e.g. PlayAUDIO12, Radial SW8 or setups with two interfaces).

**License:** GPLv3 allows using the ASIO SDK without a contract with Steinberg and adopting GPL builds of libmpv/FFmpeg. Every new dependency must be GPLv3-compatible.

**Language:** code, comments, documentation, log messages and commits are written in English. Only the README also has a Portuguese version (`README.pt-BR.md`); keep both in step.

**On-screen text** comes in English and Brazilian Portuguese (`src/i18n`). The backend never sends plain text for the operator: errors and warnings are a `Message` (`src-tauri/src/message.rs`) with a code, which the UI translates. Every new code needs a translation in `pt.ts`; a test checks it.

## 2. Tech Stack (Mandatory)
Minimum versions checked on 2026-12-27. `Cargo.lock` and `pnpm-lock.yaml` are always committed.

- **Backend / Core Engine:** Rust 1.101.0 (pinned in `rust-toolchain.toml`), Edition 2024.
- **App shell:** Tauri 2.13 (do not use 3.0 while it is alpha).
- **Real-time audio:** `cpal` 0.18.2: ASIO and WASAPI on Windows (features `asio` + `realtime`), CoreAudio on macOS.
- **Decoding:** `symphonia` 0.6 (WAV/AIFF/FLAC/MP3), always ahead of time and in memory. `hound` only in tests, to generate WAVs.
- **Resampling:** `rubato` 5, always offline (while loading).
- **Available RAM:** `sysinfo` 0.40 (only the `system` feature), for the loading memory budget.
- **Lock-free communication:** `rtrb` 0.4 (SPSC) and `std::sync::atomic`.
- **Errors and logs:** `thiserror` 2 and `tracing` (never in the audio callback).
- **Video (Phase 2):** `libmpv` in its own native window, outside the WebView, with hardware decoding (D3D11VA / VideoToolbox). The bindings crate will be chosen in a spike at the start of the phase.
- **Windows APIs:** `windows-sys` 0.61, to lower the loading priority and keep the screen on.
- **Real-time tests:** `assert_no_alloc` 1.1 (tests only, without the default feature, which disables it in release). The allocator is in `src/test_alloc.rs`.
- **Network / Sync (Phase 3):** `rosc` 0.11 (OSC over UDP) and `midir` 0.11 (MIDI I/O).
- **Frontend / UI:** React 19, TypeScript 7, Vite 8, Tailwind CSS 4 (`@tailwindcss/vite`), Vitest 5, pnpm 12. High-contrast interface for the stage.
- **JS lint / formatting:** Biome 2 (`typescript-eslint` does not support TypeScript 7 yet).

Only add dependencies when the current task needs them.

## 3. Inviolable Real-Time Audio Rules (ZERO EXCEPTIONS in our code)
1. **NEVER** allocate or **deallocate** memory inside the audio callback: `Vec::push`, `Box::new`, `String::from`, `println!`, dropping buffers or the last reference of an `Arc`. Replaced buffers go back through an `rtrb` queue and are dropped outside the callback.
2. **NEVER** use `Mutex`, `RwLock` or any blocking primitive inside the callback. Use only lock-free queues (`rtrb`) or atomics.
3. **NEVER** access disk, network, logs or other syscalls inside the callback. All audio must be decoded to `f32` PCM at the device rate before `Play`. Preload the **current song, the next one and as many more as fit** (`audio/sequence.rs`), checking the RAM budget first (12 stereo stems of 5 min at 48 kHz take about 1.4 GB).
4. **NEVER** panic in the callback: no `unwrap`, `expect` or indexing that may go out of bounds.
5. **Single Master Clock:** the atomic counter of frames delivered to the device is the only source of truth for click, UI and video. Distinguish:
   - **Device clock:** monotonic, never goes back.
   - **Transport position:** derived from the clock, changes with seek/stop.
   - UI and video compensate for the output latency. `StreamInstant` from `cpal` may at most be used to estimate latency, never as a clock.
6. **A single `audio-control` thread**, alive until the app exits, does all `cpal` access (enumerate, open, close). Tauri commands talk to it through a channel; never call `cpal` directly from a command. **Listing ASIO drivers** is the exception: each one is queried through `asio-sys` in a helper process (`--asio-probe`), run by that thread, so a faulty driver cannot hang or crash the app.
7. **One output device per engine.** Two interfaces have different clocks and drift apart. Do not create, pause or destroy streams during playback: play/pause/stop are internal engine states.
8. **The life tone** is independent of volume, mute, solo and transport, and goes **silent** when the watchdog detects a fault: silence is what triggers the switch to the backup.
   - Its output is exclusive: no track or click may use it.
   - After a fault it only comes back with a manual rearm, even if the interface reconnects.
   - The watchdog (`audio/watchdog.rs`) does not watch the UI or `audio-control`: freezing them does not stop the audio and must not take the show away from this computer.
9. `panic = "unwind"` in release: a panic in the UI must not bring down the audio.
10. **While the output is open, the screen does not turn off and the PC does not sleep** (`audio/awake.rs`): turning the screen back on delayed the callback by more than one buffer in 3 out of 10 measured attempts.

### Known limitations of `cpal` 0.18.2 (review on every update)
- The ASIO backend uses `Mutex` internally. It is the only tolerated exception to rule 2. Assessed in task 1.4c: with the stream open and the fix for #1432, only opening and closing contend for those locks, and rule 7 prevents both during playback. It is not worth vendoring `asio-sys` too; reassess when a `cpal` version ships the new ASIO host (feature `asio-new`, [PR #1331](https://github.com/RustAudio/cpal/pull/1331), already merged into `master`).
- Looking up an ASIO device by ID loads every driver listed before it. Mitigation: a copy of `cpal` in `src-tauri/vendor/cpal` with a small patch, described in `src-tauri/vendor/README.md`. When updating `cpal`, reapply or remove the patch.
- `Stream::pause` on ASIO stops filling the driver buffers. Call `play` only once, on opening; pause is an engine state.
- WASAPI only works in shared mode, limited to the channels of the Windows mixer (usually 2). Multichannel on Windows requires ASIO.
- [#1393](https://github.com/RustAudio/cpal/issues/1393): ASIO timestamps may run away and overflow after ~10 min. Mitigation: rule 5 and `overflow-checks = false` for `cpal` in dev.
- [#1302](https://github.com/RustAudio/cpal/issues/1302): enumerating WASAPI in short-lived threads may crash the process. Mitigation: rule 6.
- [#1432](https://github.com/RustAudio/cpal/issues/1432): changing the buffer in the ASIO panel with the stream open could crash the process. Fixed in the `cpal` copy and submitted upstream ([PR #1489](https://github.com/RustAudio/cpal/pull/1489)): the output is reopened and the song stays paused where it stopped.
- A disconnected interface may stop calling the callback without reporting an error. Mitigation: `audio-control` considers the output lost if the clock stands still for 1 s.

### Sequence and timeline
- **While a song is playing, jumps, markers and corrections always wait for the bar.** Only Stop and Pause are immediate.
- A song that is not ready is never skipped, and nothing starts by itself after a stop caused by it.
- Tracks are bound to outputs by **file name**, never by index: a missing file would send the guide to the audience.
- The callback advances through the queue by itself. The `Engine` only finds out later (`Control::sync`), so commands about a song carry its `SongId`.
- The click is a `Deck` track computed only from the song position (`audio/click`), with no state of its own. The map becomes a table of beats outside the callback.
- BPM is always quarter notes per minute. A tempo change may be on any beat; a time signature change, only at the start of a bar. In gradual changes, the BPM varies equally every second, as in REAPER (`gradual_changes_match_reaper`).
- With a tempo map, `hold_bars`, `jump_bars` and `go_to_marker` without `at` act at the end of the current bar and land on a downbeat.
- Lock order: sequence, then engine. Never the reverse.

## 4. Windows Development Environment
- Requirements: Visual Studio with C++ (MSVC) and the Windows SDK, WebView2, Node >= 22.13, rustup, LLVM **21.x** and the ASIO SDK.
- **LLVM must be 21.x:** MSVC 14.51 requires Clang 20+, and `asio-sys` uses bindgen 0.72, with failures reported on Clang 22.
- The variables `LIBCLANG_PATH` (folder of `libclang.dll`) and `CPAL_ASIO_DIR` (SDK folder containing `common/` and `host/`) go in `[env]` in the `config.toml` of `CARGO_HOME`, never in the repository. Without `CPAL_ASIO_DIR`, the build downloads the SDK to `%TEMP%`.
- **ASIO SDK 2.3.5 with `cpal` 0.18.2:** requires `-I<SDK root>` in `CXXFLAGS_x86_64_pc_windows_msvc` and `BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc`, also in `[env]`. Remove when `cpal` releases the fix from [PR #1468](https://github.com/RustAudio/cpal/pull/1468).
- **Do not use `[profile.dev.package."*"]`:** it also optimizes proc-macros and build scripts and makes compilation very slow. Optimize only the audio crates, by name.

## 5. Mandatory Workflow for the Agent
- Always read `TASKS.md` before starting any change.
- Work on **only ONE task (`[ ]`) at a time**.
- Leave no placeholders (`todo!()`, `unimplemented!()`, `// implement later` comments) or dead code.
- Before marking a task as `[x]` in `TASKS.md`, run and fix every error and warning from:
  - In `src-tauri`: `cargo fmt --check`, `cargo check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
  - In the root: `pnpm check`, `pnpm test`, `pnpm build`.
- Automated tests must not require audio hardware. Whatever depends on hardware goes into the manual test script.
- Stability test with a real interface (`soak_on_real_hardware`, in `audio/engine/output.rs`): `STAGELOCK_DEVICE="asio:<driver>" STAGELOCK_MINUTES=30 cargo test --release -- --ignored --nocapture soak`. Run it when touching the callback or updating `cpal`. `STAGELOCK_LOAD=0` turns off the parallel loading.
- Other manual tests: `reopening_real_hardware_does_not_leak` (memory) and `recovery_on_real_hardware`, in `audio/control.rs` (change the buffer and disconnect the interface; requires `STAGELOCK_APP`).
- When a task is finished and the tests pass, stop and report what was done and how to test it manually.

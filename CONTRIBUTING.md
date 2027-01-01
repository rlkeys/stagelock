# Contributing to StageLock

Thank you for your interest! Bug reports, ideas from people who work on stage, tests with other audio interfaces, translations and code are all welcome. Please be kind and respectful to everyone.

- **Found a bug or have an idea?** Open an issue. For bugs, include the audio interface, the driver (ASIO, WASAPI or CoreAudio) and the steps to reproduce it.
- **Found a security problem?** Follow the [security policy](SECURITY.md) instead of opening an issue.
- **Want to write code?** For anything beyond a small fix, open an issue first, so we can agree on the approach. The roadmap is in [TASKS.md](TASKS.md) and the design in [docs/architecture.md](docs/architecture.md).

By contributing, you agree that your contribution is licensed under the [GPL-3.0](LICENSE), like the rest of the project.

## Setting up

The requirements and commands for Windows are in the [README](README.md#development-on-windows). Some details:

- **LLVM must be 21.x with a recent Visual Studio:** MSVC 14.51 requires Clang 20 or newer, and `asio-sys` uses bindgen 0.72, with failures reported on Clang 22.
- **MSVC 14.52 is not supported yet:** it requires Clang 22, so the build stops with "error STL1000: Unexpected compiler version". Use Visual Studio 2022, or 2026 with MSVC 14.51. Adding `-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH` to `BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc` may also work, but we have not tested it.
- **`LIBCLANG_PATH`** is the folder of `libclang.dll`, and **`CPAL_ASIO_DIR`** the SDK folder containing `common/` and `host/`. Keep them in the `config.toml` of your `CARGO_HOME`, never in the repository. Without `CPAL_ASIO_DIR`, the build downloads the SDK to `%TEMP%`.
- **The `-I` flags for ASIO SDK 2.3.5** can go away when `cpal` releases the fix from [PR #1468](https://github.com/RustAudio/cpal/pull/1468).

macOS compiles in CI but has never been tested on a real machine: help is very welcome.

## Real-time audio rules

A glitch in the middle of a show cannot be undone, so these rules have no exceptions in our code:

1. **NEVER** allocate or **deallocate** memory inside the audio callback: `Vec::push`, `Box::new`, `String::from`, `println!`, dropping buffers or the last reference of an `Arc`. Replaced buffers go back through an `rtrb` queue and are dropped outside the callback.
2. **NEVER** use `Mutex`, `RwLock` or any blocking primitive inside the callback. Use only lock-free queues (`rtrb`) or atomics.
3. **NEVER** access disk, network, logs or other syscalls inside the callback. All audio must be decoded to PCM at the device rate before `Play`. Preload the **current song, the next one and as many more as fit** (`audio/sequence.rs`), checking the RAM budget first (12 stereo stems of 5 min at 48 kHz take about 1.0 GB).
4. **NEVER** panic in the callback: no `unwrap`, `expect` or indexing that may go out of bounds.
5. **Single Master Clock:** the atomic counter of frames delivered to the device is the only source of truth for click, UI and video. Distinguish:
   - **Device clock:** monotonic, never goes back.
   - **Transport position:** derived from the clock, changes with seek/stop.
   - UI and video compensate for the output latency. `StreamInstant` from `cpal` may at most be used to estimate latency, never as a clock.
6. **A single `audio-control` thread**, alive until the app exits, does all `cpal` access (enumerate, open, close). Tauri commands talk to it through a channel; never call `cpal` directly from a command. **Listing ASIO drivers** is the exception: each one is queried through `asio-sys` in a helper process (`--asio-probe`), run by that thread, so a faulty driver cannot hang or crash the app. The panel of a driver also has its own thread (`audio/asio_panel.rs`), started by that one: nothing plays and the driver is not unloaded while it is open.
7. **One output device per engine.** Two interfaces have different clocks and drift apart. Do not create, pause or destroy streams during playback: play/pause/stop are internal engine states.
8. **The life tone** is independent of volume, mute, solo and transport, and goes **silent** when the watchdog detects a fault: silence is what triggers the switch to the backup.
   - Its output is exclusive: no track or click may use it.
   - After a fault it only comes back with a manual rearm, even if the interface reconnects.
   - The watchdog (`audio/watchdog.rs`) does not watch the UI or `audio-control`: freezing them does not stop the audio and must not take the show away from this computer.
9. `panic = "unwind"` in release: a panic in the UI must not bring down the audio.
10. **While the output is open, the screen does not turn off and the PC does not sleep** (`audio/awake.rs`): turning the screen back on delayed the callback by more than one buffer in 3 out of 10 measured attempts.

## Conventions

- **Language:** code, comments, documentation, log messages and commits are written in English. Only the README also has a Portuguese version (`README.pt-BR.md`); keep both in step.
- **On-screen text** comes in English and Brazilian Portuguese (`src/i18n`). The backend never sends plain text for the operator: errors and warnings are a `Message` (`src-tauri/src/message.rs`) with a code, which the UI translates. Every new code needs a translation in `pt.ts`; a test checks it. If you do not speak Portuguese, say so in the pull request and we will help.
- **Dependencies:** add one only when it is needed now. It must be compatible with GPLv3. `Cargo.lock` and `pnpm-lock.yaml` are always committed.
- **Build profile:** do not use `[profile.dev.package."*"]`: it also optimizes proc-macros and build scripts and makes compilation very slow. Optimize only the audio crates, by name.
- Leave no placeholders (`todo!()`, `unimplemented!()`, "implement later" comments) or dead code.

## Before opening a pull request

Run and fix every error and warning from:

```sh
# in the root
pnpm check
pnpm test
pnpm build

# in src-tauri
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Automated tests must not require audio hardware.

### Tests with a real interface

If you changed the audio callback or updated `cpal`, also run the stability test, in `src-tauri`. It plays very quiet tones and reports delays and xruns:

```sh
STAGELOCK_DEVICE="asio:<driver>" STAGELOCK_MINUTES=30 cargo test --release -- --ignored --nocapture soak
```

`STAGELOCK_LOAD=0` turns off the parallel loading, for comparison. In PowerShell, set the variables first with `$env:STAGELOCK_DEVICE = "asio:<driver>"`.

There are two other manual tests, described in the code: `reopening_real_hardware_does_not_leak` (memory), in `audio/engine/output.rs`, and `recovery_on_real_hardware` (changing the buffer and disconnecting the interface), in `audio/control.rs`.

The script to test the app by hand is in [docs/manual-tests.md](docs/manual-tests.md).

If you do not have an interface, say so in the pull request: someone else can run these.

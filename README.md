# StageLock

**English** | [Português](README.pt-BR.md)

Free and open-source show control and multichannel playback for the stage, for Windows and macOS.

StageLock plays the backing tracks, guide and click of a live show, each on its own output of the audio interface, and is designed so that nothing on the screen can interrupt the sound.

> **In early development: not ready for shows yet.** The audio engine works, but the screen still only lists the audio interfaces. macOS has not been tested. See the progress in [TASKS.md](TASKS.md).

## What the engine already does

- **Multitrack playback** of WAV, AIFF, FLAC and MP3 stems, decoded into memory before playing, with volume, mute, solo and output per track. ASIO and WASAPI on Windows, CoreAudio on macOS.
- **Continuous sequence:** each song stops at the end, joins the next one at the exact frame, waits for a while or overlaps with it. Upcoming songs are loaded in the background.
- **Synthesized click** from a tempo map, with time signature changes and gradual tempo changes, or with your own sounds.
- **Live Rescue:** when the stage and the tracks get out of step, hold the current bars, go back or skip ahead, always at the end of the bar and without losing the beat. One press also goes to the previous or the next marker, and a pedal, MIDI or keyboard, can do it all.
- **Timeline of each song:** markers to go straight to a part, stops, repeated sections and tempo changes, edited over the waveform, in an editor apart from the stage. Drag the edges of the song to cut the start or the end, without changing the files.
- **Life tone:** a 1 kHz tone on a dedicated output, which goes silent if the engine fails, for automatic switchers to change to the backup computer.
- **Recovery** when the interface is disconnected: the song stays paused where it stopped.

**Planned:** the stage UI with setlists, video on a second screen locked to the audio clock, and synchronization between a main and a backup computer.

## Development on Windows

Requirements:

- Visual Studio with the C++ workload and the Windows SDK
- [Rust](https://rustup.rs) (the version is set by `rust-toolchain.toml`)
- Node 22.13 or newer and [pnpm](https://pnpm.io)
- [LLVM 21.x](https://github.com/llvm/llvm-project/releases/tag/llvmorg-21.1.8) (versions 22+ may fail with ASIO)
- [ASIO SDK](https://www.steinberg.net/asiosdk)

Set the paths in the `config.toml` of your `CARGO_HOME`:

```toml
[env]
LIBCLANG_PATH = 'C:\path\to\LLVM\bin'
CPAL_ASIO_DIR = 'C:\path\to\asio-sdk' # folder containing common\ and host\
# Needed with SDK 2.3.5 until cpal releases the fix (RustAudio/cpal#1468):
CXXFLAGS_x86_64_pc_windows_msvc = '-IC:/path/to/asio-sdk'
BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc = '-IC:/path/to/asio-sdk'
```

Then:

```sh
pnpm install
pnpm tauri dev
```

## Contributing

Bug reports, ideas and code are welcome. Start with the [contributing guide](CONTRIBUTING.md); the design is explained in [docs/architecture.md](docs/architecture.md). To report a security problem, see the [security policy](SECURITY.md).

## License

[GPL-3.0](LICENSE). You may use, study, change and share StageLock, including at paid shows; if you distribute a modified version, it must stay under the same license. The license covers the code, not the StageLock name and logo: please give modified versions another name.

ASIO is a trademark of Steinberg Media Technologies GmbH.

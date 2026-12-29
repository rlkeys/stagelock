# StageLock

**English** | [Português](README.pt-BR.md)

Free and open-source show control and multichannel playback for the stage, for Windows and macOS.

> In early development. See the progress in [TASKS.md](TASKS.md).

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

## License

[GPL-3.0](LICENSE). ASIO is a trademark of Steinberg Media Technologies GmbH.

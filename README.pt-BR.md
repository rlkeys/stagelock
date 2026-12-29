# StageLock

[English](README.md) | **Português**

Show control e playback multicanal para palco, gratuito e de código aberto, para Windows e macOS.

> Em desenvolvimento inicial. O andamento está em [TASKS.md](TASKS.md).

## Desenvolvimento no Windows

Requisitos:

- Visual Studio com a carga de trabalho de C++ e o Windows SDK
- [Rust](https://rustup.rs) (a versão é definida por `rust-toolchain.toml`)
- Node 22.13 ou mais novo e [pnpm](https://pnpm.io)
- [LLVM 21.x](https://github.com/llvm/llvm-project/releases/tag/llvmorg-21.1.8) (versões 22+ podem falhar com o ASIO)
- [SDK do ASIO](https://www.steinberg.net/asiosdk)

Informe os caminhos no `config.toml` do seu `CARGO_HOME`:

```toml
[env]
LIBCLANG_PATH = 'C:\caminho\para\LLVM\bin'
CPAL_ASIO_DIR = 'C:\caminho\para\asio-sdk' # pasta que contém common\ e host\
# Necessário com o SDK 2.3.5 até o cpal publicar a correção (RustAudio/cpal#1468):
CXXFLAGS_x86_64_pc_windows_msvc = '-IC:/caminho/para/asio-sdk'
BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc = '-IC:/caminho/para/asio-sdk'
```

Depois:

```sh
pnpm install
pnpm tauri dev
```

## Licença

[GPL-3.0](LICENSE). ASIO é marca da Steinberg Media Technologies GmbH.

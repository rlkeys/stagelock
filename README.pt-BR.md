# StageLock

[English](README.md) | **Português**

Show control e playback multicanal para palco, gratuito e de código aberto, para Windows e macOS.

O StageLock toca o VS, a guia e o click de um show ao vivo, cada um em sua saída da interface de áudio, e é projetado para que nada na tela possa interromper o som.

> **Em desenvolvimento inicial: ainda não está pronto para shows.** O motor de áudio funciona, mas a tela por enquanto só lista as interfaces de áudio. O macOS ainda não foi testado. O andamento está em [TASKS.md](TASKS.md) (em inglês).

## O que o motor já faz

- **Playback multipista** de stems em WAV, AIFF, FLAC e MP3, decodificados na memória antes de tocar, com volume, mute, solo e saída por pista. ASIO e WASAPI no Windows, CoreAudio no macOS.
- **Sequência contínua:** cada música para no fim, emenda na próxima no frame exato, espera um tempo ou se sobrepõe a ela. As próximas músicas são carregadas em segundo plano.
- **Click sintetizado** a partir de um mapa de andamento, com mudanças de compasso e de andamento, inclusive graduais, ou com os seus próprios sons.
- **Resgate ao Vivo (Live Rescue):** quando o palco e as pistas se desencontram, segure os compassos atuais, volte ou avance, sempre no fim do compasso e sem perder o tempo. Um toque também vai para a marcação anterior ou a próxima, e um pedal, MIDI ou de teclado, faz tudo isso.
- **Linha do tempo de cada música:** marcadores para ir direto a uma parte, paradas, trechos repetidos e mudanças de andamento, editados sobre a forma de onda, em um editor separado do palco. Arraste as bordas da música para cortar o início ou o fim, sem alterar os arquivos.
- **Tom de Vida:** um tom de 1 kHz em uma saída exclusiva, que silencia se o motor falhar, para chaveadores automáticos passarem ao computador reserva.
- **Recuperação** quando a interface é desconectada: a música fica pausada onde parou.

**Planejado:** a tela de palco com setlists, vídeo em uma segunda tela travado ao relógio do áudio e sincronia entre um computador principal e um reserva.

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

## Contribuir

Relatos de problemas, ideias e código são bem-vindos, em português ou inglês. Comece pelo [guia de contribuição](CONTRIBUTING.md); o projeto do motor está explicado em [docs/architecture.md](docs/architecture.md) (ambos em inglês). Para relatar uma falha de segurança, veja a [política de segurança](SECURITY.md).

## Licença

[GPL-3.0](LICENSE). Você pode usar, estudar, modificar e compartilhar o StageLock, inclusive em shows pagos; se distribuir uma versão modificada, ela precisa continuar sob a mesma licença. A licença cobre o código, não o nome e o logotipo StageLock: dê outro nome a versões modificadas.

ASIO é marca da Steinberg Media Technologies GmbH.

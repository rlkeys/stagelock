# CLAUDE.md — StageLock: Show Control & Playback Engine (Windows / macOS)

## 1. Visão Geral do Projeto
Aplicativo desktop leve, gratuito, de código aberto (**GPLv3**) e de ultra-baixa latência para execução de shows ao vivo.
Funcionalidades centrais:
- Reprodução multicanal sincronizada de stems de áudio (VS, Guias, Click) em WAV, AIFF, FLAC e MP3, sem suporte a plugins VST ou edição destrutiva.
- Gerador de Click (metrônomo) sintetizado em tempo real com mapa de andamento (BPM e fórmulas de compasso) por música.
- Reprodução de vídeo em janela secundária (telão) rigorosamente travada (*slaved*) ao relógio de samples do áudio.
- Redundância de palco (Master/Slave entre dois computadores via OSC/MIDI) e emissão contínua de Tom de Vida (1 kHz) para interfaces de chaveamento automático (ex: PlayAUDIO12, Radial SW8 ou setups com duas interfaces).

**Licença:** GPLv3 permite usar o SDK do ASIO sem contrato com a Steinberg e adotar builds GPL de libmpv/FFmpeg. Toda dependência nova deve ser compatível com GPLv3.

## 2. Stack Tecnológica (Obrigatória)
Versões mínimas verificadas em 2026-12-27. `Cargo.lock` e `pnpm-lock.yaml` são sempre versionados.

- **Backend / Core Engine:** Rust 1.101.0 (fixado em `rust-toolchain.toml`), Edition 2024.
- **Shell do app:** Tauri 2.13 (não usar a 3.0 enquanto for alpha).
- **Áudio Real-Time:** `cpal` 0.18.2: ASIO e WASAPI no Windows (features `asio` + `realtime`), CoreAudio no macOS.
- **Decodificação:** `symphonia` 0.6 (WAV/AIFF/FLAC/MP3), sempre prévia e em memória. `hound` apenas em testes, para gerar WAVs.
- **Resampling:** `rubato` 5, sempre offline (no carregamento).
- **RAM disponível:** `sysinfo` 0.40 (só a feature `system`), para o orçamento de memória do carregamento.
- **Comunicação Lock-Free:** `rtrb` 0.4 (SPSC) e `std::sync::atomic`.
- **Erros e logs:** `thiserror` 2 e `tracing` (nunca na callback de áudio).
- **Vídeo (Fase 2):** `libmpv` em janela nativa própria, fora do WebView, com decodificação por hardware (D3D11VA / VideoToolbox). A crate de bindings será escolhida em um spike no início da fase.
- **APIs do Windows:** `windows-sys` 0.61, para reduzir a prioridade do carregamento e manter a tela acesa.
- **Testes de tempo real:** `assert_no_alloc` 1.1 (só testes, sem a feature padrão, que o desliga em release). O alocador fica em `src/test_alloc.rs`.
- **Rede / Sincronia (Fase 3):** `rosc` 0.11 (OSC sobre UDP) e `midir` 0.11 (MIDI I/O).
- **Frontend / UI:** React 19, TypeScript 7, Vite 8, Tailwind CSS 4 (`@tailwindcss/vite`), Vitest 5, pnpm 12. Interface de alto contraste para palco.
- **Lint / formatação JS:** Biome 2 (`typescript-eslint` ainda não suporta TypeScript 7).

Só adicione dependências quando a tarefa atual precisar delas.

## 3. Regras Invioláveis de Áudio em Tempo Real (ZERO EXCEÇÕES no nosso código)
1. **NUNCA** aloque nem **desaloque** memória dentro da callback de áudio: `Vec::push`, `Box::new`, `String::from`, `println!`, `drop` de buffers ou da última referência de um `Arc`. Buffers substituídos voltam por uma fila `rtrb` e são descartados fora da callback.
2. **NUNCA** use `Mutex`, `RwLock` ou qualquer primitiva bloqueante dentro da callback. Use apenas filas *lock-free* (`rtrb`) ou atômicos.
3. **NUNCA** acesse disco, rede, logs ou outras syscalls dentro da callback. Todo áudio deve estar decodificado para `f32` PCM na taxa do dispositivo antes do `Play`. Pré-carregue a **música ativa, a próxima e quantas mais couberem** (`audio/sequence.rs`), conferindo antes o orçamento de RAM (12 stems estéreo de 5 min a 48 kHz ocupam cerca de 1,4 GB).
4. **NUNCA** cause panic na callback: sem `unwrap`, `expect` ou indexação que possa sair dos limites.
5. **Master Clock Único:** o contador atômico de frames entregues ao dispositivo é a única fonte da verdade para Click, UI e Vídeo. Distinga:
   - **Relógio do dispositivo:** monotônico, nunca volta.
   - **Posição do transporte:** derivada do relógio, muda com seek/stop.
   - UI e Vídeo compensam a latência de saída. `StreamInstant` do `cpal` serve no máximo para estimar latência, nunca como relógio.
6. **Uma única thread `audio-control`**, viva até o fim do app, faz todo acesso ao `cpal` (enumerar, abrir, fechar). Comandos Tauri conversam com ela por canal; nunca chame `cpal` diretamente de um comando. **Listar drivers ASIO** é a exceção: cada um é consultado via `asio-sys` em um processo auxiliar (`--asio-probe`), comandado por essa thread, para que um driver com defeito não trave nem derrube o app.
7. **Um dispositivo de saída por engine.** Duas interfaces têm relógios distintos e derivam entre si. Não crie, pause ou destrua streams durante a reprodução: play/pause/stop são estados internos do motor.
8. **Tom de Vida** independe de volume, mute, solo e transporte, e **silencia** quando o watchdog detecta falha: silêncio é o que aciona o chaveamento para o reserva.
   - A saída dele é exclusiva: nenhuma pista ou click pode usá-la.
   - Depois de uma falha, só volta com rearme manual, mesmo que a interface reconecte.
   - O watchdog (`audio/watchdog.rs`) não vigia a UI nem a `audio-control`: travá-las não para o áudio e não pode tirar o show deste computador.
9. `panic = "unwind"` em release: um panic na UI não pode derrubar o áudio.
10. **Com a saída aberta, a tela não apaga e o PC não suspende** (`audio/awake.rs`): religar a tela atrasou a callback em mais de um buffer, em 3 de 10 vezes medidas.

### Limitações conhecidas do `cpal` 0.18.2 (revisar a cada atualização)
- O backend ASIO usa `Mutex` internamente. É a única exceção tolerada à regra 2. Avaliado na tarefa 1.4c: com o stream aberto e a correção da #1432, só a abertura e o fechamento disputam esses locks, e a regra 7 impede ambos durante a reprodução. Não vale copiar também o `asio-sys`; reavaliar quando sair uma versão do `cpal` com o novo host ASIO (feature `asio-new`, [PR #1331](https://github.com/RustAudio/cpal/pull/1331), já incorporado ao `master`).
- Procurar um dispositivo ASIO pelo ID carrega todos os drivers anteriores da lista. Mitigação: cópia do `cpal` em `src-tauri/vendor/cpal` com um pequeno patch, descrito em `src-tauri/vendor/README.md`. Ao atualizar o `cpal`, reaplique ou remova o patch.
- `Stream::pause` no ASIO deixa de preencher os buffers do driver. Chame `play` uma única vez, ao abrir; pausa é estado do motor.
- WASAPI funciona só em modo compartilhado, limitado aos canais do mixer do Windows (em geral 2). Multicanal no Windows exige ASIO.
- [#1393](https://github.com/RustAudio/cpal/issues/1393): timestamps ASIO podem disparar e estourar após ~10 min. Mitigação: regra 5 e `overflow-checks = false` para o `cpal` em dev.
- [#1302](https://github.com/RustAudio/cpal/issues/1302): enumerar WASAPI em threads de vida curta pode derrubar o processo. Mitigação: regra 6.
- [#1432](https://github.com/RustAudio/cpal/issues/1432): mudar o buffer no painel ASIO com o stream aberto podia derrubar o processo. Corrigido na cópia do `cpal` e enviado ao projeto oficial ([PR #1489](https://github.com/RustAudio/cpal/pull/1489)): a saída é reaberta e a música fica pausada onde parou.
- Uma interface desconectada pode parar de chamar a callback sem relatar erro. Mitigação: a `audio-control` considera a saída perdida se o relógio ficar parado por 1 s.

### Sequência e linha do tempo
- **Com a música tocando, saltos, marcações e correções sempre esperam o compasso.** Só Stop e Pause são imediatos.
- Uma música que não está pronta nunca é pulada, e nada começa sozinho depois de uma parada por falta dela.
- Pistas são ligadas às saídas pelo **nome do arquivo**, nunca pelo índice: um arquivo ausente mandaria a guia ao público.
- A callback avança na fila sozinha. O `Engine` só descobre depois (`Control::sync`), então comandos sobre uma música levam o `SongId` dela.
- O click é uma pista do `Deck` calculada só pela posição da música (`audio/click`), sem estado próprio. O mapa vira uma tabela de batidas fora da callback.
- BPM é sempre em semínimas por minuto. Uma mudança de andamento pode ficar em qualquer pulso; a de fórmula, só no início do compasso. Nas graduais, o BPM varia igualmente a cada segundo, como no Reaper (`gradual_changes_match_reaper`).
- Com mapa de andamento, `hold_bars`, `jump_bars` e `go_to_marker` sem `at` agem no fim do compasso atual e caem em um tempo forte.
- Ordem dos locks: sequência, depois motor. Nunca o contrário.

## 4. Ambiente de Desenvolvimento no Windows
- Requisitos: Visual Studio com C++ (MSVC) e Windows SDK, WebView2, Node >= 22.13, rustup, LLVM **21.x** e SDK do ASIO.
- **LLVM precisa ser 21.x:** o MSVC 14.51 exige Clang 20+, e o `asio-sys` usa bindgen 0.72, com falhas relatadas no Clang 22.
- Variáveis `LIBCLANG_PATH` (pasta da `libclang.dll`) e `CPAL_ASIO_DIR` (pasta do SDK que contém `common/` e `host/`) ficam em `[env]` no `config.toml` do `CARGO_HOME`, nunca no repositório. Sem `CPAL_ASIO_DIR`, o build baixa o SDK para o `%TEMP%`.
- **SDK do ASIO 2.3.5 com `cpal` 0.18.2:** exige `-I<raiz do SDK>` em `CXXFLAGS_x86_64_pc_windows_msvc` e `BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_msvc`, também no `[env]`. Remova quando o `cpal` publicar a correção do [PR #1468](https://github.com/RustAudio/cpal/pull/1468).
- **Não use `[profile.dev.package."*"]`:** ele otimiza também proc-macros e build scripts e torna a compilação muito lenta. Otimize só as crates de áudio, por nome.
- **Poupe o disco C:** — na máquina principal, ferramentas, caches e downloads ficam em `D:\Dev\Ferramentas`. Não instale nada pesado no C:.

## 5. Fluxo de Trabalho Obrigatório para o Agente
- Sempre leia `TASKS.md` antes de iniciar qualquer alteração.
- Trabalhe em **apenas UMA tarefa (`[ ]`) por vez**.
- Não deixe placeholders (`todo!()`, `unimplemented!()`, comentários `// implementar depois`) ou código morto.
- Antes de marcar a tarefa como `[x]` em `TASKS.md`, execute e corrija todos os erros e avisos de:
  - Em `src-tauri`: `cargo fmt --check`, `cargo check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
  - Na raiz: `pnpm check`, `pnpm test`, `pnpm build`.
- Testes automatizados não podem exigir hardware de áudio. O que depende de hardware entra no roteiro de teste manual.
- Teste de estabilidade com uma interface real (`soak_on_real_hardware`, em `audio/engine/output.rs`): `STAGELOCK_DEVICE="asio:<driver>" STAGELOCK_MINUTES=30 cargo test --release -- --ignored --nocapture soak`. Rode-o ao mexer na callback ou atualizar o `cpal`. `STAGELOCK_LOAD=0` desliga o carregamento em paralelo.
- Outros testes manuais: `reopening_real_hardware_does_not_leak` (memória) e `recovery_on_real_hardware`, em `audio/control.rs` (mudar o buffer e desconectar a interface; exige `STAGELOCK_APP`).
- Ao concluir uma tarefa e passar nos testes, pare e reporte o que foi feito e como testar manualmente.

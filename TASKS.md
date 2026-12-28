# TASKS.md — Roteiro de Construção (Fase 1: Core Audio Engine)

## Fase 1: Motor de Áudio Multicanal e Relógio Mestre
- [x] **1.1 Setup Inicial do Projeto Tauri v2 + Rust:**
  - Instalar a toolchain (Rust, LLVM 21.x, SDK do ASIO) fora do disco C:.
  - Inicializar estrutura Tauri v2 com backend Rust e frontend React + TypeScript + Tailwind.
  - Configurar dependências base no `Cargo.toml`: `cpal` (com ASIO), `serde`, `serde_json`, `thiserror`, `tracing` e `hound` (somente testes).
  - Expor comando `engine_info` e testar que ASIO e WASAPI foram compilados no Windows.
  - Garantir que as verificações do `CLAUDE.md`, a janela de desenvolvimento e o build release rodem sem erros.

- [x] **1.2 Enumeração de Dispositivos e Saídas Multicanal:**
  - Criar a thread permanente `audio-control`, dona de todo acesso ao `cpal`.
  - Criar módulo `audio::device` para listar interfaces (ASIO/WASAPI no Windows, CoreAudio no macOS) com ID estável, máximo de canais de saída, sample rates e tamanhos de buffer suportados.
  - Expor comando Tauri `list_audio_devices`. Um driver com defeito não pode impedir a listagem dos demais, e drivers ASIO não são reenumerados com um stream aberto.

- [x] **1.3 Carregamento e Pré-decodificação de Stems (WAV/AIFF/FLAC/MP3 -> PCM f32):**
  - Adicionar `symphonia` (`wav`, `aiff`, `pcm`, `flac`, `mp3`) e `rubato`, com `opt-level = 3` por crate em dev (compilação no Windows já validada).
  - Criar módulo `audio::loader` que lê os arquivos de uma pasta/música, converte para `f32` planar na taxa de amostragem alvo (resampling com `rubato`) e armazena em buffers imutáveis prontos para leitura zero-alocação.
  - Calcular a memória necessária antes de carregar e recusar com erro claro se exceder o orçamento. Informar progresso e permitir cancelamento.
  - Escrever testes unitários: WAV 16/24/32-bit e float, mono e estéreo, AIFF, FLAC, MP3, arquivos corrompidos, duração após resampling e alinhamento entre stems.

- [ ] **1.4a Engine de Playback: Callback, Relógio e Transporte:**
  - Adicionar `rtrb` (compilação no Windows já validada).
  - Criar módulo `audio::engine` usando `cpal` e `rtrb`, com o processamento separado do dispositivo para ser testável sem hardware.
  - Abrir o driver ASIO escolhido pelo nome, sem carregar os anteriores da lista (o `cpal` 0.18.2 os carrega ao procurar um dispositivo; prever um pequeno patch), e informar à `audio-control` quando houver stream ASIO aberto.
  - Manter `AtomicU64` de frames entregues (Master Clock, monotônico) e a posição do transporte, separados.
  - Implementar Play / Pause / Stop / Seek com fades curtos, sem cliques, e converter para o formato nativo do dispositivo.

- [ ] **1.4b Mixer e Roteamento de Saídas:**
  - Por pista: volume (`f32` linear/dB suavizado), mute/solo e roteamento explícito para qualquer par estéreo ou saída mono física (ex: VS L/R nas saídas 1-2, Guia na saída 3, Click na saída 4).
  - Proteger a saída contra clipping e valores inválidos (NaN/infinito). Testar a mixagem para N canais sem hardware.

- [ ] **1.4c Robustez do Motor:**
  - Tratar perda de dispositivo e `StreamInvalidated` com recuperação controlada. Contar xruns.
  - Descartar buffers fora da callback.
  - Validar o processamento com `assert_no_alloc` nos testes (o RTSan não suporta Windows).

- [ ] **1.5 Gerador de Click Sintetizado e Tom de Vida (1 kHz):**
  - Criar módulo `audio::click` que sintetiza o metrônomo (tempo forte e fraco via oscilador/envelope matemático, sem WAV externo) baseado em um mapa com mudanças de BPM/compasso e no Master Clock.
  - Calcular cada batida a partir da posição absoluta, sem acumular erro de arredondamento.
  - Adicionar canal dedicado opcional para **Tom de Vida (senoide contínua de 1 kHz)**, roteável para qualquer saída física, independente do transporte e do mixer, silenciado por watchdog em caso de falha.
  - Escrever testes unitários da precisão dos tempos (inclusive após horas), do tom de 1 kHz e do watchdog.

- [ ] **1.6 Interface Mínima de Teste da Fase 1 (Bancada de Áudio):**
  - Criar uma tela funcional para selecionar a interface de áudio, carregar 3 ou 4 arquivos de teste, rotear cada um para saídas físicas diferentes, ajustar volumes, ativar o Click (BPM) e o Tom de Vida, e testar Play / Pause / Stop / Seek sem engasgos.
  - Exibir medidores de nível, contador de xruns, latência e posição.

- [ ] **1.7 Aceitação da Fase 1 (Critério de Estabilidade):**
  - Rodar 2 horas contínuas em release, sem xruns, com seeks e trocas de música.
  - Desconectar a interface durante a reprodução: o app não pode fechar e o Tom de Vida deve cessar.
  - Registrar interface, driver, buffer e resultado. A Fase 2 só começa após a aprovação.

> **Limite de hardware:** a DUO-CAPTURE EX tem 2 saídas. Validar as saídas 3-4 exige uma interface maior ou, provisoriamente, o ASIO4ALL agregando placas.

---
## Próximas fases (detalhadas após a aprovação da 1.7)
- **Fase 2 — Sincronia de Vídeo:** começa com um spike de `libmpv` em janela nativa no segundo monitor, medindo o desvio em relação ao Master Clock.
- **Fase 3 — Redundância Master/Slave (OSC + MIDI).**
- **Fase 4 — Setlist & UI de Palco:** inclui o pré-carregamento da próxima música.

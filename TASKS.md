# TASKS.md — Roteiro de Construção (Fase 1: Core Audio Engine)

> **Diferencial do produto: Resgate do Cantor.** Corrigir ao vivo, sem quebrar o tempo da banda, quando o cantor perde uma entrada. Aparece em várias tarefas (1.4d, 1.5, 1.6 e Fase 4) e merece ideias novas e testes com músicas e pessoas reais.
> - **Segurar:** ainda não entrou; repetir os compassos atuais até liberar.
> - **Voltar:** entrou atrasado; voltar compassos ou ir para uma marcação.
> - **Avançar:** entrou adiantado ou pulou uma parte; ir para a marcação onde ele está.
> - **Com a música tocando, saltos e correções sempre esperam o compasso**, com emenda sem clique e o click no tempo. Não há opção de executar na hora. Só Stop e Pause são imediatos.
> - Ideias a avaliar na hora de trabalhar nele: botão único "Cantor perdeu", que segura os compassos atuais enquanto o operador decide; tocar no verso ou na marcação na tela para levar a banda até lá; voz na guia avisando a banda; detectar pelo microfone que o cantor não entrou, só como aviso.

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

- [x] **1.4a Engine de Playback: Callback, Relógio e Transporte:**
  - Adicionar `rtrb` (compilação no Windows já validada).
  - Criar módulo `audio::engine` usando `cpal` e `rtrb`, com o processamento separado do dispositivo para ser testável sem hardware.
  - Abrir o driver ASIO escolhido pelo nome, sem carregar os anteriores da lista (o `cpal` 0.18.2 os carrega ao procurar um dispositivo; prever um pequeno patch), e informar à `audio-control` quando houver stream ASIO aberto.
  - Manter `AtomicU64` de frames entregues (Master Clock, monotônico) e a posição do transporte, separados.
  - Implementar Play / Pause / Stop / Seek com fades curtos, sem cliques, e converter para o formato nativo do dispositivo.

- [x] **1.4b Mixer e Roteamento de Saídas:**
  - Por pista: volume (`f32` linear/dB suavizado), mute/solo e roteamento explícito para qualquer par estéreo ou saída mono física (ex: VS L/R nas saídas 1-2, Guia na saída 3, Click na saída 4).
  - Proteger a saída contra clipping e valores inválidos (NaN/infinito). Testar a mixagem para N canais sem hardware.

- [x] **1.4c Robustez do Motor:**
  - Tratar perda de dispositivo e `StreamInvalidated` com recuperação controlada. Contar xruns.
  - Validar o processamento com `assert_no_alloc` nos testes (o RTSan não suporta Windows).
  - Reproduzir a falha [#1432](https://github.com/RustAudio/cpal/issues/1432) (mudar o buffer no painel ASIO com o stream aberto) e corrigi-la na cópia do `cpal`. (Corrigida e validada na DUO-CAPTURE EX. A falha original não foi reproduzida com a versão antiga, para não corromper memória de propósito.)
  - Avaliar a remoção do `Mutex` da callback ASIO no `cpal` e no `asio-sys`. Oferecer as correções ao projeto oficial. (Avaliado: manter o `Mutex`, ver `CLAUDE.md`. Correção da #1432 enviada em 2026-12-29: [PR #1489](https://github.com/RustAudio/cpal/pull/1489).)
  - **Performance:** medir o tempo de cada callback em relação ao prazo do buffer (pior caso e média), sem alocar nem bloquear. Meta: pior caso abaixo de 50% do prazo com 12 stems estéreo e o menor buffer estável da interface.
  - **Travamentos:** um driver que não responde ao abrir ou fechar não pode congelar a UI nem deixar comandos esperando para sempre; responder com erro após um prazo.
  - **Carga durante o show:** carregar a próxima música, com muitos stems e resampling, enquanto a atual toca, sem xruns nem falta de memória.
  - **Memória:** teste que troca de música e reabre a saída centenas de vezes e confirma que a memória volta ao patamar inicial.

- [x] **1.4d Sequência Contínua e Ações na Linha do Tempo:**
  - Fila de próximas músicas dentro do motor. Cada música define o que ocorre no fim: **parar e esperar** (padrão), **seguir direto** (emenda no frame exato) ou **seguir após um tempo**.
  - Pré-carregar quantas músicas couberem no orçamento de RAM, não só a próxima: uma vinheta curta não dá tempo de carregar a seguinte. Se a próxima não estiver pronta, parar em silêncio e avisar, sem engasgar.
  - Ações presas a uma posição da música, executadas pela callback no frame exato, sem comando manual nem MIDI: **parar** e **repetir um trecho** (número fixo de vezes ou até o operador liberar, saindo no fim do trecho). A emenda da repetição não pode gerar clique.
  - Reordenar, inserir ou remover músicas da fila sem afetar a que está tocando.
  - Marcações com nome em cada música (ex.: refrão, final), guardadas com as ações. Pular para uma delas sem clique: de imediato com a música parada, em um ponto agendado com ela tocando.
  - Base do Resgate do Cantor: **salto agendado** (ao chegar em um frame, ir para outro) e **repetição criada durante a música**, ambos com a emenda sem clique.
  - Testar sem hardware: emendas e repetições no frame exato com qualquer tamanho de bloco.

- [x] **1.5 Gerador de Click Sintetizado e Tom de Vida (1 kHz):**
  - Criar módulo `audio::click` que sintetiza o metrônomo (tempo forte e fraco via oscilador/envelope matemático) baseado em um mapa com mudanças de BPM/compasso e no Master Clock.
  - Som de click personalizado, opcional: um arquivo para o tempo forte e outro para o fraco, convertidos para a taxa do dispositivo e carregados na memória antes do Play. Se faltar ou estiver com defeito, avisar e usar o som sintetizado.
  - Cada música tem o próprio mapa, com a posição do primeiro tempo (a gravação pode ter silêncio ou anacruse antes dele). Os stems nunca são esticados: é o click que se ajusta a eles.
  - O mapa aceita mudanças imediatas e graduais de andamento (acelerando/ralentando) dentro da mesma música.
  - Resgate do Cantor: a partir do mapa, encontrar o fim do compasso atual e o destino equivalente do salto, para que o tempo forte caia no lugar certo.
  - Calcular cada batida a partir da posição absoluta, sem acumular erro de arredondamento.
  - O click segue a posição da música: continua no tempo após seek, repetição de trecho e emenda entre músicas.
  - Adicionar canal dedicado opcional para **Tom de Vida (senoide contínua de 1 kHz)**, roteável para qualquer saída física, independente do transporte e do mixer, silenciado por watchdog em caso de falha.
  - Escrever testes unitários da precisão dos tempos (inclusive após horas), do tom de 1 kHz e do watchdog.

- [ ] **1.6 Interface Mínima de Teste da Fase 1 (Bancada de Áudio):**
  - Criar uma tela funcional para selecionar a interface de áudio, carregar 3 ou 4 arquivos de teste, rotear cada um para saídas físicas diferentes, ajustar volumes, ativar o Click (BPM) e o Tom de Vida, e testar Play / Pause / Stop / Seek sem engasgos.
  - Resgate do Cantor: botões simples de Segurar, Voltar e Avançar, para experimentar com uma música real e medir o tempo entre o aperto e a correção.
  - Exibir medidores de nível, contador de xruns, latência e posição.
  - Avisar o operador para não abrir o painel do driver durante o show: cada confirmação corta o som por cerca de 1 s e deixa a música pausada (no painel da Roland, Aplicar e OK contam como duas).
  - Nenhuma operação (carregar, listar, abrir interface) pode congelar a tela. Travar ou recarregar a UI de propósito não pode interromper o áudio.

- [ ] **1.7 Aceitação da Fase 1 (Critério de Estabilidade):**
  - Rodar 2 horas contínuas em release, sem xruns, com seeks e trocas de música.
  - Repetir um trecho com CPU e disco sob carga. O uso de memória, do app e do WebView, não pode crescer ao longo do teste.
  - Desconectar a interface durante a reprodução: o app não pode fechar e o Tom de Vida deve cessar.
  - Registrar interface, driver, buffer e resultado. A Fase 2 só começa após a aprovação.

> **Tom de Vida:** ainda não validado com um chaveador real, por falta de equipamento. Antes de confiar nele em um show, calibrar o nível (sugestão: -12 dBFS) e, com ele ligado, encerrar o processo à força: alguns drivers podem repetir o último buffer em vez de silenciar.

> **macOS:** manter a tela acesa com a saída aberta só funciona no Windows (`audio/awake.rs`). Implementar e testar quando houver um Mac disponível.

> **Saídas 3-4:** a DUO-CAPTURE EX tem 2 saídas. O ASIO4ALL abriu com 16 e rodou 1 minuto sem erros (2026-12-28). Falta confirmar de ouvido, até a 1.7, que cada saída toca no conector certo.

---
## Próximas fases (detalhadas após a aprovação da 1.7)
- **Fase 2 — Sincronia de Vídeo:** começa com um spike de `libmpv` em janela nativa no segundo monitor, medindo o desvio em relação ao Master Clock.
- **Fase 3 — Redundância Master/Slave (OSC + MIDI).**
- **Fase 4 — Setlist & UI de Palco:** inclui o pré-carregamento da próxima música.
  - O show é uma setlist, não uma linha do tempo única: trocar a ordem ou inserir músicas é arrastar um item.
  - Salvar e abrir a sequência em arquivo: ordem, pastas, saídas e volumes das pistas, ações, marcações e o que ocorre no fim de cada música. Fechar o app não pode perder o show.
  - Cada música tem sua linha do tempo, com marcadores de ações (parar, repetir trecho) e envelope de andamento editável, ajustados à grade de compassos.
  - Botões e atalhos para pular direto a uma marcação (refrão, final). Com a música tocando, sempre no fim do compasso atual (depende do mapa da 1.5).
  - Resgate do Cantor: botões definitivos, atalhos e pedal. Avaliar as ideias do topo deste arquivo e como desfazer uma correção errada.
  - Ideia sem compromisso: ação de salto automático para uma marcação.
  - O tamanho do show não pode ser limitado pela RAM: só ficam na memória a música ativa e as próximas que couberem.
  - Conferência do show inteiro ao abrir a setlist: arquivos ausentes, corrompidos ou não suportados, e músicas que não cabem na memória, avisados antes do palco.
  - Mudança de ordem ao vivo: medir o tempo de carregar uma música fora da sequência e, se for alto, guardar em disco uma versão já convertida.

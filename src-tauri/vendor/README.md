# Dependências modificadas

## cpal 0.18.2 (Apache-2.0)

Cópia do pacote publicado no crates.io, ativada por `[patch.crates-io]` no `Cargo.toml`.

**Motivos:**

- Ao procurar um dispositivo ASIO pelo ID, o `cpal` carrega todos os drivers anteriores da lista. Um
  deles com defeito poderia travar ou derrubar o app.
- [#1432](https://github.com/RustAudio/cpal/issues/1432): ao mudar o buffer no painel do driver, o
  `cpal` passava a escrever além do fim dos buffers, o que podia derrubar o processo.

**Alterações** (marcadas com `StageLock patch` no código):

- `src/host/asio/mod.rs`: `device_by_id` próprio, que carrega só o driver pedido.
- `src/host/asio/device.rs`: `Device::by_name` e `Device::from_driver`, este extraído de
  `Devices::next` sem mudar o comportamento.
- `src/host/asio/stream.rs`: `kAsioBufferSizeChange` não é mais anunciado e, se chegar, vira
  `StreamInvalidated`. As callbacks não redimensionam mais o buffer.
- `Cargo.toml`: exemplos removidos, assim como os arquivos que não participam do build.

**Quando remover:** quando uma versão publicada do `cpal` abrir drivers ASIO pelo nome sem carregar
os demais e corrigir a #1432 (correção enviada no [PR #1489](https://github.com/RustAudio/cpal/pull/1489)).

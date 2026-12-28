# Dependências modificadas

## cpal 0.18.2 (Apache-2.0)

Cópia do pacote publicado no crates.io, ativada por `[patch.crates-io]` no `Cargo.toml`.

**Motivo:** ao procurar um dispositivo ASIO pelo ID, o `cpal` carrega todos os drivers anteriores
da lista. Um deles com defeito poderia travar ou derrubar o app.

**Alterações** (marcadas com `StageLock patch` no código):

- `src/host/asio/mod.rs`: `device_by_id` próprio, que carrega só o driver pedido.
- `src/host/asio/device.rs`: `Device::by_name` e `Device::from_driver`, este extraído de
  `Devices::next` sem mudar o comportamento.
- `Cargo.toml`: exemplos removidos, assim como os arquivos que não participam do build.

**Quando remover:** quando uma versão publicada do `cpal` abrir drivers ASIO pelo nome sem carregar
os demais.

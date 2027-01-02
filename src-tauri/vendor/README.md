# Modified dependencies

## cpal 0.18.2 (Apache-2.0)

Copy of the package published on crates.io, enabled by `[patch.crates-io]` in `Cargo.toml`.

**Reasons:**

- When looking up an ASIO device by ID, `cpal` loads every driver listed before it. A faulty one
  could hang or crash the app.
- [#1432](https://github.com/RustAudio/cpal/issues/1432): when the buffer was changed in the driver
  panel, `cpal` started writing past the end of the buffers, which could crash the process.
- `pause` leaves the driver running, and the one of the Roland DUO-CAPTURE EX refuses changes in its
  panel while it runs.

**Changes** (marked with `StageLock patch` in the code):

- `src/host/asio/mod.rs`: its own `device_by_id`, which loads only the requested driver.
- `src/host/asio/device.rs`: `Device::by_name` and `Device::from_driver`, the latter extracted from
  `Devices::next` without changing its behavior.
- `src/host/asio/stream.rs`: `kAsioBufferSizeChange` is no longer advertised and, if it arrives,
  becomes `StreamInvalidated`. The callbacks no longer resize the buffer.
- `src/host/asio/stream.rs`: `Stream::stop_driver`, used while the panel of the driver is open.
- `Cargo.toml`: examples removed, along with the files that take no part in the build.

**When to remove:** when a published version of `cpal` opens ASIO drivers by name without loading
the others, can stop the driver and fixes #1432 (fix submitted in [PR #1489](https://github.com/RustAudio/cpal/pull/1489)).

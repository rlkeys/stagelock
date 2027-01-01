//! Audio engine.

#[cfg(windows)]
mod asio_panel;
#[cfg(windows)]
pub mod asio_probe;
#[cfg(windows)]
mod asio_sdk;
mod awake;
pub mod click;
#[cfg(windows)]
pub mod console;
pub mod control;
pub mod device;
pub mod engine;
pub mod loader;
pub mod sequence;
pub mod watchdog;

use serde::Serialize;

/// Static engine information, shown by the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub version: &'static str,
    /// Audio backends available on this system (e.g. ASIO, WASAPI, CoreAudio).
    pub audio_hosts: Vec<&'static str>,
}

impl EngineInfo {
    /// Only checks which backends exist; opens no drivers or devices.
    pub fn collect() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            audio_hosts: cpal::available_hosts()
                .into_iter()
                .map(|host| host.name())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_build_includes_asio_and_wasapi() {
        let hosts = cpal::available_hosts();

        assert!(hosts.contains(&cpal::HostId::Asio), "hosts: {hosts:?}");
        assert!(hosts.contains(&cpal::HostId::Wasapi), "hosts: {hosts:?}");
    }

    #[test]
    fn serializes_with_the_field_names_used_by_the_ui() {
        let info = EngineInfo {
            version: "1.2.3",
            audio_hosts: vec!["ASIO"],
        };

        assert_eq!(
            serde_json::to_value(info).expect("EngineInfo is serializable"),
            serde_json::json!({ "version": "1.2.3", "audioHosts": ["ASIO"] })
        );
    }
}

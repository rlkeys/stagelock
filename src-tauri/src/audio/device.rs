//! Description of audio interfaces and enumeration of the system backends (WASAPI, CoreAudio).
//!
//! On Windows, ASIO drivers are queried by `asio_probe`, outside this process.

use std::panic::{AssertUnwindSafe, catch_unwind};

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{DeviceDirection, HostId, SupportedBufferSize, SupportedStreamConfigRange};
use serde::{Deserialize, Serialize};

use crate::message::{Explain, Message};

/// Rates offered for shows; the others that drivers advertise are of no use to the engine.
pub const SHOW_SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Buffer sizes in frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferSizeRange {
    pub min: u32,
    pub max: u32,
    /// Reported only by ASIO.
    pub preferred: Option<u32>,
    /// Reported only by ASIO, when the driver accepts sizes in regular steps.
    pub step: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevice {
    /// Stable between runs; it is the text form of `cpal::DeviceId`.
    pub id: String,
    pub name: String,
    pub host: &'static str,
    /// Zero if only the name is known, as of an ASIO driver that was not queried.
    pub max_output_channels: u16,
    /// Empty if only the name is known.
    pub sample_rates: Vec<u32>,
    pub default_sample_rate: Option<u32>,
    /// Limits at the default rate. On WASAPI they vary with the rate.
    pub buffer_size: Option<BufferSizeRange>,
}

/// Failure that prevented querying a device or an entire backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceIssue {
    pub host: &'static str,
    pub device: Option<String>,
    pub message: Message,
}

/// Why an ASIO driver cannot be used. Also sent by the helper process that queries it.
/// What a driver tells about its outputs before being opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputDetails {
    /// In order.
    pub names: Vec<String>,
    pub sample_rates: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum DriverError {
    #[error("could not start the query: {0}")]
    Spawn(String),
    #[error("the driver did not respond within {0} s")]
    Timeout(u64),
    #[error("the driver failed during the query ({0})")]
    Crashed(String),
    #[error("the interface is off or disconnected")]
    NotPresent,
    #[error("the driver could not be loaded: {0}")]
    Load(String),
    #[error("the driver gave an invalid reply: {0}")]
    Reply(String),
    #[error("unsupported sample format: {0}")]
    Format(String),
    #[error("the driver has no audio outputs")]
    NoOutputs,
    #[error("the driver has no panel of its own")]
    NoPanel,
}

impl Explain for DriverError {
    fn explain(&self) -> Message {
        match self {
            Self::Spawn(detail) => Message::new("driver.spawn", self).with("detail", detail),
            Self::Timeout(seconds) => Message::new("driver.timeout", self).with("seconds", seconds),
            Self::Crashed(detail) => Message::new("driver.crashed", self).with("detail", detail),
            Self::NotPresent => Message::new("driver.notPresent", self),
            Self::Load(detail) => Message::new("driver.load", self).with("detail", detail),
            Self::Reply(detail) => Message::new("driver.reply", self).with("detail", detail),
            Self::Format(format) => Message::new("driver.format", self).with("format", format),
            Self::NoOutputs => Message::new("driver.noOutputs", self),
            Self::NoPanel => Message::new("driver.noPanel", self),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceList {
    pub devices: Vec<OutputDevice>,
    pub issues: Vec<DeviceIssue>,
}

impl DeviceList {
    pub fn append(&mut self, mut other: Self) {
        self.devices.append(&mut other.devices);
        self.issues.append(&mut other.issues);
    }
}

/// Lists the outputs of a `cpal` backend. Do not use with ASIO: it would load the drivers into the
/// app.
pub fn list_host(host_id: HostId) -> DeviceList {
    let host = host_id.name();
    let devices = catch_unwind(|| cpal::host_from_id(host_id).and_then(|host| host.devices()));

    match devices {
        Ok(Ok(devices)) => scan(host, devices, |device| probe(host, device)),
        Ok(Err(error)) => backend_failure(host, system_error(&error)),
        Err(_) => backend_failure(
            host,
            Message::new(
                "devices.listFailed",
                "internal failure while listing the devices",
            ),
        ),
    }
}

fn system_error(error: &cpal::Error) -> Message {
    Message::new("devices.system", error).with("detail", error.to_string())
}

fn backend_failure(host: &'static str, message: Message) -> DeviceList {
    DeviceList {
        devices: Vec::new(),
        issues: vec![DeviceIssue {
            host,
            device: None,
            message,
        }],
    }
}

/// Queries each device in isolation. `cpal` may panic if one of them is removed during the listing.
fn scan<D>(
    host: &'static str,
    mut devices: impl Iterator<Item = D>,
    probe: impl Fn(&D) -> Result<Option<OutputDevice>, DeviceIssue>,
) -> DeviceList {
    let mut list = DeviceList::default();
    loop {
        let device = match catch_unwind(AssertUnwindSafe(|| devices.next())) {
            Ok(Some(device)) => device,
            Ok(None) => return list,
            // The iterator may not have advanced: insisting could repeat the failure forever.
            Err(_) => {
                list.append(backend_failure(
                    host,
                    Message::new(
                        "devices.interrupted",
                        "the listing was interrupted; refresh to try again",
                    ),
                ));
                return list;
            }
        };
        match catch_unwind(AssertUnwindSafe(|| probe(&device))) {
            Ok(Ok(Some(output))) => list.devices.push(output),
            Ok(Ok(None)) => {}
            Ok(Err(issue)) => list.issues.push(issue),
            Err(_) => list.issues.push(DeviceIssue {
                host,
                device: None,
                message: Message::new(
                    "devices.queryFailed",
                    "internal failure while querying a device",
                ),
            }),
        }
    }
}

/// Returns `None` for input-only devices.
fn probe(host: &'static str, device: &cpal::Device) -> Result<Option<OutputDevice>, DeviceIssue> {
    let issue = |name: Option<&str>, error: cpal::Error| DeviceIssue {
        host,
        device: name.map(str::to_owned),
        message: system_error(&error),
    };

    let description = device.description().map_err(|error| issue(None, error))?;
    if description.direction() == DeviceDirection::Input {
        return Ok(None);
    }
    let name = description.name();
    let fail = |error| issue(Some(name), error);

    let ranges: Vec<_> = device.supported_output_configs().map_err(fail)?.collect();
    if ranges.is_empty() {
        return Ok(None);
    }
    let default = device.default_output_config().map_err(fail)?;
    let id = device.id().map_err(fail)?;

    Ok(Some(OutputDevice {
        id: id.to_string(),
        name: name.to_owned(),
        host,
        max_output_channels: max_channels(&ranges),
        sample_rates: show_rates(&ranges),
        default_sample_rate: known_rate(default.sample_rate()),
        buffer_size: buffer_range(default.buffer_size()),
    }))
}

fn max_channels(ranges: &[SupportedStreamConfigRange]) -> u16 {
    ranges.iter().map(|r| r.channels()).max().unwrap_or(0)
}

fn show_rates(ranges: &[SupportedStreamConfigRange]) -> Vec<u32> {
    SHOW_SAMPLE_RATES
        .into_iter()
        .filter(|rate| {
            ranges
                .iter()
                .any(|r| (r.min_sample_rate()..=r.max_sample_rate()).contains(rate))
        })
        .collect()
}

/// Some drivers report a rate of zero while there is no active stream.
pub fn known_rate(rate: u32) -> Option<u32> {
    (rate > 0).then_some(rate)
}

fn buffer_range(size: &SupportedBufferSize) -> Option<BufferSizeRange> {
    match *size {
        SupportedBufferSize::Range { min, max } => Some(BufferSizeRange {
            min,
            max,
            preferred: None,
            step: None,
        }),
        SupportedBufferSize::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SampleFormat;

    fn range(channels: u16, min: u32, max: u32) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            min,
            max,
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    fn output(name: &str) -> OutputDevice {
        OutputDevice {
            id: format!("test:{name}"),
            name: name.into(),
            host: "Test",
            max_output_channels: 12,
            sample_rates: vec![48_000],
            default_sample_rate: None,
            buffer_size: None,
        }
    }

    fn names(list: &DeviceList) -> Vec<&str> {
        list.devices.iter().map(|d| d.name.as_str()).collect()
    }

    #[test]
    fn reports_the_largest_channel_count() {
        let ranges = [range(2, 48_000, 48_000), range(12, 48_000, 48_000)];

        assert_eq!(max_channels(&ranges), 12);
        assert_eq!(max_channels(&[]), 0);
    }

    #[test]
    fn keeps_only_show_rates_and_expands_continuous_ranges() {
        let discrete = [
            range(2, 8_000, 8_000),
            range(2, 48_000, 48_000),
            range(2, 44_100, 44_100),
            range(1, 48_000, 48_000),
        ];

        assert_eq!(show_rates(&discrete), [44_100, 48_000]);
        assert_eq!(
            show_rates(&[range(2, 44_100, 96_000)]),
            [44_100, 48_000, 88_200, 96_000]
        );
        assert!(show_rates(&[]).is_empty());
    }

    #[test]
    fn unknown_values_are_not_reported_as_numbers() {
        assert_eq!(known_rate(0), None);
        assert_eq!(known_rate(48_000), Some(48_000));
        assert_eq!(buffer_range(&SupportedBufferSize::Unknown), None);
    }

    #[test]
    fn a_faulty_device_does_not_hide_the_others() {
        let list = scan(
            "Test",
            ["a", "error", "panic", "input", "b"].iter(),
            |d| match **d {
                "error" => Err(DeviceIssue {
                    host: "Test",
                    device: Some("error".into()),
                    message: Message::new("test.busy", "busy"),
                }),
                "panic" => panic!("device removed"),
                "input" => Ok(None),
                name => Ok(Some(output(name))),
            },
        );

        assert_eq!(names(&list), ["a", "b"]);
        assert_eq!(list.issues.len(), 2);
    }

    #[test]
    fn a_panicking_iterator_ends_the_scan_and_keeps_what_was_found() {
        let mut found = false;
        let devices = std::iter::from_fn(|| {
            assert!(!found, "always fails after the first one");
            found = true;
            Some("a")
        });

        let list = scan("Test", devices, |name| Ok(Some(output(name))));

        assert_eq!(names(&list), ["a"]);
        assert_eq!(list.issues.len(), 1);
    }

    #[test]
    fn serializes_with_the_field_names_used_by_the_ui() {
        let mut device = output("x");
        device.buffer_size = Some(BufferSizeRange {
            min: 64,
            max: 1024,
            preferred: Some(256),
            step: None,
        });
        let list = DeviceList {
            devices: vec![device],
            issues: vec![DeviceIssue {
                host: "ASIO",
                device: None,
                message: Message::new("test.failed", "failed"),
            }],
        };

        assert_eq!(
            serde_json::to_value(list).expect("DeviceList is serializable"),
            serde_json::json!({
                "devices": [{
                    "id": "test:x",
                    "name": "x",
                    "host": "Test",
                    "maxOutputChannels": 12,
                    "sampleRates": [48_000],
                    "defaultSampleRate": null,
                    "bufferSize": { "min": 64, "max": 1024, "preferred": 256, "step": null }
                }],
                "issues": [{ "host": "ASIO", "device": null, "message": {
                    "code": "test.failed", "params": {}, "text": "failed"
                } }]
            })
        );
    }
}

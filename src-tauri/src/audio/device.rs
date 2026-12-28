//! Descrição das interfaces de áudio e enumeração dos backends do sistema (WASAPI, CoreAudio).
//!
//! No Windows, os drivers ASIO são consultados por `asio_probe`, fora deste processo.

use std::panic::{AssertUnwindSafe, catch_unwind};

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{DeviceDirection, HostId, SupportedBufferSize, SupportedStreamConfigRange};
use serde::Serialize;

/// Taxas oferecidas para shows; as demais que os drivers anunciam não interessam ao motor.
pub const SHOW_SAMPLE_RATES: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];

/// Tamanhos de buffer em frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BufferSizeRange {
    pub min: u32,
    pub max: u32,
    /// Informado apenas pelo ASIO.
    pub preferred: Option<u32>,
    /// Informado apenas pelo ASIO, quando o driver aceita tamanhos em passos regulares.
    pub step: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevice {
    /// Estável entre execuções; é a forma textual de `cpal::DeviceId`.
    pub id: String,
    pub name: String,
    pub host: &'static str,
    pub max_output_channels: u16,
    pub sample_rates: Vec<u32>,
    pub default_sample_rate: Option<u32>,
    /// Limites na taxa padrão. No WASAPI, variam com a taxa.
    pub buffer_size: Option<BufferSizeRange>,
}

/// Falha que impediu a consulta de um dispositivo ou de um backend inteiro.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceIssue {
    pub host: &'static str,
    pub device: Option<String>,
    pub message: String,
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

/// Lista as saídas de um backend do `cpal`. Não usar com ASIO: carregaria os drivers no app.
pub fn list_host(host_id: HostId) -> DeviceList {
    let host = host_id.name();
    let devices = catch_unwind(|| cpal::host_from_id(host_id).and_then(|host| host.devices()));

    match devices {
        Ok(Ok(devices)) => scan(host, devices, |device| probe(host, device)),
        Ok(Err(error)) => backend_failure(host, error.to_string()),
        Err(_) => backend_failure(host, "falha interna ao listar os dispositivos".into()),
    }
}

fn backend_failure(host: &'static str, message: String) -> DeviceList {
    DeviceList {
        devices: Vec::new(),
        issues: vec![DeviceIssue {
            host,
            device: None,
            message,
        }],
    }
}

/// Consulta cada dispositivo isoladamente. O `cpal` pode entrar em panic se um deles for removido
/// durante a listagem.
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
            // O iterador pode não ter avançado: insistir poderia repetir a falha para sempre.
            Err(_) => {
                list.append(backend_failure(
                    host,
                    "a listagem foi interrompida; atualize para tentar de novo".into(),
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
                message: "falha interna ao consultar um dispositivo".into(),
            }),
        }
    }
}

/// Devolve `None` para dispositivos só de entrada.
fn probe(host: &'static str, device: &cpal::Device) -> Result<Option<OutputDevice>, DeviceIssue> {
    let issue = |name: Option<&str>, error: cpal::Error| DeviceIssue {
        host,
        device: name.map(str::to_owned),
        message: error.to_string(),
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

/// Alguns drivers informam taxa zero enquanto não há stream ativo.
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
            id: format!("teste:{name}"),
            name: name.into(),
            host: "Teste",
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
            "Teste",
            ["a", "erro", "panic", "entrada", "b"].iter(),
            |d| match **d {
                "erro" => Err(DeviceIssue {
                    host: "Teste",
                    device: Some("erro".into()),
                    message: "ocupado".into(),
                }),
                "panic" => panic!("dispositivo removido"),
                "entrada" => Ok(None),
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
            assert!(!found, "sempre falha após o primeiro");
            found = true;
            Some("a")
        });

        let list = scan("Teste", devices, |name| Ok(Some(output(name))));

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
                message: "falhou".into(),
            }],
        };

        assert_eq!(
            serde_json::to_value(list).expect("DeviceList é serializável"),
            serde_json::json!({
                "devices": [{
                    "id": "teste:x",
                    "name": "x",
                    "host": "Teste",
                    "maxOutputChannels": 12,
                    "sampleRates": [48_000],
                    "defaultSampleRate": null,
                    "bufferSize": { "min": 64, "max": 1024, "preferred": 256, "step": null }
                }],
                "issues": [{ "host": "ASIO", "device": null, "message": "falhou" }]
            })
        );
    }
}

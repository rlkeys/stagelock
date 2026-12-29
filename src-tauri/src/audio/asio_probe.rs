//! Consulta de drivers ASIO em processos auxiliares.
//!
//! Drivers ASIO são DLLs de terceiros carregadas no processo que os consulta. Um driver com
//! defeito pode travar ou derrubar esse processo; por isso cada um é consultado em uma cópia
//! descartável deste executável, iniciada com `--asio-probe <driver>`.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use asio_sys::{AsioSampleType, BufferPreference};
use cpal::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use super::device::{
    BufferSizeRange, DeviceIssue, DeviceList, OutputDevice, SHOW_SAMPLE_RATES, known_rate,
};

const PROBE_ARG: &str = "--asio-probe";
/// Separa a resposta de qualquer texto que o driver escreva na saída padrão.
const REPLY_MARKER: &str = "@@stagelock-asio-probe@@";
const REPLY_TIMEOUT: Duration = Duration::from_secs(8);
/// Prazo para o driver ser descarregado depois de responder.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DriverReport {
    output_channels: u16,
    sample_rates: Vec<u32>,
    current_sample_rate: u32,
    buffer_min: u32,
    buffer_max: u32,
    buffer_preferred: u32,
    buffer_step: Option<u32>,
}

type Reply = Result<DriverReport, String>;

/// Lista todos os drivers ASIO instalados, consultando um por vez.
pub fn list_drivers() -> DeviceList {
    // Lê apenas o registro do Windows; não carrega drivers.
    let names = asio_sys::Asio::new().driver_names();
    collect(names, probe_driver)
}

/// Verifica se o driver carrega e responde antes de abri-lo no app, onde uma falha não teria volta.
pub fn check_driver(name: &str) -> Result<(), String> {
    match probe_driver(name)? {
        report if report.output_channels == 0 => Err("o driver não tem saídas de áudio".into()),
        _ => Ok(()),
    }
}

#[cfg(not(test))]
fn app_executable() -> std::io::Result<std::path::PathBuf> {
    std::env::current_exe()
}

/// O executável dos testes não atende a consultas: os testes com hardware informam o do app.
#[cfg(test)]
fn app_executable() -> std::io::Result<std::path::PathBuf> {
    std::env::var_os("STAGELOCK_APP")
        .map(Into::into)
        .ok_or_else(|| std::io::Error::other("defina STAGELOCK_APP"))
}

fn probe_driver(name: &str) -> Reply {
    let exe =
        app_executable().map_err(|error| format!("executável do app não encontrado: {error}"))?;
    let mut command = Command::new(exe);
    command.arg(PROBE_ARG).arg(name);
    query(command, REPLY_TIMEOUT)
}

fn collect(names: Vec<String>, query: impl Fn(&str) -> Reply) -> DeviceList {
    let host = HostId::Asio.name();
    let mut list = DeviceList::default();
    for name in names {
        match query(&name) {
            Ok(report) if report.output_channels == 0 => {}
            Ok(report) => list.devices.push(OutputDevice {
                id: DeviceId::new(HostId::Asio, &name).to_string(),
                name,
                host,
                max_output_channels: report.output_channels,
                sample_rates: report.sample_rates,
                default_sample_rate: known_rate(report.current_sample_rate),
                buffer_size: Some(BufferSizeRange {
                    min: report.buffer_min,
                    max: report.buffer_max,
                    preferred: Some(report.buffer_preferred),
                    step: report.buffer_step,
                }),
            }),
            Err(message) => list.issues.push(DeviceIssue {
                host,
                device: Some(name),
                message,
            }),
        }
    }
    list
}

fn query(mut command: Command, timeout: Duration) -> Reply {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|error| format!("não foi possível iniciar a consulta: {error}"))?;

    let (sender, receiver) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        // Leitura em thread própria porque um pipe não aceita prazo. Ela termina com o auxiliar.
        thread::spawn(move || {
            if let Some(reply) = find_reply(stdout) {
                // O receptor pode já ter desistido por prazo.
                let _ = sender.send(reply);
            }
        });
    }

    let reply = receiver.recv_timeout(timeout);
    let exit = wait_or_kill(&mut child, EXIT_TIMEOUT, reply.is_ok());
    match reply {
        Ok(reply) => reply,
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "o driver não respondeu em {} s",
            timeout.as_secs_f32()
        )),
        Err(RecvTimeoutError::Disconnected) => Err(match exit {
            Some(status) => format!("o driver falhou durante a consulta ({status})"),
            None => "o driver falhou durante a consulta".into(),
        }),
    }
}

/// Encerra o auxiliar que não sair sozinho. Não espera após encerrar: um processo preso no kernel
/// bloquearia a `audio-control`.
fn wait_or_kill(
    child: &mut Child,
    timeout: Duration,
    replied: bool,
) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) | Err(_) => break,
        }
    }
    tracing::warn!(replied, "encerrando consulta ASIO que não terminou");
    if let Err(error) = child.kill() {
        tracing::warn!(%error, "não foi possível encerrar a consulta ASIO");
    }
    None
}

/// `None` se a saída terminar sem resposta.
fn find_reply(stdout: impl Read) -> Option<Reply> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).ok()? > 0 {
        // Drivers podem escrever texto fora de UTF-8.
        let text = String::from_utf8_lossy(&line);
        if let Some((_, json)) = text.split_once(REPLY_MARKER) {
            return Some(
                serde_json::from_str(json)
                    .unwrap_or_else(|error| Err(format!("resposta inválida: {error}"))),
            );
        }
        line.clear();
    }
    None
}

/// Se este processo foi iniciado como auxiliar, atende à consulta e devolve `true`.
pub fn run_if_requested() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(PROBE_ARG) {
        return false;
    }
    let Some(name) = args.next() else {
        return true;
    };

    let asio = asio_sys::Asio::new();
    let loaded = asio
        .load_driver(&name)
        .map_err(|error| format!("o driver não pôde ser carregado: {error}"));
    // Responde antes de descarregar o driver, que também pode falhar nesse momento.
    send_reply(&loaded.as_ref().map_err(Clone::clone).and_then(inspect));
    true
}

fn send_reply(reply: &Reply) {
    if let Ok(json) = serde_json::to_string(reply) {
        let mut stdout = std::io::stdout().lock();
        // Sem o app do outro lado não há a quem relatar a falha.
        let _ = writeln!(stdout, "\n{REPLY_MARKER}{json}").and_then(|()| stdout.flush());
    }
}

fn inspect(driver: &asio_sys::Driver) -> Reply {
    let channels = driver
        .channels()
        .map_err(|error| format!("canais indisponíveis: {error}"))?;
    let buffer = driver
        .buffersize_range()
        .map_err(|error| format!("tamanhos de buffer indisponíveis: {error}"))?;
    if channels.outs > 0 {
        let format = driver
            .output_data_type()
            .map_err(|error| format!("formato de amostra indisponível: {error}"))?;
        if !is_playable(&format) {
            return Err(format!("formato de amostra não suportado: {format:?}"));
        }
    }
    let (preferred, step) = match buffer.preferred {
        BufferPreference::Only(size) | BufferPreference::Preferred(size) => (size, None),
        BufferPreference::Stepped { preferred, step } => (preferred, Some(step)),
    };
    let frames = |size: i32| {
        u32::try_from(size).map_err(|_| format!("o driver informou um buffer inválido: {size}"))
    };

    Ok(DriverReport {
        output_channels: u16::try_from(channels.outs)
            .map_err(|_| format!("número de saídas inválido: {}", channels.outs))?,
        sample_rates: SHOW_SAMPLE_RATES
            .into_iter()
            .filter(|&rate| driver.can_sample_rate(rate.into()).unwrap_or(false))
            .collect(),
        current_sample_rate: driver.sample_rate().unwrap_or(0.0).round() as u32,
        buffer_min: frames(buffer.min)?,
        buffer_max: frames(buffer.max)?,
        buffer_preferred: preferred,
        buffer_step: step,
    })
}

/// Formatos que o backend ASIO do `cpal` sabe reproduzir.
fn is_playable(format: &AsioSampleType) -> bool {
    use AsioSampleType::*;
    matches!(
        format,
        ASIOSTInt16MSB
            | ASIOSTInt16LSB
            | ASIOSTInt24MSB
            | ASIOSTInt24LSB
            | ASIOSTInt32MSB
            | ASIOSTInt32LSB
            | ASIOSTFloat32MSB
            | ASIOSTFloat32LSB
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_ENV: &str = "STAGELOCK_FAKE_ASIO_DRIVER";

    fn report() -> DriverReport {
        DriverReport {
            output_channels: 4,
            sample_rates: vec![44_100, 48_000],
            current_sample_rate: 48_000,
            buffer_min: 64,
            buffer_max: 1024,
            buffer_preferred: 256,
            buffer_step: Some(64),
        }
    }

    /// Não é um teste em si: é o processo auxiliar simulado, iniciado por `fake_driver`.
    #[test]
    fn fake_driver_process() {
        let Ok(behavior) = std::env::var(FAKE_ENV) else {
            return;
        };
        match behavior.as_str() {
            "ok" => {
                print!("texto do driver");
                send_reply(&Ok(report()));
            }
            "trava" => thread::sleep(Duration::from_secs(60)),
            "trava ao sair" => {
                send_reply(&Ok(report()));
                thread::sleep(Duration::from_secs(60));
            }
            "cai" => std::process::abort(),
            "json inválido" => println!("{REPLY_MARKER}{{"),
            other => send_reply(&Err(format!("erro de {other}"))),
        }
    }

    fn fake_driver(behavior: &str, timeout: Duration) -> Reply {
        let mut command = Command::new(std::env::current_exe().expect("executável de teste"));
        command
            .args([
                "--exact",
                "audio::asio_probe::tests::fake_driver_process",
                "--nocapture",
            ])
            .env(FAKE_ENV, behavior);
        query(command, timeout)
    }

    #[test]
    fn reads_the_reply_among_driver_output() {
        assert_eq!(fake_driver("ok", REPLY_TIMEOUT), Ok(report()));
    }

    #[test]
    fn a_hung_driver_is_abandoned_at_the_deadline() {
        let start = Instant::now();

        let error = fake_driver("trava", Duration::from_millis(500)).expect_err("deve expirar");

        assert!(error.contains("não respondeu"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_driver_that_hangs_on_unload_is_still_listed() {
        assert_eq!(fake_driver("trava ao sair", REPLY_TIMEOUT), Ok(report()));
    }

    #[test]
    fn faulty_drivers_are_named_and_do_not_hide_the_others() {
        let names = ["cai", "json inválido", "recusa", "ok"];

        let list = collect(names.map(String::from).to_vec(), |name| {
            fake_driver(name, REPLY_TIMEOUT)
        });

        let failed: Vec<_> = list.issues.iter().map(|i| i.device.as_deref()).collect();
        assert_eq!(failed, [Some("cai"), Some("json inválido"), Some("recusa")]);
        assert!(list.issues[0].message.contains("falhou"), "{list:?}");
        assert!(list.issues[1].message.contains("inválida"), "{list:?}");
        assert_eq!(list.issues[2].message, "erro de recusa");
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.devices[0].id, "asio:ok");
        assert_eq!(list.devices[0].max_output_channels, 4);
    }

    #[test]
    fn input_only_drivers_are_skipped() {
        let list = collect(vec!["entrada".into()], |_| {
            Ok(DriverReport {
                output_channels: 0,
                ..report()
            })
        });

        assert_eq!(list, DeviceList::default());
    }
}

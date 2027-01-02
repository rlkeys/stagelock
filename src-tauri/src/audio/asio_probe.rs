//! Queries ASIO drivers in helper processes.
//!
//! ASIO drivers are third-party DLLs loaded into the process that queries them. A faulty driver can
//! hang or crash that process, so each one is queried in a disposable copy of this executable,
//! started with `--asio-probe <driver>`.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use asio_sys::{AsioError, AsioSampleType, BufferPreference, LoadDriverError};
use cpal::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use super::asio_sdk;
use super::device::{
    BufferSizeRange, DeviceIssue, DeviceList, DriverError, OutputDetails, OutputDevice,
    SHOW_SAMPLE_RATES, known_rate,
};

const PROBE_ARG: &str = "--asio-probe";
/// Separates the reply from any text the driver writes to standard output.
const REPLY_MARKER: &str = "@@stagelock-asio-probe@@";
const REPLY_TIMEOUT: Duration = Duration::from_secs(8);
/// Time limit for the driver to unload after replying.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DriverReport {
    output_channels: u16,
    output_names: Vec<String>,
    sample_rates: Vec<u32>,
    current_sample_rate: u32,
    buffer_min: u32,
    buffer_max: u32,
    buffer_preferred: u32,
    buffer_step: Option<u32>,
}

type Reply = Result<DriverReport, DriverError>;

/// Lists all installed ASIO drivers, querying one at a time.
pub fn list_drivers() -> DeviceList {
    // Only reads the Windows registry; does not load drivers.
    let names = asio_sys::Asio::new().driver_names();
    collect(names, probe_driver)
}

/// The installed drivers, without loading any: an interface that is off is here too.
pub fn installed_drivers() -> Vec<String> {
    // The SDK starts and ends COM here, which must not touch the thread that owns the open driver.
    let names = thread::spawn(|| asio_sys::Asio::new().driver_names());
    names.join().unwrap_or_default()
}

/// Checks that the driver loads and responds before opening it in the app, where a failure would be
/// final.
pub fn check_driver(name: &str) -> Result<OutputDetails, DriverError> {
    match probe_driver(name)? {
        report if report.output_channels == 0 => Err(DriverError::NoOutputs),
        report => Ok(OutputDetails {
            names: report.output_names,
            sample_rates: report.sample_rates,
        }),
    }
}

#[cfg(not(test))]
fn app_executable() -> std::io::Result<std::path::PathBuf> {
    std::env::current_exe()
}

/// The test executable does not answer queries: hardware tests point to the app's.
#[cfg(test)]
fn app_executable() -> std::io::Result<std::path::PathBuf> {
    std::env::var_os("STAGELOCK_APP")
        .map(Into::into)
        .ok_or_else(|| std::io::Error::other("set STAGELOCK_APP"))
}

fn probe_driver(name: &str) -> Reply {
    let exe = app_executable().map_err(|error| DriverError::Spawn(error.to_string()))?;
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
            Err(error) => list.issues.push(DeviceIssue {
                host,
                device: Some(name),
                message: error.into(),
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
        .map_err(|error| DriverError::Spawn(error.to_string()))?;

    let (sender, receiver) = mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        // Read on its own thread because a pipe has no time limit. It ends with the helper.
        thread::spawn(move || {
            if let Some(reply) = find_reply(stdout) {
                // The receiver may have already timed out.
                let _ = sender.send(reply);
            }
        });
    }

    let reply = receiver.recv_timeout(timeout);
    let exit = wait_or_kill(&mut child, EXIT_TIMEOUT, reply.is_ok());
    match reply {
        Ok(reply) => reply,
        Err(RecvTimeoutError::Timeout) => Err(DriverError::Timeout(timeout.as_secs())),
        Err(RecvTimeoutError::Disconnected) => Err(DriverError::Crashed(
            exit.map_or_else(|| "no exit code".into(), |status| status.to_string()),
        )),
    }
}

/// Kills a helper that does not exit by itself. Does not wait afterwards: a process stuck in the
/// kernel would block `audio-control`.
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
    tracing::warn!(replied, "killing an ASIO query that did not finish");
    if let Err(error) = child.kill() {
        tracing::warn!(%error, "could not kill the ASIO query");
    }
    None
}

/// `None` if the output ends without a reply.
fn find_reply(stdout: impl Read) -> Option<Reply> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).ok()? > 0 {
        // Drivers may write text that is not UTF-8.
        let text = String::from_utf8_lossy(&line);
        if let Some((_, json)) = text.split_once(REPLY_MARKER) {
            return Some(
                serde_json::from_str(json)
                    .unwrap_or_else(|error| Err(DriverError::Reply(error.to_string()))),
            );
        }
        line.clear();
    }
    None
}

/// If this process was started as a helper, answers the query and returns `true`.
pub fn run_if_requested() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(PROBE_ARG) {
        return false;
    }
    let Some(name) = args.next() else {
        return true;
    };

    let asio = asio_sys::Asio::new();
    let loaded = asio.load_driver(&name).map_err(|error| match error {
        LoadDriverError::InitializationFailed(AsioError::NoDrivers) => DriverError::NotPresent,
        error => DriverError::Load(error.to_string()),
    });
    // Replies before unloading the driver, which may also fail at that point.
    send_reply(&loaded.as_ref().map_err(Clone::clone).and_then(inspect));
    true
}

fn send_reply(reply: &Reply) {
    if let Ok(json) = serde_json::to_string(reply) {
        let mut stdout = std::io::stdout().lock();
        // Without the app on the other side, there is no one to report the failure to.
        let _ = writeln!(stdout, "\n{REPLY_MARKER}{json}").and_then(|()| stdout.flush());
    }
}

fn inspect(driver: &asio_sys::Driver) -> Reply {
    let channels = driver
        .channels()
        .map_err(|error| DriverError::Reply(format!("channels: {error}")))?;
    let buffer = driver
        .buffersize_range()
        .map_err(|error| DriverError::Reply(format!("buffer sizes: {error}")))?;
    if channels.outs > 0 {
        let format = driver
            .output_data_type()
            .map_err(|error| DriverError::Reply(format!("sample format: {error}")))?;
        if !is_playable(&format) {
            return Err(DriverError::Format(format!("{format:?}")));
        }
    }
    let (preferred, step) = match buffer.preferred {
        BufferPreference::Only(size) | BufferPreference::Preferred(size) => (size, None),
        BufferPreference::Stepped { preferred, step } => (preferred, Some(step)),
    };
    let frames = |size: i32| {
        u32::try_from(size).map_err(|_| DriverError::Reply(format!("buffer of {size}")))
    };

    let output_channels = u16::try_from(channels.outs)
        .map_err(|_| DriverError::Reply(format!("{} outputs", channels.outs)))?;

    Ok(DriverReport {
        output_channels,
        output_names: (0..output_channels)
            .map(|output| asio_sdk::output_name(driver, output))
            .collect(),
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

/// Formats that the `cpal` ASIO backend can play.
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
            output_names: ["Main L", "Main R", "", "Fones"].map(Into::into).to_vec(),
            sample_rates: vec![44_100, 48_000],
            current_sample_rate: 48_000,
            buffer_min: 64,
            buffer_max: 1024,
            buffer_preferred: 256,
            buffer_step: Some(64),
        }
    }

    /// Not a test in itself: this is the simulated helper process, started by `fake_driver`.
    #[test]
    fn fake_driver_process() {
        let Ok(behavior) = std::env::var(FAKE_ENV) else {
            return;
        };
        match behavior.as_str() {
            "ok" => {
                print!("driver text");
                send_reply(&Ok(report()));
            }
            "hang" => thread::sleep(Duration::from_secs(60)),
            "hang on exit" => {
                send_reply(&Ok(report()));
                thread::sleep(Duration::from_secs(60));
            }
            "crash" => std::process::abort(),
            "invalid json" => println!("{REPLY_MARKER}{{"),
            other => send_reply(&Err(DriverError::Load(other.into()))),
        }
    }

    fn fake_driver(behavior: &str, timeout: Duration) -> Reply {
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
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

        let error = fake_driver("hang", Duration::from_millis(500)).expect_err("must time out");

        assert_eq!(error, DriverError::Timeout(0));
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_driver_that_hangs_on_unload_is_still_listed() {
        assert_eq!(fake_driver("hang on exit", REPLY_TIMEOUT), Ok(report()));
    }

    #[test]
    fn faulty_drivers_are_named_and_do_not_hide_the_others() {
        let names = ["crash", "invalid json", "refuse", "ok"];

        let list = collect(names.map(String::from).to_vec(), |name| {
            fake_driver(name, REPLY_TIMEOUT)
        });

        let failed: Vec<_> = list.issues.iter().map(|i| i.device.as_deref()).collect();
        assert_eq!(
            failed,
            [Some("crash"), Some("invalid json"), Some("refuse")]
        );
        let codes: Vec<_> = list.issues.iter().map(|i| i.message.code()).collect();
        assert_eq!(codes, ["driver.crashed", "driver.reply", "driver.load"]);
        assert_eq!(list.devices.len(), 1);
        assert_eq!(list.devices[0].id, "asio:ok");
        assert_eq!(list.devices[0].max_output_channels, 4);
    }

    #[test]
    fn input_only_drivers_are_skipped() {
        let list = collect(vec!["input".into()], |_| {
            Ok(DriverReport {
                output_channels: 0,
                ..report()
            })
        });

        assert_eq!(list, DeviceList::default());
    }
}

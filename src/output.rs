use crate::{api::ApiError, cli::Cli, process::CommandFailure};
use anyhow::Result;
use clap::CommandFactory;
use serde_json::{Value, json};
use std::{cell::RefCell, fmt, future::Future, io::Write, time::Duration};
use tokio::time::Instant;

const OUTPUT_LIMIT: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct Output {
    data: Value,
    bytes: Vec<u8>,
    truncated: bool,
}
tokio::task_local! {
    pub(crate) static OUTPUT: RefCell<Output>;
}

pub fn enabled() -> bool {
    OUTPUT.try_with(|_| ()).is_ok()
}
pub fn append(bytes: &[u8]) {
    OUTPUT.with(|out| {
        let mut out = out.borrow_mut();
        let available = OUTPUT_LIMIT.saturating_sub(out.bytes.len());
        out.bytes
            .extend_from_slice(&bytes[..available.min(bytes.len())]);
        out.truncated |= bytes.len() > available;
    });
}
pub fn line(args: fmt::Arguments<'_>) {
    if enabled() {
        append(format!("{args}\n").as_bytes());
    } else {
        println!("{args}");
    }
}
pub fn data(value: &impl serde::Serialize) -> Result<()> {
    if enabled() {
        let value = serde_json::to_value(value)?;
        OUTPUT.with(|out| out.borrow_mut().data = value);
    } else {
        println!("{}", serde_json::to_string_pretty(value)?);
    }
    Ok(())
}
pub struct Writer;
impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if enabled() {
            append(bytes);
            Ok(bytes.len())
        } else {
            std::io::stdout().write(bytes)
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
    }
}

#[derive(Debug)]
pub struct Failure {
    pub code: &'static str,
    pub exit_code: i32,
    pub message: String,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Failure {}
pub fn failure(code: &'static str, exit_code: i32, message: impl Into<String>) -> Failure {
    Failure {
        code,
        exit_code,
        message: message.into(),
    }
}
pub(crate) fn category(error: &anyhow::Error) -> (&'static str, i32) {
    if let Some(e) = error.downcast_ref::<Failure>() {
        return (e.code, e.exit_code);
    }
    if let Some(e) = error.downcast_ref::<CommandFailure>() {
        return ("COMMAND_FAILED", e.code);
    }
    if error.is::<clap::Error>() {
        return ("INVALID_ARGUMENT", 2);
    }
    if let Some(e) = error.downcast_ref::<ApiError>() {
        return match e.status {
            401 | 403 => ("AUTHENTICATION", 4),
            404 => ("NOT_FOUND", 7),
            409 => ("CONFLICT", 6),
            _ => ("API_ERROR", 5),
        };
    }
    if error.is::<tokio::time::error::Elapsed>() {
        return ("TIMEOUT", 124);
    }
    if let Some(e) = error.downcast_ref::<reqwest::Error>() {
        return if e.is_timeout() {
            ("TIMEOUT", 124)
        } else {
            ("API_ERROR", 5)
        };
    }
    ("OPERATION_FAILED", 1)
}

pub async fn supervise(
    work: impl Future<Output = Result<()>>,
    timeout: Option<u64>,
    progress: bool,
) -> Result<()> {
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let started = Instant::now();
    let deadline = async {
        match timeout {
            Some(seconds) => tokio::time::sleep(Duration::from_secs(seconds)).await,
            None => std::future::pending().await,
        }
    };
    let mut heartbeat =
        tokio::time::interval_at(started + Duration::from_secs(15), Duration::from_secs(15));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(work, deadline);
    loop {
        tokio::select! {
            result = &mut work => return result,
            _ = &mut deadline => return Err(failure("TIMEOUT", 124,
                "operation timed out; resources may still be running: inspect fastgpu status and fastgpu recover before retrying").into()),
            _ = interrupt.recv() => return Err(failure("INTERRUPTED", 130, "operation interrupted").into()),
            _ = terminate.recv() => return Err(failure("TERMINATED", 143, "operation terminated").into()),
            _ = heartbeat.tick(), if progress || enabled() => {
                let seconds = started.elapsed().as_secs();
                if enabled() {
                    eprintln!("{}", json!({"event":"running","elapsed_seconds":seconds}));
                } else {
                    eprintln!("fastgpu: operation running ({seconds}s elapsed)");
                }
            }
        }
    }
}

// Probe with help/version handling disabled so parse errors can also use JSON.
fn probe(command: clap::Command) -> clap::Command {
    command
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .arg(
            clap::Arg::new("probe_help")
                .long("help")
                .short('h')
                .action(clap::ArgAction::SetTrue),
        )
        .arg(
            clap::Arg::new("probe_version")
                .long("version")
                .short('V')
                .action(clap::ArgAction::SetTrue),
        )
        .mut_subcommands(probe)
}
pub(crate) fn envelope(result: &Result<()>) -> Value {
    let mut value = OUTPUT.with(|out| {
        let out = out.borrow();
        json!({"schema_version":1,"ok":result.is_ok(),"data":out.data,
            "output":String::from_utf8_lossy(&out.bytes),"output_truncated":out.truncated})
    });
    if let Err(error) = result {
        let (code, exit_code) = category(error);
        value["error"] = json!({"code":code,"message":format!("{error:#}"),"exit_code":exit_code});
    }
    value
}
pub async fn run() -> i32 {
    let args: Vec<_> = std::env::args_os().collect();
    let machine = probe(Cli::command())
        .ignore_errors(true)
        .try_get_matches_from(args)
        .is_ok_and(|m| m.get_flag("json"));
    let work = async {
        let result = crate::cli::execute().await;
        let exit_code = result.as_ref().err().map_or(0, |e| category(e).1);
        if enabled() {
            println!("{}", envelope(&result));
        } else if let Err(error) = result {
            eprintln!("fastgpu: {error:#}");
        }
        exit_code
    };
    if machine {
        OUTPUT.scope(RefCell::new(Output::default()), work).await
    } else {
        work.await
    }
}

macro_rules! outputln {
    ($($arg:tt)*) => { $crate::output::line(format_args!($($arg)*)) };
}
pub(crate) use outputln;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process;
    use tokio::process::Command;

    #[tokio::test]
    async fn supervisor_fixture() {
        if std::env::var_os("FASTGPU_SUPERVISOR_FIXTURE").is_none() {
            return;
        }
        OUTPUT
            .scope(RefCell::new(Output::default()), async {
                let result = supervise(
                    async {
                        println!("fixture ready");
                        std::future::pending().await
                    },
                    Some(60),
                    false,
                )
                .await;
                println!("{}", envelope(&result));
            })
            .await;
    }

    #[tokio::test]
    async fn supervisor_emits_heartbeat_and_classifies_signals() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        for (signal, code, status) in [
            (libc::SIGTERM, "TERMINATED", 143),
            (libc::SIGINT, "INTERRUPTED", 130),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "output::tests::supervisor_fixture",
                    "--nocapture",
                ])
                .env("FASTGPU_SUPERVISOR_FIXTURE", "1")
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
            let mut stderr = BufReader::new(child.stderr.take().unwrap()).lines();
            tokio::time::timeout(Duration::from_secs(5), async {
                while stdout.next_line().await.unwrap().as_deref() != Some("fixture ready") {}
            })
            .await
            .unwrap();
            if signal == libc::SIGTERM {
                let line = tokio::time::timeout(Duration::from_secs(20), stderr.next_line())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                let event: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(event["event"], "running");
                assert!(event["elapsed_seconds"].as_u64().unwrap() >= 15);
            }
            // SAFETY: the PID belongs to the live child test process above.
            assert_eq!(unsafe { libc::kill(child.id().unwrap() as i32, signal) }, 0);
            let value = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let line = stdout.next_line().await.unwrap().unwrap();
                    if line.starts_with('{') {
                        break serde_json::from_str::<Value>(&line).unwrap();
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(value["ok"], false);
            assert_eq!(value["error"]["code"], code);
            assert_eq!(value["error"]["exit_code"], status);
            assert!(child.wait().await.unwrap().success());
        }
    }

    #[tokio::test]
    async fn json_collects_child_output_even_on_failure() {
        OUTPUT
            .scope(RefCell::new(Output::default()), async {
                data(&json!({"resource":"fixture"})).unwrap();
                let error = process::run(
                    Command::new("sh").args(["-c", "printf 'remote output'; exit 37"]),
                    None,
                    false,
                    false,
                )
                .await
                .unwrap_err();
                assert_eq!(category(&error), ("COMMAND_FAILED", 37));
                OUTPUT.with(|out| {
                    let out = out.borrow();
                    assert_eq!(out.data["resource"], "fixture");
                    assert_eq!(out.bytes, b"remote output");
                    assert!(!out.truncated);
                });
            })
            .await;
    }

    #[tokio::test]
    async fn json_drains_large_output_with_bounded_storage() {
        OUTPUT
            .scope(RefCell::new(Output::default()), async {
                process::run(
                    Command::new("head").args(["-c", "2097152", "/dev/zero"]),
                    None,
                    false,
                    false,
                )
                .await
                .unwrap();
                OUTPUT.with(|out| {
                    let out = out.borrow();
                    assert_eq!(out.bytes.len(), OUTPUT_LIMIT);
                    assert!(out.truncated);
                });
            })
            .await;
    }

    #[tokio::test]
    async fn detached_process_does_not_hold_json_output_open() {
        OUTPUT
            .scope(RefCell::new(Output::default()), async {
                tokio::time::timeout(
                    Duration::from_secs(1),
                    process::background(
                        Command::new("sh").args(["-c", "sleep 3 & printf detached"]),
                    ),
                )
                .await
                .unwrap()
                .unwrap();
                OUTPUT.with(|out| assert!(out.borrow().bytes.is_empty()));
            })
            .await;
    }

    #[tokio::test]
    async fn operation_timeout_keeps_partial_output_and_state() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        std::fs::write(&state, r#"{"pending_name":"gpu-fixture"}"#).unwrap();
        OUTPUT
            .scope(RefCell::new(Output::default()), async {
                let error = supervise(
                    async {
                        process::run(
                            Command::new("sh").args(["-c", "printf 'started'; exec sleep 60"]),
                            None,
                            false,
                            false,
                        )
                        .await?;
                        std::fs::remove_file(&state)?;
                        Ok(())
                    },
                    Some(1),
                    false,
                )
                .await
                .unwrap_err();
                assert_eq!(category(&error), ("TIMEOUT", 124));
                OUTPUT.with(|out| assert_eq!(out.borrow().bytes, b"started"));
                assert!(state.exists());
            })
            .await;
    }
}

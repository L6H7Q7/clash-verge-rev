#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;
#[cfg(not(all(feature = "perf-harness", target_os = "macos")))]
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(windows)]
fn proxy_recovery_watch() -> Option<ExitCode> {
    use std::{
        os::windows::process::CommandExt as _,
        path::PathBuf,
        process::{Command, Stdio},
    };

    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--proxy-recovery-watch")) {
        return None;
    }
    let (Some(script), Some(data), None) = (args.next(), args.next(), args.next()) else {
        return Some(ExitCode::FAILURE);
    };
    let Some(windows) = std::env::var_os("SystemRoot") else {
        return Some(ExitCode::FAILURE);
    };
    let powershell = PathBuf::from(windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = Command::new(powershell)
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "RemoteSigned",
            "-File",
        ])
        .arg(script)
        .args(["-Action", "Watch", "-DataDir"])
        .arg(data)
        .status();
    Some(if status.is_ok_and(|status| status.success()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(all(feature = "perf-harness", target_os = "macos"))]
#[path = "../../scripts/perf/app.rs"]
mod perf;

#[cfg(all(feature = "perf-harness", target_os = "macos"))]
fn main() -> ExitCode {
    perf::run()
}

#[cfg(not(all(feature = "perf-harness", target_os = "macos")))]
fn main() -> ExitCode {
    #[cfg(windows)]
    if let Some(code) = proxy_recovery_watch() {
        return code;
    }
    let default_parallelism = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let worker_limit = std::cmp::min(default_parallelism, 4);
    let blocking_limit = 2 * worker_limit;

    #[allow(clippy::unwrap_used)]
    let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_limit)
        .max_blocking_threads(blocking_limit)
        .enable_all()
        .thread_name_fn(|| {
            static ATOMIC_ID: AtomicUsize = AtomicUsize::new(0);
            let id = ATOMIC_ID.fetch_add(1, Ordering::SeqCst);
            format!("clash-verge-runtime-{id}")
        })
        .build()
        .unwrap();
    let tokio_handle = tokio_runtime.handle();
    tauri::async_runtime::set(tokio_handle.clone());

    app_lib::run()
}

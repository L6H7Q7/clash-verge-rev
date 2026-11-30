use crate::utils::dirs;
use anyhow::{Context as _, Result, ensure};
use std::{ffi::OsStr, path::PathBuf, time::Duration};

const SCRIPT_NAME: &str = "windows-proxy-recovery.ps1";
const SCRIPT: &[u8] = include_bytes!("../../windows-proxy-recovery.ps1");
const RECORD: &str = "proxy-recovery.json";

async fn run(action: &str, arguments: &[&str]) -> Result<()> {
    let data = dirs::app_home_dir()?;
    tokio::fs::create_dir_all(&data).await?;
    let executable = std::env::current_exe()?;
    let packaged = executable.with_file_name(SCRIPT_NAME);
    let script = if tokio::fs::read(&packaged)
        .await
        .is_ok_and(|contents| contents.as_slice() == SCRIPT)
    {
        packaged
    } else {
        let cached = data.join(SCRIPT_NAME);
        if tokio::fs::read(&cached)
            .await
            .map_or(true, |contents| contents.as_slice() != SCRIPT)
        {
            tokio::fs::write(&cached, SCRIPT).await?;
        }
        cached
    };
    let windows = std::env::var_os("SystemRoot").context("SystemRoot is unavailable")?;
    let powershell = PathBuf::from(windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(powershell)
            .creation_flags(0x0800_0000)
            .kill_on_drop(true)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "RemoteSigned",
                "-File",
            ])
            .arg(script)
            .args(["-Action", action, "-DataDir"])
            .arg(data)
            .arg("-LauncherPath")
            .arg(executable)
            .args(arguments.iter().map(OsStr::new))
            .output(),
    )
    .await
    .context("Windows proxy recovery timed out")??;
    ensure!(
        output.status.success(),
        "Windows proxy recovery {action} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub(crate) async fn configure(enabled: bool) -> Result<()> {
    run(if enabled { "Register" } else { "Unregister" }, &[]).await
}

pub(super) async fn prepare(proxy: &str, pac: &str, monitor: bool) -> Result<()> {
    let owner = std::process::id().to_string();
    let mut args = vec!["-OwnerPid", &owner];
    if !proxy.is_empty() {
        args.extend(["-ProxyTarget", proxy]);
    }
    if !pac.is_empty() {
        args.extend(["-PacTarget", pac]);
    }
    if monitor {
        args.push("-Monitor");
    }
    run("Prepare", &args).await
}

pub(super) async fn complete() -> Result<()> {
    run("Complete", &[]).await
}

pub(crate) async fn restore() -> Result<()> {
    if tokio::fs::try_exists(dirs::app_home_dir()?.join(RECORD)).await? {
        run("Restore", &[]).await?;
    }
    Ok(())
}

pub(crate) async fn recover_stale() -> Result<()> {
    if tokio::fs::try_exists(dirs::app_home_dir()?.join(RECORD)).await? {
        run("Recover", &[]).await?;
    }
    Ok(())
}

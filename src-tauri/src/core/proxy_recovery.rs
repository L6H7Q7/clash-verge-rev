use crate::utils::dirs;
use anyhow::{Context as _, Result, ensure};
use parking_lot::Mutex;
use std::{path::PathBuf, process::Stdio, time::Duration};

const SCRIPT_NAME: &str = "windows-proxy-recovery.ps1";
const SCRIPT: &[u8] = include_bytes!("../../windows-proxy-recovery.ps1");
const RECORD: &str = "proxy-recovery.json";
static SESSION_ENDING: Mutex<bool> = Mutex::new(false);

pub(crate) fn begin_session_end() {
    *SESSION_ENDING.lock() = true;
}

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
    let child = {
        // A shutdown request and the decision to spawn PowerShell share this lock.
        let session_ending = SESSION_ENDING.lock();
        if *session_ending {
            ensure!(action != "Prepare", "Windows session is ending");
            return Ok(());
        }
        tokio::process::Command::new(powershell)
            .creation_flags(0x0800_0000)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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
            .args(arguments)
            .spawn()?
    };
    let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .context("Windows proxy recovery timed out")??;
    ensure!(
        output.status.success(),
        "Windows proxy recovery {action} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub(super) async fn prepare(proxy: &str, pac: &str) -> Result<()> {
    let owner = std::process::id().to_string();
    let mut args = vec!["-OwnerPid", &owner];
    if !proxy.is_empty() {
        args.extend(["-ProxyTarget", proxy]);
    }
    if !pac.is_empty() {
        args.extend(["-PacTarget", pac]);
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
    // The restored snapshot itself can hold an enabled loopback proxy when a previous
    // exit was forced, so never stop at whatever `Restore` left behind.
    disable_leftover_loopback_proxy().await
}

/// A forced exit skips the clean restore and leaves the OS proxy pointing at our
/// loopback listener with no record left to restore from. In that case turning the
/// system proxy off has to write the disabled state itself instead of relying on
/// `Restore`, which would otherwise do nothing and keep the switch stuck on.
async fn disable_leftover_loopback_proxy() -> Result<()> {
    tokio::task::spawn_blocking(|| -> Result<()> {
        let current = sysproxy::Sysproxy::get_system_proxy()?;
        if !current.enable || !is_loopback_host(&current.host) {
            return Ok(());
        }
        let disabled = sysproxy::Sysproxy {
            enable: false,
            ..current
        };
        disabled.set_system_proxy()?;
        Ok(())
    })
    .await?
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim().to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

pub(crate) async fn recover_stale() -> Result<()> {
    run("Recover", &[]).await?;
    disable_leftover_loopback_proxy().await
}

#[cfg(test)]
mod tests {
    use super::is_loopback_host;

    #[test]
    fn loopback_hosts_are_recognised() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host(" localhost "));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("10.0.0.1"));
        assert!(!is_loopback_host(""));
    }
}

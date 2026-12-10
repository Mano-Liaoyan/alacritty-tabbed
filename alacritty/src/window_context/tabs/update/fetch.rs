//! Requests to GitHub over HTTPS, made with the system's `curl`.
//!
//! Windows 10 and later, macOS and Linux distributions ship curl, which uses the system's own
//! certificates and proxy settings, so Alacritty needs no TLS stack of its own.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// How Alacritty Tabbed introduces itself; GitHub's API turns away requests without a name.
const USER_AGENT: &str = "alacritty-tabbed-updater";

/// The body of the HTTPS page at `url`.
pub fn get(url: &str) -> Result<String, String> {
    let output = run(curl()
        .args(["--connect-timeout", "15", "--max-time", "30"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--header", "X-GitHub-Api-Version: 2022-11-28"])
        .arg(url))?;
    String::from_utf8(output.stdout).map_err(|_| "unexpected reply: not text".into())
}

/// Save the file at `url` as `to`, which must then be `size` bytes long.
pub fn download(url: &str, to: &Path, size: u64) -> Result<(), String> {
    // Give up on a download that stalls for half a minute, but not on a slow one.
    run(curl()
        .args(["--connect-timeout", "15", "--speed-limit", "1024", "--speed-time", "30"])
        .arg("--output")
        .arg(to)
        .arg(url))?;
    match to.metadata() {
        Ok(metadata) if metadata.len() == size => Ok(()),
        Ok(metadata) => Err(format!("download is {} bytes, not {size}", metadata.len())),
        Err(err) => Err(format!("download is missing: {err}")),
    }
}

/// Curl, failing on HTTP errors, following redirects only to HTTPS, and quiet but for errors.
fn curl() -> Command {
    let mut command = Command::new(program());
    command
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--user-agent", USER_AGENT])
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        /// `CREATE_NO_WINDOW`, so curl does not flash a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The system's curl: on Windows the one in System32, rather than another on the `PATH`.
fn program() -> PathBuf {
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let curl = Path::new(&root).join("System32").join("curl.exe");
        if curl.is_file() {
            return curl;
        }
    }
    PathBuf::from("curl")
}

/// The output of `command`, or what went wrong as curl tells it.
fn run(command: &mut Command) -> Result<Output, String> {
    let output = command.output().map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => "curl is not installed".to_owned(),
        _ => format!("could not run curl: {err}"),
    })?;
    if output.status.success() {
        return Ok(output);
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let error = error.trim().trim_start_matches("curl: ");
    Err(match error {
        "" => format!("curl failed ({})", output.status),
        error => error.to_owned(),
    })
}

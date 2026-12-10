//! Putting a downloaded release in place of the running Alacritty, and starting it once this one
//! has quit.
//!
//! Each system's release comes as a different file, and so installs its own way:
//!
//! - **Windows, installed:** the new installer runs once Alacritty has quit, asking to run as
//!   administrator as the first did, and upgrades the installed one in place.
//! - **Windows, portable:** the running executable is renamed out of the way, which Windows allows,
//!   and the new one takes its name.
//! - **macOS:** the new application is copied out of its disk image beside the running one, which
//!   it then takes the place of.
//! - **Linux:** the new executable, out of its archive, replaces the running one.
//!
//! Then a small script waits for Alacritty to quit, so it saves its session first, and starts the
//! new one, which restores it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

/// The kind of file of a release an installation updates from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {
    /// The Windows installer, for an Alacritty it installed.
    Installer,
    /// The portable Windows executable.
    Portable,
    /// The macOS disk image of the application.
    DiskImage,
    /// The Linux archive.
    Archive,
}

impl Package {
    /// How the name of the release's file of this kind ends.
    pub fn suffix(self) -> &'static str {
        match self {
            Package::Installer => "-windows-x86_64-installer.msi",
            Package::Portable => "-windows-x86_64-portable.exe",
            Package::DiskImage => "-macos-aarch64.dmg",
            Package::Archive => "-linux-x86_64.tar.gz",
        }
    }
}

/// The kind of file the running Alacritty updates from; none where the releases have no build
/// for this system, or where it could not replace itself, such as a system directory on Linux.
pub fn package() -> Option<Package> {
    let exe = env::current_exe().ok()?;
    if cfg!(windows) {
        Some(if installed(&exe) { Package::Installer } else { Package::Portable })
    } else if cfg!(target_os = "macos") {
        let bundle = bundle(&exe)?;
        (cfg!(target_arch = "aarch64") && writable(bundle.parent()?)).then_some(Package::DiskImage)
    } else {
        (cfg!(target_arch = "x86_64") && writable(exe.parent()?)).then_some(Package::Archive)
    }
}

/// Install the release downloaded as `file`, of kind `package`, and start it once Alacritty has
/// quit.
pub fn install(package: Package, file: &Path) -> Result<(), String> {
    let exe = env::current_exe().map_err(|err| format!("cannot find Alacritty: {err}"))?;
    match package {
        Package::Installer => windows_installer(&exe, file),
        Package::Portable => windows_portable(&exe, file),
        Package::DiskImage => macos(&exe, file),
        Package::Archive => linux(&exe, file),
    }
}

/// Whether the Windows installer put `exe` where it installs it: `Alacritty` in Program Files.
fn installed(exe: &Path) -> bool {
    let program_files = env::var_os("ProgramW6432").or_else(|| env::var_os("ProgramFiles"));
    let (Some(program_files), Some(directory)) = (program_files, exe.parent()) else {
        return false;
    };
    let install = Path::new(&program_files).join("Alacritty");
    let lower = |path: &Path| path.to_string_lossy().trim_end_matches('\\').to_lowercase();
    lower(directory) == lower(&install)
}

/// The application bundle `exe` runs from, `….app/Contents/MacOS/alacritty`.
fn bundle(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.ancestors().nth(3)?;
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

/// Whether Alacritty may write to `directory`, to replace itself there.
fn writable(directory: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else { return false };
        // SAFETY: the path is a valid C string for the length of the call.
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        true
    }
}

/// Run the Windows installer `msi` once Alacritty has quit, then start the installed Alacritty.
fn windows_installer(exe: &Path, msi: &Path) -> Result<(), String> {
    let arguments = format!("/i \"{}\" /passive /norestart", msi.display());
    let script = format!(
        "Start-Process -FilePath msiexec.exe -ArgumentList {} -Wait\nStart-Process -FilePath \
         {}\nRemove-Item -LiteralPath {}",
        quote(&arguments),
        quote_path(exe),
        quote_path(msi),
    );
    powershell(&script)
}

/// Put the portable executable `new` in place of the running `exe`, and start it once Alacritty
/// has quit.
fn windows_portable(exe: &Path, new: &Path) -> Result<(), String> {
    let old = aside(exe, "old");
    // Left by an update whose script could not delete it.
    let _ = fs::remove_file(&old);
    fs::rename(exe, &old).map_err(|err| format!("cannot move {}: {err}", exe.display()))?;
    if let Err(err) = fs::copy(new, exe) {
        let _ = fs::rename(&old, exe);
        return Err(format!("cannot write {}: {err}", exe.display()));
    }
    // The old executable may stay locked a moment after it quits, as while it is scanned, so its
    // deletion is tried again for a while; a new version deletes one still left as it starts.
    let script = format!(
        "Start-Process -FilePath {exe}\nRemove-Item -LiteralPath {new}\nfor ($i = 0; $i -lt 50 \
         -and (Test-Path -LiteralPath {old}); $i++) {{\n    Remove-Item -LiteralPath {old}\n    \
         Start-Sleep -Milliseconds 200\n}}",
        exe = quote_path(exe),
        old = quote_path(&old),
        new = quote_path(new),
    );
    powershell(&script)
}

/// Delete the executable a portable Windows update set aside, if its script could not.
pub fn clean_up() {
    if let Ok(exe) = env::current_exe() {
        let old = aside(&exe, "old");
        if cfg!(windows) && old.is_file() {
            let _ = fs::remove_file(old);
        }
    }
}

/// Copy the application out of the disk image `dmg` in place of the running one, and open it
/// once Alacritty has quit.
fn macos(exe: &Path, dmg: &Path) -> Result<(), String> {
    let bundle = bundle(exe).ok_or("Alacritty is not running from an application")?;
    let mount = aside(dmg, "mount");
    let _ = fs::create_dir_all(&mount);
    let attach = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
        .arg(&mount)
        .arg(dmg)
        .stdin(Stdio::null())
        .output();
    match attach {
        Ok(output) if output.status.success() => (),
        Ok(output) => return Err(format!("cannot open the disk image: {}", stderr(&output))),
        Err(err) => return Err(format!("cannot run hdiutil: {err}")),
    }

    let new = aside(&bundle, "new");
    let copied = copy_app(&mount, &new);
    let detach = |force: bool| {
        let mut command = Command::new("hdiutil");
        command.arg("detach").arg(&mount);
        if force {
            command.arg("-force");
        }
        command.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    if !detach(false) {
        detach(true);
    }
    let _ = fs::remove_dir(&mount);
    copied?;

    let old = aside(&bundle, "old");
    let _ = fs::remove_dir_all(&old);
    fs::rename(&bundle, &old).map_err(|err| format!("cannot move {}: {err}", bundle.display()))?;
    if let Err(err) = fs::rename(&new, &bundle) {
        let _ = fs::rename(&old, &bundle);
        return Err(format!("cannot replace {}: {err}", bundle.display()));
    }
    // The running Alacritty keeps its executable open; it goes once it quits.
    let _ = fs::remove_dir_all(&old);
    shell(r#"open "$1"; rm -f "$2""#, &[&bundle, dmg])
}

/// Copy the application in the disk image mounted at `mount` to `to`.
fn copy_app(mount: &Path, to: &Path) -> Result<(), String> {
    let entries =
        fs::read_dir(mount).map_err(|err| format!("cannot read the disk image: {err}"))?;
    let app = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|path| path.extension().is_some_and(|extension| extension == "app") && path.is_dir())
        .ok_or("the disk image holds no application")?;
    let _ = fs::remove_dir_all(to);
    let output = Command::new("ditto").arg(&app).arg(to).stdin(Stdio::null()).output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let _ = fs::remove_dir_all(to);
            Err(format!("cannot copy the application: {}", stderr(&output)))
        },
        Err(err) => Err(format!("cannot run ditto: {err}")),
    }
}

/// Put the executable out of the archive `archive` in place of the running `exe`, and start it
/// once Alacritty has quit.
fn linux(exe: &Path, archive: &Path) -> Result<(), String> {
    let unpacked = aside(archive, "unpacked");
    let _ = fs::remove_dir_all(&unpacked);
    fs::create_dir_all(&unpacked).map_err(|err| format!("cannot unpack the archive: {err}"))?;
    let mut tar = Command::new("tar");
    tar.arg("-xzf").arg(archive).arg("-C").arg(&unpacked).stdin(Stdio::null());
    let result = match tar.output() {
        Ok(output) if output.status.success() => replace_exe(exe, &unpacked),
        Ok(output) => Err(format!("cannot unpack the archive: {}", stderr(&output))),
        Err(err) => Err(format!("cannot run tar: {err}")),
    };
    let _ = fs::remove_dir_all(&unpacked);
    let _ = fs::remove_file(archive);
    result?;
    shell(r#"exec "$1""#, &[exe])
}

/// Put the `alacritty` executable unpacked into a directory of `unpacked` in place of `exe`.
fn replace_exe(exe: &Path, unpacked: &Path) -> Result<(), String> {
    let entries =
        fs::read_dir(unpacked).map_err(|err| format!("cannot read the archive: {err}"))?;
    let new = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("alacritty")))
        .find(|path| path.is_file())
        .ok_or("the archive holds no alacritty executable")?;
    // Copied beside the running one first, so it can take its name in one step.
    let name = exe.file_name().map_or("alacritty".into(), |name| name.to_string_lossy());
    let beside = exe.with_file_name(format!(".{name}.new"));
    let result = fs::copy(&new, &beside).and_then(|_| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&beside, fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&beside, exe)
    });
    result.map_err(|err| {
        let _ = fs::remove_file(&beside);
        format!("cannot replace {}: {err}", exe.display())
    })
}

/// `path` with `.extension` added to its name.
fn aside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

/// What a command wrote to its error output, on one line.
fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).trim().replace('\n', " ")
}

/// Run `script` with PowerShell once Alacritty has quit, without a window.
fn powershell(script: &str) -> Result<(), String> {
    let script = format!(
        "$ErrorActionPreference = 'SilentlyContinue'\nWait-Process -Id {}\n{script}",
        std::process::id()
    );
    let root = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let program = Path::new(&root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut command = Command::new(program);
    command.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"]).args([
        "-WindowStyle",
        "Hidden",
        "-Command",
        &script,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        /// `CREATE_NO_WINDOW`, so the script does not flash a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    spawn(command)
}

/// Run `script` with `sh` once Alacritty has quit, with `arguments` as `$1` onward.
fn shell(script: &str, arguments: &[&Path]) -> Result<(), String> {
    let script =
        format!("while kill -0 {} 2>/dev/null; do sleep 0.2; done\n{script}", std::process::id());
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script).arg("sh").args(arguments);
    // Its own process group, apart from the terminal Alacritty may have been started from.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    spawn(command)
}

/// Start `command` in the background, to outlive Alacritty.
fn spawn(mut command: Command) -> Result<(), String> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().map(drop).map_err(|err| format!("cannot start the new version: {err}"))
}

/// `text` as a PowerShell string that takes it literally.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn quote_path(path: &Path) -> String {
    quote(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_installation_takes_its_own_file() {
        let name = "Alacritty-Tabbed-v0.18.0-dev.tabbed.9";
        for (package, file) in [
            (Package::Installer, "windows-x86_64-installer.msi"),
            (Package::Portable, "windows-x86_64-portable.exe"),
            (Package::DiskImage, "macos-aarch64.dmg"),
            (Package::Archive, "linux-x86_64.tar.gz"),
        ] {
            assert!(format!("{name}-{file}").ends_with(package.suffix()));
        }
    }

    #[test]
    fn powershell_strings_keep_quotes_literally() {
        assert_eq!(quote(r"C:\Users\o'brien\a.msi"), r"'C:\Users\o''brien\a.msi'");
        assert_eq!(quote("plain"), "'plain'");
    }

    #[test]
    fn files_set_aside_keep_their_whole_name() {
        let aside = aside(Path::new("/Applications/Alacritty Tabbed.app"), "old");
        assert_eq!(aside, Path::new("/Applications/Alacritty Tabbed.app.old"));
    }

    #[test]
    fn an_application_bundle_is_found_from_its_executable() {
        let exe = Path::new("/Applications/Alacritty Tabbed.app/Contents/MacOS/alacritty");
        assert_eq!(bundle(exe), Some(PathBuf::from("/Applications/Alacritty Tabbed.app")));
        assert_eq!(bundle(Path::new("/usr/local/bin/alacritty")), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_installer_s_directory_is_told_from_a_portable_one() {
        let Some(program_files) =
            env::var_os("ProgramW6432").or_else(|| env::var_os("ProgramFiles"))
        else {
            return;
        };
        let installed_exe = Path::new(&program_files).join("Alacritty").join("alacritty.exe");
        assert!(installed(&installed_exe));
        let upper = installed_exe.to_string_lossy().to_uppercase();
        assert!(installed(Path::new(&upper)));
        assert!(!installed(Path::new(r"C:\Tools\Alacritty-Tabbed-portable.exe")));
        assert!(!installed(&Path::new(&program_files).join("Other").join("alacritty.exe")));
    }
}

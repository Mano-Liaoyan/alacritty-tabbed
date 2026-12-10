//! Updating Alacritty Tabbed to its latest release on GitHub.
//!
//! A release build knows the tag it was built for, which the release workflow sets as
//! `ALACRITTY_TABBED_RELEASE`. A thread asks GitHub for the latest release a moment after
//! Alacritty starts and once a day after, while `check_for_updates` is on, and on demand. When the
//! latest is newer, the bar shows an update button and the settings say so; pressing either
//! downloads the release's file for this system, installs it, and restarts Alacritty into it,
//! saving the session first as quitting does.
//!
//! A build from source has no tag, so it never checks: it is updated by building it again.
//!
//! The state is the application's, shared by its windows, each of which draws it; the thread
//! wakes them all with a [`Wakeup`](TerminalEvent::Wakeup) for no window, which the event
//! processor hands to [`changed`].

mod fetch;
mod install;
mod release;
mod version;

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use log::{info, warn};
use winit::event_loop::EventLoopProxy;
use winit::window::WindowId;

use alacritty_terminal::event::Event as TerminalEvent;

use crate::event::Event;
use crate::window_context::WindowContext;

use install::Package;
use release::{Asset, Release};

/// The repository whose releases are looked at.
const REPOSITORY: &str = match option_env!("ALACRITTY_TABBED_REPOSITORY") {
    Some(repository) if !repository.is_empty() => repository,
    _ => "Mano-Liaoyan/alacritty-tabbed",
};

/// How long after Alacritty starts it first looks, so it does not slow the start.
const FIRST_CHECK: Duration = Duration::from_secs(5);

/// How long between looks.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The tag of the release this Alacritty was built for; none for a build from source.
pub fn current() -> Option<&'static str> {
    option_env!("ALACRITTY_TABBED_RELEASE").filter(|tag| !tag.is_empty())
}

/// Where updating stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// A build from source, which does not update.
    Source,
    /// Not looked yet.
    Unknown,
    /// Looking, with the newer release found before, if any.
    Checking(Option<Release>),
    UpToDate,
    Available(Release),
    Downloading(Release),
    /// Installed: Alacritty quits for the new version to start.
    Restarting(Release),
    /// The last look or installation failed, with the newer release found, if any.
    Failed(String, Option<Release>),
}

impl Status {
    /// The newer release, once found.
    fn release(&self) -> Option<&Release> {
        match self {
            Status::Checking(release) | Status::Failed(_, release) => release.as_ref(),
            Status::Available(release)
            | Status::Downloading(release)
            | Status::Restarting(release) => Some(release),
            Status::Source | Status::Unknown | Status::UpToDate => None,
        }
    }

    /// Whether a newer release is there to install, which the bar's button offers.
    pub fn offered(&self) -> bool {
        self.release().is_some()
    }

    /// Whether it is downloading or installing, when pressing its button does nothing.
    pub fn busy(&self) -> bool {
        matches!(self, Status::Checking(_) | Status::Downloading(_) | Status::Restarting(_))
    }

    /// What the bar's button says it does.
    pub fn tooltip(&self) -> Option<&'static str> {
        Some(match self {
            Status::Downloading(_) => "Downloading the update…",
            Status::Restarting(_) => "Restarting into the update…",
            Status::Failed(_, Some(_)) => "The update failed; click to try again",
            _ if self.release().is_some_and(|release| release.asset.is_none()) => {
                "Update available: click to open its download page"
            },
            _ if self.offered() => "Update available: click to install it and restart",
            _ => return None,
        })
    }

    /// What the settings say of it, under the name of its row.
    pub fn summary(&self) -> String {
        let version = current().map_or_else(|| "Built from source".into(), |tag| tag.to_owned());
        let news = match self {
            Status::Source => "update it by building it again".into(),
            Status::Unknown => "not checked yet".into(),
            Status::Checking(_) => "checking…".into(),
            Status::UpToDate => "up to date".into(),
            Status::Available(release) => format!("{} is available", release.tag),
            Status::Downloading(release) => format!("downloading {}…", release.tag),
            Status::Restarting(release) => format!("restarting into {}…", release.tag),
            Status::Failed(err, Some(release)) => format!("{} failed: {err}", release.tag),
            Status::Failed(err, None) => format!("could not check: {err}"),
        };
        format!("{version} · {news}")
    }

    /// What the settings' button says.
    pub fn action(&self) -> &'static str {
        match self {
            Status::Source => "Releases",
            Status::Checking(_) => "Checking…",
            Status::Downloading(_) => "Downloading…",
            Status::Restarting(_) => "Restarting…",
            _ if self.release().is_some_and(|release| release.asset.is_none()) => "Download",
            _ if self.offered() => "Update",
            _ => "Check now",
        }
    }
}

/// What the thread is asked to do.
enum Request {
    Check,
    Install,
    /// Look at start and once a day, or only on demand.
    Auto(bool),
}

/// The state the windows and the thread share.
struct Shared {
    status: Status,
    proxy: Option<EventLoopProxy<Event>>,
    requests: Option<Sender<Request>>,
    auto: bool,
}

static SHARED: Mutex<Shared> =
    Mutex::new(Shared { status: Status::Unknown, proxy: None, requests: None, auto: false });

fn shared() -> MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Where updating stands.
pub fn status() -> Status {
    shared().status.clone()
}

/// Start looking for updates, at start and once a day while `auto`; Alacritty calls it once its
/// first window opens.
pub fn start(proxy: &EventLoopProxy<Event>, auto: bool) {
    let mut shared = shared();
    if shared.proxy.is_some() {
        return;
    }
    shared.proxy = Some(proxy.clone());
    shared.auto = auto;
    let Some(current) = current() else {
        shared.status = Status::Source;
        return;
    };
    let (sender, receiver) = mpsc::channel();
    shared.requests = Some(sender);
    let started = thread::Builder::new().name("update".into()).spawn(move || {
        install::clean_up();
        run(receiver, current, auto, Instant::now())
    });
    if let Err(err) = started {
        warn!("Could not start looking for updates: {err}");
        shared.requests = None;
    }
}

/// Follow the configuration's `check_for_updates`.
pub fn set_auto(auto: bool) {
    let mut shared = shared();
    if shared.auto != auto {
        shared.auto = auto;
        if let Some(requests) = &shared.requests {
            let _ = requests.send(Request::Auto(auto));
        }
    }
}

/// Do what the update button offers: install the newer release, else look for one, or for a
/// build from source open the releases' page.
pub fn press() {
    let status = status();
    let request = match &status {
        _ if status.busy() => return,
        Status::Source => {
            open(&format!("https://github.com/{REPOSITORY}/releases/latest"));
            return;
        },
        _ if status.offered() => Request::Install,
        _ => Request::Check,
    };
    if let Some(requests) = &shared().requests {
        let _ = requests.send(request);
    }
}

/// Redraw every window for the update's new state, returning whether Alacritty should quit for
/// the new version to start.
pub fn changed<S: BuildHasher>(windows: &mut HashMap<WindowId, WindowContext, S>) -> bool {
    for ctx in windows.values_mut() {
        super::redraw(ctx);
    }
    matches!(status(), Status::Restarting(_))
}

/// Set where updating stands, and wake the windows to show it.
fn set(status: Status) {
    let mut shared = shared();
    shared.status = status;
    if let Some(proxy) = &shared.proxy {
        let _ = proxy.send_event(Event::new(TerminalEvent::Wakeup.into(), None));
    }
}

/// The thread: look when asked, and at start and once a day while `auto`.
fn run(requests: Receiver<Request>, current: &str, mut auto: bool, started: Instant) {
    let mut last: Option<Instant> = None;
    loop {
        let next = auto.then(|| last.map_or(started + FIRST_CHECK, |last| last + DAY));
        let request = match next {
            Some(next) => {
                match requests.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(request) => request,
                    Err(RecvTimeoutError::Timeout) => Request::Check,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            },
            None => match requests.recv() {
                Ok(request) => request,
                Err(_) => return,
            },
        };
        match request {
            Request::Auto(on) => auto = on,
            Request::Check => {
                check(current);
                last = Some(Instant::now());
            },
            Request::Install => {
                if install() {
                    return;
                }
            },
        }
    }
}

/// Ask GitHub for the latest release, and whether it is newer than `current`.
fn check(current: &str) {
    let found = status().release().cloned();
    set(Status::Checking(found.clone()));
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let suffix = install::package().map(Package::suffix);
    set(match fetch::get(&url).and_then(|json| release::parse(&json, suffix)) {
        Ok(release) if version::newer(&release.tag, current) => {
            info!("Alacritty Tabbed {} is available", release.tag);
            Status::Available(release)
        },
        Ok(_) => Status::UpToDate,
        Err(err) => {
            warn!("Could not check for updates: {err}");
            Status::Failed(err, found)
        },
    });
}

/// Download and install the newer release, returning whether Alacritty is to restart into it.
///
/// A release without a file for this installation opens its page instead.
fn install() -> bool {
    let Some(release) = status().release().cloned() else { return false };
    let (Some(asset), Some(package)) = (release.asset.clone(), install::package()) else {
        open(&release.page);
        return false;
    };
    set(Status::Downloading(release.clone()));
    match download_and_install(&asset, package) {
        Ok(()) => {
            info!("Installed Alacritty Tabbed {}; restarting", release.tag);
            set(Status::Restarting(release));
            true
        },
        Err(err) => {
            warn!("Could not update to {}: {err}", release.tag);
            set(Status::Failed(err, Some(release)));
            false
        },
    }
}

fn download_and_install(asset: &Asset, package: Package) -> Result<(), String> {
    // The name is GitHub's; it must stay a name, not a path out of the directory.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    if asset.name.is_empty() || asset.name.starts_with('.') || !asset.name.chars().all(plain) {
        return Err(format!("unexpected file name {:?}", asset.name));
    }
    let directory = env::temp_dir().join("alacritty-tabbed-update");
    fs::create_dir_all(&directory).map_err(|err| format!("cannot download: {err}"))?;
    let file = directory.join(&asset.name);
    fetch::download(&asset.url, &file, asset.size)?;
    install::install(package, &file)
}

/// Open the GitHub page at `url` in the browser.
fn open(url: &str) {
    if !url.starts_with("https://github.com/") {
        warn!("Not opening unexpected update page {url:?}");
        return;
    }
    let program = if cfg!(windows) {
        "explorer.exe"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let opened = Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(err) = opened {
        warn!("Could not open {url}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(asset: bool) -> Release {
        Release {
            tag: "v0.18.0-dev.tabbed.9".into(),
            page: "https://github.com/owner/repo/releases/tag/v0.18.0-dev.tabbed.9".into(),
            asset: asset.then(|| Asset {
                name: "a.tar.gz".into(),
                url: "https://example.com/a.tar.gz".into(),
                size: 1,
            }),
        }
    }

    #[test]
    fn the_bar_offers_a_release_from_when_it_is_found_until_it_is_installed() {
        assert!(!Status::Unknown.offered());
        assert!(!Status::UpToDate.offered());
        assert!(!Status::Source.offered());
        assert!(!Status::Checking(None).offered());
        assert!(!Status::Failed("offline".into(), None).offered());
        for status in [
            Status::Available(release(true)),
            Status::Checking(Some(release(true))),
            Status::Downloading(release(true)),
            Status::Restarting(release(true)),
            Status::Failed("offline".into(), Some(release(true))),
        ] {
            assert!(status.offered(), "{status:?}");
            assert!(status.tooltip().is_some(), "{status:?}");
        }
    }

    #[test]
    fn the_button_says_what_pressing_it_does() {
        assert_eq!(Status::Source.action(), "Releases");
        assert_eq!(Status::Unknown.action(), "Check now");
        assert_eq!(Status::UpToDate.action(), "Check now");
        assert_eq!(Status::Failed("offline".into(), None).action(), "Check now");
        assert_eq!(Status::Available(release(true)).action(), "Update");
        assert_eq!(Status::Failed("offline".into(), Some(release(true))).action(), "Update");
        assert_eq!(Status::Available(release(false)).action(), "Download");
        assert_eq!(Status::Downloading(release(true)).action(), "Downloading…");
        assert!(Status::Downloading(release(true)).busy());
        assert!(!Status::Available(release(true)).busy());
    }

    #[test]
    fn a_release_without_a_file_for_this_system_is_offered_as_its_page() {
        let tip = Status::Available(release(false)).tooltip().unwrap();
        assert!(tip.contains("download page"));
        let tip = Status::Available(release(true)).tooltip().unwrap();
        assert!(tip.contains("install"));
    }

    #[test]
    fn the_summary_names_the_newer_release() {
        let summary = Status::Available(release(true)).summary();
        assert!(summary.ends_with("v0.18.0-dev.tabbed.9 is available"), "{summary}");
        let summary = Status::Failed("timed out".into(), None).summary();
        assert!(summary.ends_with("could not check: timed out"), "{summary}");
    }
}

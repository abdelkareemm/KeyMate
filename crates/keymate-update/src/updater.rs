//! The background worker the app drives. All network and disk work happens on its own thread; the UI only reads a
//! [`Snapshot`] and sends commands, so the input and UI threads are never blocked.

use crate::check::{self, Current, Outcome};
use crate::download;
use crate::install::{self, Plan};
use crate::manifest::{self, Asset, Manifest};
use crate::prefs::Prefs;
use crate::Result;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(Box<Manifest>),
    Downloading {
        done: u64,
        total: u64,
        manifest: Box<Manifest>,
    },
    /// Downloaded and verified, waiting for the person to restart.
    Ready(Box<Manifest>),
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub state: State,
    pub prefs: Prefs,
    pub current: Current,
    /// An update was found that the person has not been told about yet (automatic checks skip a skipped build).
    pub notify: bool,
}

enum Cmd {
    Check { manual: bool },
    Download,
    Settings(Box<dyn FnOnce(&mut Prefs) + Send>),
    Dismiss,
}

struct Shared {
    state: State,
    prefs: Prefs,
    notify: bool,
    ready: Option<(PathBuf, Asset)>,
}

pub struct Updater {
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Cmd>,
    cancel: Arc<AtomicBool>,
    data_dir: PathBuf,
    current: Current,
}

fn lock(s: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

impl Updater {
    /// Starts the worker. `wake` is called whenever the state changes so the UI can repaint.
    pub fn start(data_dir: PathBuf, wake: impl Fn() + Send + 'static) -> Updater {
        let prefs = Prefs::load(&data_dir);
        let shared = Arc::new(Mutex::new(Shared {
            state: State::Idle,
            prefs,
            notify: false,
            ready: None,
        }));
        let (tx, rx) = channel::<Cmd>();
        let cancel = Arc::new(AtomicBool::new(false));
        let current = Current::this_build();
        let (sh, dd, cur, cn) = (
            shared.clone(),
            data_dir.clone(),
            current.clone(),
            cancel.clone(),
        );
        let _ = std::thread::Builder::new()
            .name("keymate-update".into())
            .spawn(move || {
                let first = if cfg!(feature = "test-source") {
                    Duration::from_secs(3)
                } else {
                    FIRST_CHECK
                };
                let mut next_auto = Instant::now() + first;
                loop {
                    let wait = next_auto.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(wait) {
                        Ok(Cmd::Check { manual }) => do_check(&sh, &dd, &cur, manual, &wake),
                        Ok(Cmd::Download) => do_download(&sh, &dd, &cur, &cn, &wake),
                        Ok(Cmd::Settings(f)) => {
                            let mut g = lock(&sh);
                            f(&mut g.prefs);
                            let _ = g.prefs.save(&dd);
                            drop(g);
                            wake();
                        }
                        Ok(Cmd::Dismiss) => {
                            lock(&sh).notify = false;
                            wake();
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            next_auto = Instant::now() + CHECK_EVERY;
                            let busy = matches!(
                                lock(&sh).state,
                                State::Downloading { .. } | State::Ready(_)
                            );
                            if lock(&sh).prefs.auto_check && !busy {
                                do_check(&sh, &dd, &cur, false, &wake);
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
        Updater {
            shared,
            tx,
            cancel,
            data_dir,
            current,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let g = lock(&self.shared);
        Snapshot {
            state: g.state.clone(),
            prefs: g.prefs.clone(),
            current: self.current.clone(),
            notify: g.notify,
        }
    }

    /// "Check for updates" button.
    pub fn check_now(&self) {
        let _ = self.tx.send(Cmd::Check { manual: true });
    }

    /// Download and verify the update that was found.
    pub fn download(&self) {
        self.cancel.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Download);
    }

    pub fn cancel_download(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn set_auto_check(&self, on: bool) {
        let _ = self
            .tx
            .send(Cmd::Settings(Box::new(move |p| p.auto_check = on)));
    }

    pub fn skip_build(&self, build: u32) {
        let _ = self
            .tx
            .send(Cmd::Settings(Box::new(move |p| p.skipped_build = build)));
        let _ = self.tx.send(Cmd::Dismiss);
    }

    pub fn clear_skip(&self) {
        let _ = self
            .tx
            .send(Cmd::Settings(Box::new(|p| p.skipped_build = 0)));
    }

    /// "Later": stop showing the dialog until the next check.
    pub fn dismiss(&self) {
        let _ = self.tx.send(Cmd::Dismiss);
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    /// Hands over to the detached helper. The caller must stop sharing and exit right after this returns `Ok`.
    pub fn install_ready(&self) -> Result<()> {
        let (path, asset, version, build) = {
            let g = lock(&self.shared);
            let (p, a) = g.ready.clone().ok_or("no verified update is ready")?;
            let State::Ready(m) = &g.state else {
                return Err("no verified update is ready".into());
            };
            (p, a, m.version.clone(), m.build)
        };
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let plan: Plan = install::plan(&exe, &self.data_dir)?;
        if plan.kind.asset_kind() != asset.kind {
            return Err("the downloaded update does not fit this installation".into());
        }
        install::launch_helper(&plan, &path, &asset, &self.data_dir, &version, build)
    }
}

fn set(sh: &Mutex<Shared>, wake: &dyn Fn(), f: impl FnOnce(&mut Shared)) {
    f(&mut lock(sh));
    wake();
}

fn do_check(
    sh: &Mutex<Shared>,
    dd: &std::path::Path,
    cur: &Current,
    manual: bool,
    wake: &dyn Fn(),
) {
    if matches!(
        lock(sh).state,
        State::Checking | State::Downloading { .. } | State::Ready(_)
    ) {
        return;
    }
    set(sh, wake, |g| g.state = State::Checking);
    let mut prefs = lock(sh).prefs.clone();
    let result = check::check(dd, &mut prefs, cur);
    set(sh, wake, |g| {
        g.prefs.etag = prefs.etag.clone();
        g.prefs.last_check = prefs.last_check;
        let _ = g.prefs.save(dd);
        match result {
            Ok(Outcome::UpToDate) => g.state = State::UpToDate,
            Ok(Outcome::Available(m)) => {
                g.notify = manual || m.build != g.prefs.skipped_build;
                g.state = State::Available(m);
            }
            // Background checks fail quietly: no network is normal. Only a manual check shows the error.
            Err(e) if manual => g.state = State::Error(e),
            Err(_) => g.state = State::Idle,
        }
    });
}

fn do_download(
    sh: &Mutex<Shared>,
    dd: &std::path::Path,
    cur: &Current,
    cancel: &AtomicBool,
    wake: &dyn Fn(),
) {
    let State::Available(m) = lock(sh).state.clone() else {
        return;
    };
    let fail = |msg: String| set(sh, wake, |g| g.state = State::Error(msg));
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return fail(e.to_string()),
    };
    let plan = match install::plan(&exe, dd) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let Some(asset) = manifest::select_asset(
        &m,
        manifest::current_os(),
        manifest::current_arch(),
        plan.kind.asset_kind(),
    ) else {
        return fail(format!(
            "this release has no {} package for {} {}",
            plan.kind.asset_kind(),
            manifest::current_os(),
            manifest::current_arch()
        ));
    };
    let _ = cur;
    let dir = download::stage_dir(dd, m.build);
    let total = asset.size;
    set(sh, wake, |g| {
        g.state = State::Downloading {
            done: 0,
            total,
            manifest: m.clone(),
        }
    });
    let mut last = Instant::now();
    let mut progress = |done: u64| {
        if last.elapsed() > Duration::from_millis(200) {
            last = Instant::now();
            set(sh, wake, |g| {
                g.state = State::Downloading {
                    done,
                    total,
                    manifest: m.clone(),
                }
            });
        }
    };
    match download::fetch_asset(&dir, &m.tag, asset, cancel, &mut progress) {
        Ok(path) => {
            let asset = asset.clone();
            set(sh, wake, |g| {
                g.ready = Some((path, asset));
                g.state = State::Ready(m.clone());
            });
        }
        Err(e) if e.contains("cancelled") => {
            set(sh, wake, |g| g.state = State::Available(m.clone()))
        }
        Err(e) => fail(e),
    }
}

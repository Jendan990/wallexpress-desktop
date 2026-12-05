//! The shuffle engine: owns the config (and saves it), the image queue and the timer loop.
//! It knows nothing about D-Bus; `service.rs` is a thin layer on top of it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use chrono::{Local, NaiveDateTime};
use rand::seq::SliceRandom;
use tokio::sync::{broadcast, Notify};
use wallexpress_core::config::{days_to_string, Config, ConfigError, Plan, Rule};
use wallexpress_core::library;
use wallexpress_core::setter::{FitMode, WallpaperSetter};

/// Rules are wall-clock based, but sleeping is monotonic (it doesn't count time spent in
/// suspend, and clocks can be adjusted). So while any rule exists, look at the clock again at
/// least this often.
const RECHECK: Duration = Duration::from_secs(60);

/// Wake slightly *after* a rule boundary, so the clock has certainly crossed it.
const BOUNDARY_MARGIN: Duration = Duration::from_millis(50);

struct State {
    config: Config,
    current: Option<PathBuf>,
    /// Shuffled images still to show; we pop from the end.
    queue: Vec<PathBuf>,
    /// When the wallpaper last changed (or a change was last attempted). The countdown to the
    /// next shuffle runs from here.
    last_change: Instant,
}

/// One schedule rule as D-Bus sees it:
/// (name, from "HH:MM", to "HH:MM", days, every seconds (0 = none), pause)
pub type RuleRow = (String, String, String, String, u32, bool);

fn rule_row(rule: &Rule) -> RuleRow {
    (
        rule.name.clone(),
        rule.from.format("%H:%M").to_string(),
        rule.to.format("%H:%M").to_string(),
        days_to_string(&rule.days),
        rule.every.unwrap_or(0),
        rule.pause,
    )
}

/// A consistent copy of the state, for the D-Bus properties. Two snapshots compare equal
/// when nothing a client could see has changed, which is how we decide what to announce.
#[derive(Clone, PartialEq)]
pub struct Snapshot {
    pub paused: bool,
    pub base_interval: u32,
    /// Seconds between shuffles right now; 0 when not shuffling (manual pause or a pause rule).
    pub effective_interval: u32,
    pub active_rule: String,
    pub current: String,
    pub fit: String,
    /// Rules in priority order (the first match wins).
    pub schedules: Vec<RuleRow>,
}

pub struct Engine {
    setter: Arc<dyn WallpaperSetter>,
    state: Mutex<State>,
    /// Wakes the timer loop whenever something changed, so it recomputes its next wake-up.
    changed: Notify,
    /// "Something may have changed": the D-Bus layer listens and announces what actually did.
    events: broadcast::Sender<()>,
}

fn local_now() -> NaiveDateTime {
    Local::now().naive_local()
}

impl Engine {
    pub fn new(setter: Arc<dyn WallpaperSetter>, config: Config) -> Self {
        Self {
            setter,
            state: Mutex::new(State {
                config,
                current: None,
                queue: Vec::new(),
                last_change: Instant::now(),
            }),
            changed: Notify::new(),
            events: broadcast::channel(16).0,
        }
    }

    /// Get told whenever the state *may* have changed (compare snapshots to find out).
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.events.subscribe()
    }

    fn announce(&self) {
        let _ = self.events.send(()); // an error just means nobody is listening
    }

    /// What the desktop is showing right now, even if we didn't set it.
    pub fn system_wallpaper(&self) -> Option<PathBuf> {
        self.setter.current()
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.state.lock().unwrap();
        let effective = st.config.effective(local_now());
        Snapshot {
            paused: st.config.paused,
            base_interval: st.config.interval_secs,
            effective_interval: match effective.plan {
                Plan::Paused => 0,
                Plan::Every(d) => d.as_secs() as u32,
            },
            active_rule: effective.rule.unwrap_or_default(),
            current: st
                .current
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            fit: st.config.fit.to_string(),
            schedules: st.config.schedules.iter().map(rule_row).collect(),
        }
    }

    // --- changing the config -------------------------------------------------------------

    /// Apply a change to a copy of the config, validate it, save it to disk, and only then
    /// make it live. A bad change (or a failed save) leaves everything as it was.
    fn update<R>(&self, change: impl FnOnce(&mut Config) -> Result<R, ConfigError>) -> Result<R> {
        let mut st = self.state.lock().unwrap();
        let mut next = st.config.clone();
        let out = change(&mut next)?;
        next.validate()?;
        next.save()?;
        st.config = next;
        drop(st);
        self.changed.notify_one();
        self.announce();
        Ok(out)
    }

    pub fn pause(&self) -> Result<()> {
        self.update(|c| {
            c.paused = true;
            Ok(())
        })
    }

    pub fn resume(&self) -> Result<()> {
        self.update(|c| {
            c.paused = false;
            Ok(())
        })
    }

    pub fn set_interval(&self, seconds: u32) -> Result<()> {
        self.update(|c| {
            c.interval_secs = seconds;
            Ok(())
        })
    }

    pub async fn set_fit(&self, fit: FitMode) -> Result<()> {
        self.update(|c| {
            c.fit = fit;
            Ok(())
        })?;

        // Re-apply the current image so the new fit mode is visible straight away.
        let current = self.state.lock().unwrap().current.clone();
        if let Some(path) = current {
            self.apply(path).await?;
        }
        Ok(())
    }

    pub fn add_schedule(&self, rule: Rule) -> Result<()> {
        self.update(|c| {
            c.schedules.push(rule);
            Ok(())
        })
    }

    pub fn remove_schedule(&self, name: &str) -> Result<()> {
        self.update(|c| c.remove_rule(name))
    }

    /// Re-read the config file (after a hand edit). An invalid file is refused and the
    /// running config stays as it is.
    pub fn reload(&self) -> Result<()> {
        let config = Config::load()?; // parses and validates
        self.state.lock().unwrap().config = config;
        self.changed.notify_one();
        self.announce();
        Ok(())
    }

    /// The library changed on disk (images added or downloaded). Forget the shuffled queue so
    /// the next shuffle includes the new files.
    pub fn refresh_library(&self) {
        self.state.lock().unwrap().queue.clear();
    }

    // --- changing the wallpaper ----------------------------------------------------------

    /// Show the next image from the shuffled queue.
    pub async fn next(&self) -> Result<PathBuf> {
        let path = self.pick_next()?;
        self.apply(path).await
    }

    /// Show a specific image (it is copied into the library first).
    pub async fn set_image(&self, path: PathBuf) -> Result<()> {
        let path = library::import_image(&path).context("copying image into the library")?;
        self.apply(path).await.map(|_| ())
    }

    fn pick_next(&self) -> Result<PathBuf> {
        let mut st = self.state.lock().unwrap();

        if st.queue.is_empty() {
            let mut images = library::list_images().context("reading the image library")?;
            if images.is_empty() {
                bail!(
                    "the library is empty; add images with `wallexpress add <files or folder>` ({})",
                    library::library_dir()?.display()
                );
            }
            images.shuffle(&mut rand::rng());

            // Don't show the same image twice in a row across queue refills.
            let last = images.len() - 1;
            if images.len() > 1 && st.current.as_ref() == images.last() {
                images.swap(0, last);
            }
            st.queue = images;
        }

        Ok(st.queue.pop().expect("queue was just filled"))
    }

    async fn apply(&self, path: PathBuf) -> Result<PathBuf> {
        let setter = Arc::clone(&self.setter);
        let target = path.clone();
        let fit = self.state.lock().unwrap().config.fit;

        // The setter does blocking work (GSettings/dconf), so keep it off the async threads.
        tokio::task::spawn_blocking(move || setter.set(&target, fit))
            .await
            .context("wallpaper task panicked")??;

        {
            let mut st = self.state.lock().unwrap();
            st.current = Some(path.clone());
            st.last_change = Instant::now();
        }
        self.changed.notify_one(); // restart the countdown from now
        self.announce();
        Ok(path)
    }

    // --- the timer -----------------------------------------------------------------------

    /// The timer loop. Runs forever; cancel it by dropping the future.
    ///
    /// Each lap works out how long to sleep (until the next shuffle is due, or the next
    /// schedule boundary, whichever is sooner), then sleeps. Anything that changes the
    /// config or the wallpaper wakes it early so it can work the answer out again.
    pub async fn run_timer(&self) {
        loop {
            let wait = self.next_wait();
            tokio::select! {
                _ = sleep_or_forever(wait) => self.tick().await,
                _ = self.changed.notified() => {}
            }
        }
    }

    fn next_wait(&self) -> Option<Duration> {
        let st = self.state.lock().unwrap();
        let now = local_now();

        let until_shuffle = match st.config.effective(now).plan {
            Plan::Paused => None,
            Plan::Every(interval) => Some(interval.saturating_sub(st.last_change.elapsed())),
        };
        let until_boundary = st
            .config
            .until_next_boundary(now)
            .map(|d| d + BOUNDARY_MARGIN);

        let wait = [until_shuffle, until_boundary].into_iter().flatten().min();

        if st.config.schedules.is_empty() {
            wait // nothing depends on the clock: sleep as long as needed (or forever if paused)
        } else {
            Some(wait.map_or(RECHECK, |w| w.min(RECHECK)))
        }
    }

    /// Called after a sleep: shuffle if one is actually due (we may only have woken to
    /// re-check the clock or cross a schedule boundary).
    async fn tick(&self) {
        let due = {
            let mut st = self.state.lock().unwrap();
            match st.config.effective(local_now()).plan {
                Plan::Every(interval) if st.last_change.elapsed() >= interval => {
                    // Restart the countdown even if the shuffle below fails (empty library,
                    // say), so we retry once per interval instead of spinning.
                    st.last_change = Instant::now();
                    true
                }
                _ => false,
            }
        };

        if due {
            match self.next().await {
                Ok(path) => eprintln!("shuffled to {}", path.display()),
                Err(e) => eprintln!("shuffle failed: {e:#}"),
            }
        }

        // The clock moving on can change the effective interval or active rule by itself
        // (a schedule boundary), so always let the D-Bus layer have a look.
        self.announce();
    }
}

async fn sleep_or_forever(wait: Option<Duration>) {
    match wait {
        Some(d) => tokio::time::sleep(d).await,
        None => std::future::pending::<()>().await,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use wallexpress_core::setter::Result as SetterResult;

    use super::*;

    struct Stub;

    impl WallpaperSetter for Stub {
        fn name(&self) -> &'static str {
            "stub"
        }
        fn set(&self, _image: &Path, _fit: FitMode) -> SetterResult<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn refresh_library_drops_the_stale_queue() {
        let dir = std::env::temp_dir().join(format!("wallexpress-engine-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Must be set before the library folder is first looked up.
        std::env::set_var("XDG_DATA_HOME", &dir);
        let images = library::library_dir().unwrap();
        for name in ["a.png", "b.png"] {
            std::fs::write(images.join(name), b"x").unwrap();
        }

        let engine = Engine::new(Arc::new(Stub), Config::default());
        engine.next().await.unwrap();
        assert_eq!(engine.state.lock().unwrap().queue.len(), 1);

        // A new image arrives while a queue is in progress.
        std::fs::write(images.join("c.png"), b"x").unwrap();
        engine.refresh_library();
        assert!(engine.state.lock().unwrap().queue.is_empty());

        // The next shuffles work from a fresh listing, so the new image takes part.
        let mut seen = HashSet::new();
        for _ in 0..3 {
            seen.insert(engine.next().await.unwrap());
        }
        assert_eq!(seen.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

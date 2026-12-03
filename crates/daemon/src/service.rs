//! The D-Bus face of the engine: `org.wallexpress.Daemon1` on the session bus.
//!
//! Actions are methods. State is exposed as read-only properties, the standard D-Bus way to
//! publish values; `busctl --user introspect` and tools like `d-spy` show them.

use std::path::PathBuf;
use std::sync::Arc;

use wallexpress_core::config::{days_to_string, parse_days, parse_hhmm, Rule};
use wallexpress_core::setter::FitMode;
use zbus::{fdo, interface};

use crate::engine::Engine;

pub struct DaemonService {
    pub engine: Arc<Engine>,
}

fn fail(e: anyhow::Error) -> fdo::Error {
    fdo::Error::Failed(format!("{e:#}"))
}

fn bad_arg(message: String) -> fdo::Error {
    fdo::Error::Failed(message)
}

/// (name, from "HH:MM", to "HH:MM", days, every seconds (0 = none), pause)
type RuleRow = (String, String, String, String, u32, bool);

// Method names become PascalCase on the bus: next() -> Next, set_image() -> SetImage, ...
#[interface(name = "org.wallexpress.Daemon1")]
impl DaemonService {
    /// Shuffle to the next wallpaper now. Returns the image path.
    async fn next(&self) -> fdo::Result<String> {
        let path = self.engine.next().await.map_err(fail)?;
        Ok(path.display().to_string())
    }

    /// Show a specific image.
    async fn set_image(&self, path: String) -> fdo::Result<()> {
        self.engine
            .set_image(PathBuf::from(path))
            .await
            .map_err(fail)
    }

    fn pause(&self) -> fdo::Result<()> {
        self.engine.pause().map_err(fail)
    }

    fn resume(&self) -> fdo::Result<()> {
        self.engine.resume().map_err(fail)
    }

    fn set_interval(&self, seconds: u32) -> fdo::Result<()> {
        self.engine.set_interval(seconds).map_err(fail)
    }

    async fn set_fit(&self, fit: String) -> fdo::Result<()> {
        let fit: FitMode = fit.parse().map_err(bad_arg)?;
        self.engine.set_fit(fit).await.map_err(fail)
    }

    /// Add a time-of-day rule. Give `every` (seconds between shuffles) or `pause = true`.
    fn add_schedule(
        &self,
        name: String,
        from: String,
        to: String,
        days: String,
        every: u32,
        pause: bool,
    ) -> fdo::Result<()> {
        let rule = Rule {
            name: name.trim().to_string(),
            from: parse_hhmm(&from).map_err(bad_arg)?,
            to: parse_hhmm(&to).map_err(bad_arg)?,
            days: parse_days(&days).map_err(bad_arg)?,
            every: (every > 0).then_some(every),
            pause,
        };
        self.engine.add_schedule(rule).map_err(fail)
    }

    fn remove_schedule(&self, name: String) -> fdo::Result<()> {
        self.engine.remove_schedule(&name).map_err(fail)
    }

    /// Rules in priority order (the first match wins).
    fn list_schedules(&self) -> Vec<RuleRow> {
        self.engine
            .schedules()
            .into_iter()
            .map(|r| {
                (
                    r.name,
                    r.from.format("%H:%M").to_string(),
                    r.to.format("%H:%M").to_string(),
                    days_to_string(&r.days),
                    r.every.unwrap_or(0),
                    r.pause,
                )
            })
            .collect()
    }

    /// Tell the daemon the library changed (the CLI calls this after `add`, `fetch`, `get`).
    fn refresh_library(&self) {
        self.engine.refresh_library();
    }

    /// Re-read config.toml after a hand edit.
    fn reload(&self) -> fdo::Result<()> {
        self.engine.reload().map_err(fail)
    }

    // --- read-only properties ------------------------------------------------------------

    #[zbus(property)]
    fn paused(&self) -> bool {
        self.engine.snapshot().paused
    }

    /// The base interval (used when no rule applies).
    #[zbus(property)]
    fn base_interval(&self) -> u32 {
        self.engine.snapshot().base_interval
    }

    /// Seconds between shuffles right now; 0 means not shuffling.
    #[zbus(property)]
    fn effective_interval(&self) -> u32 {
        self.engine.snapshot().effective_interval
    }

    /// Name of the schedule rule in effect, or "".
    #[zbus(property)]
    fn active_rule(&self) -> String {
        self.engine.snapshot().active_rule
    }

    #[zbus(property)]
    fn current(&self) -> String {
        self.engine.snapshot().current
    }

    #[zbus(property)]
    fn fit_mode(&self) -> String {
        self.engine.snapshot().fit
    }
}

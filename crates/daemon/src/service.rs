//! The D-Bus face of the engine: `org.wallexpress.Daemon1` on the session bus.
//!
//! Actions are methods. State is exposed as read-only properties, the standard D-Bus way to
//! publish values; `busctl --user introspect` and tools like `d-spy` show them.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use wallexpress_core::config::{parse_days, parse_hhmm, Rule};
use wallexpress_core::setter::FitMode;
use zbus::object_server::InterfaceRef;
use zbus::{fdo, interface};

use crate::engine::{Engine, RuleRow};

pub struct DaemonService {
    pub engine: Arc<Engine>,
}

fn fail(e: anyhow::Error) -> fdo::Error {
    fdo::Error::Failed(format!("{e:#}"))
}

fn bad_arg(message: String) -> fdo::Error {
    fdo::Error::Failed(message)
}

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

    /// Rules in priority order (the first match wins). Same data as the `Schedules` property.
    fn list_schedules(&self) -> Vec<RuleRow> {
        self.engine.snapshot().schedules
    }

    /// The picture the desktop shows right now (whoever set it), or "" if unknown. Unlike
    /// `Current`, this includes wallpapers WallExpress never set.
    fn system_wallpaper(&self) -> String {
        self.engine
            .system_wallpaper()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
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

    /// Schedule rules in priority order: (name, from, to, days, every seconds or 0, pause).
    #[zbus(property)]
    fn schedules(&self) -> Vec<RuleRow> {
        self.engine.snapshot().schedules
    }
}

/// Watch the engine and send a `PropertiesChanged` signal for each property whose value
/// actually changed. This is what lets a UI stay up to date without polling.
pub async fn announce_changes(engine: Arc<Engine>, iface_ref: InterfaceRef<DaemonService>) {
    let mut events = engine.subscribe();
    let mut last = engine.snapshot();

    loop {
        match events.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }

        let now = engine.snapshot();
        if now == last {
            continue; // e.g. the 60 second clock re-check: nothing for clients to see
        }

        let iface = iface_ref.get().await;
        let ctx = iface_ref.signal_emitter();
        // A failed emit only means the bus is going away; nothing useful to do about it.
        if now.paused != last.paused {
            let _ = iface.paused_changed(ctx).await;
        }
        if now.base_interval != last.base_interval {
            let _ = iface.base_interval_changed(ctx).await;
        }
        if now.effective_interval != last.effective_interval {
            let _ = iface.effective_interval_changed(ctx).await;
        }
        if now.active_rule != last.active_rule {
            let _ = iface.active_rule_changed(ctx).await;
        }
        if now.current != last.current {
            let _ = iface.current_changed(ctx).await;
        }
        if now.fit != last.fit {
            let _ = iface.fit_mode_changed(ctx).await;
        }
        if now.schedules != last.schedules {
            let _ = iface.schedules_changed(ctx).await;
        }
        last = now;
    }
}

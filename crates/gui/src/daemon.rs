//! The app's view of the daemon: a D-Bus proxy (GDBus, so no extra runtime) that caches the
//! daemon's properties and tells us when they change.
//!
//! The daemon is what actually shuffles; the app only asks it to do things and shows what it
//! reports. If the daemon isn't running we start it: through D-Bus activation when installed
//! (the systemd user unit), or else by running the `wallexpressd` that sits next to the app,
//! which is what makes a plain `cargo build` work without installing anything.

use std::process::{Command, Stdio};
use std::time::Duration;

use gtk::gio::{self, prelude::*};
use gtk::glib;

const BUS_NAME: &str = "org.wallexpress.Daemon";
const OBJECT_PATH: &str = "/org/wallexpress/Daemon";
const INTERFACE: &str = "org.wallexpress.Daemon1";

/// (name, from "HH:MM", to "HH:MM", days, every seconds or 0, pause)
pub type RuleRow = (String, String, String, String, u32, bool);

#[derive(Clone)]
pub struct Daemon {
    proxy: gio::DBusProxy,
}

impl Daemon {
    /// Connect to the session bus and the daemon (starting it if needed).
    pub async fn connect() -> Result<Self, glib::Error> {
        let proxy = gio::DBusProxy::for_bus_future(
            gio::BusType::Session,
            gio::DBusProxyFlags::NONE,
            None,
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE,
        )
        .await?;
        Ok(Self { proxy })
    }

    /// Make sure the daemon is running, starting it if needed.
    pub async fn start(&self) -> Result<(), String> {
        if self.running() {
            return Ok(());
        }

        // Installed: ask the bus to start it (this goes through the systemd user unit).
        let activated = self
            .proxy
            .connection()
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "StartServiceByName",
                Some(&(BUS_NAME, 0u32).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                10_000,
            )
            .await
            .is_ok();

        // Not installed ("the name is not activatable"): run the binary ourselves.
        if !activated {
            spawn_daemon_binary()?;
        }

        for _ in 0..60 {
            if self.running() {
                return Ok(());
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
        Err("the daemon did not start; run wallexpressd in a terminal to see why".to_string())
    }

    /// Run `f` whenever a property changes or the daemon appears or disappears.
    pub fn connect_changed(&self, f: impl Fn(&Daemon) + 'static) {
        let f = std::rc::Rc::new(f);
        for signal in ["g-properties-changed", "notify::g-name-owner"] {
            let (this, f) = (self.clone(), f.clone());
            self.proxy.connect_local(signal, false, move |_| {
                f(&this);
                None
            });
        }
    }

    /// Is the daemon on the bus right now?
    pub fn running(&self) -> bool {
        self.proxy.name_owner().is_some()
    }

    fn prop<T: glib::variant::FromVariant>(&self, name: &str) -> Option<T> {
        self.proxy.cached_property(name)?.get::<T>()
    }

    pub fn paused(&self) -> bool {
        self.prop("Paused").unwrap_or(false)
    }
    pub fn base_interval(&self) -> u32 {
        self.prop("BaseInterval").unwrap_or(0)
    }
    /// Seconds between shuffles right now; 0 means not shuffling.
    pub fn effective_interval(&self) -> u32 {
        self.prop("EffectiveInterval").unwrap_or(0)
    }
    pub fn active_rule(&self) -> String {
        self.prop("ActiveRule").unwrap_or_default()
    }
    pub fn current(&self) -> String {
        self.prop("Current").unwrap_or_default()
    }
    pub fn fit_mode(&self) -> String {
        self.prop("FitMode").unwrap_or_default()
    }
    pub fn schedules(&self) -> Vec<RuleRow> {
        self.prop("Schedules").unwrap_or_default()
    }

    /// Call a daemon method. Errors come back as readable text.
    pub async fn call(
        &self,
        method: &str,
        args: Option<glib::Variant>,
    ) -> Result<glib::Variant, String> {
        self.start().await?;
        self.proxy
            .call_future(method, args.as_ref(), gio::DBusCallFlags::NONE, 30_000)
            .await
            .map_err(|mut e| {
                gio::DBusError::strip_remote_error(&mut e);
                e.message().to_string()
            })
    }
}

/// Start `wallexpressd` detached from us (its own process group, so closing the app or
/// pressing Ctrl+C in the terminal that launched it doesn't stop the shuffling).
fn spawn_daemon_binary() -> Result<(), String> {
    use std::os::unix::process::CommandExt;

    // Next to this program first (a cargo build puts both in target/debug), then PATH.
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("wallexpressd")))
        .filter(|path| path.is_file());
    let program = beside.unwrap_or_else(|| "wallexpressd".into());

    let mut child = Command::new(&program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| {
            format!(
                "could not start the daemon ({}: {e}). Build it with \
                 “cargo build -p wallexpress-daemon”, or install everything with \
                 packaging/install-user.sh",
                program.display()
            )
        })?;
    // Reap it when it exits, so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

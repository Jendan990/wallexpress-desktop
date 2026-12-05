mod engine;
mod service;

use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::signal::unix::{signal, SignalKind};
use wallexpress_core::config::{Config, ConfigError};
use wallexpress_core::setter::WallpaperSetter;

use crate::engine::Engine;
use crate::service::DaemonService;

const BUS_NAME: &str = "org.wallexpress.Daemon";
const OBJECT_PATH: &str = "/org/wallexpress/Daemon";

/// sysexits.h `EX_CONFIG`. The systemd unit lists it in `RestartPreventExitStatus`, so a
/// broken config.toml gives one clear error instead of a restart loop.
const EXIT_CONFIG: u8 = 78;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            if e.downcast_ref::<ConfigError>().is_some() {
                ExitCode::from(EXIT_CONFIG)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

async fn run() -> Result<()> {
    // A config that exists but is invalid stops us here. We never overwrite it.
    let config = Config::load().context("loading the config file")?;
    let config_path = Config::path()?;
    if !config_path.exists() {
        config.save().context("writing the default config file")?;
        eprintln!("created {}", config_path.display());
    }
    eprintln!("config: {}", config_path.display());

    let setter: Arc<dyn WallpaperSetter> =
        Arc::from(wallexpress_setter::detect().context("no wallpaper backend for this desktop")?);
    eprintln!("using backend: {}", setter.name());

    let engine = Arc::new(Engine::new(setter, config));

    // Claim our name on the session bus and publish the object. The connection must
    // stay alive (hence `_conn`), because dropping it removes us from the bus.
    let _conn = zbus::connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(
            OBJECT_PATH,
            DaemonService {
                engine: Arc::clone(&engine),
            },
        )?
        .build()
        .await
        .with_context(|| {
            format!("could not claim {BUS_NAME} on the session bus (already running?)")
        })?;
    eprintln!("listening on the session bus as {BUS_NAME}");

    // Announce changes to clients (PropertiesChanged) as the engine's state moves.
    let iface_ref = _conn
        .object_server()
        .interface::<_, DaemonService>(OBJECT_PATH)
        .await?;
    tokio::spawn(service::announce_changes(Arc::clone(&engine), iface_ref));

    // systemd stops services with SIGTERM; Ctrl-C is SIGINT.
    let mut sigterm = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = engine.run_timer() => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = sigterm.recv() => {}
    }
    eprintln!("shutting down");
    Ok(())
}

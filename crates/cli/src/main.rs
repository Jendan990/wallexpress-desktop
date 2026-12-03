use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use wallexpress_core::config::{format_duration, parse_duration, Config};
use wallexpress_core::meta::{self, ImageMeta};
use wallexpress_core::{library, setter::FitMode};
use wallexpress_providers::{
    existing_download, parse_ratio, parse_resolution, Photo, Provider, ProviderError, SearchQuery,
    Sort,
};

/// D-Bus client for the daemon. The literals must match the daemon's
/// `#[interface(name = ...)]`, bus name and object path.
#[zbus::proxy(
    interface = "org.wallexpress.Daemon1",
    default_service = "org.wallexpress.Daemon",
    default_path = "/org/wallexpress/Daemon"
)]
trait Daemon {
    fn next(&self) -> zbus::Result<String>;
    fn set_image(&self, path: &str) -> zbus::Result<()>;
    fn pause(&self) -> zbus::Result<()>;
    fn resume(&self) -> zbus::Result<()>;
    fn set_interval(&self, seconds: u32) -> zbus::Result<()>;
    fn set_fit(&self, fit: &str) -> zbus::Result<()>;
    fn add_schedule(
        &self,
        name: &str,
        from: &str,
        to: &str,
        days: &str,
        every: u32,
        pause: bool,
    ) -> zbus::Result<()>;
    fn remove_schedule(&self, name: &str) -> zbus::Result<()>;
    fn list_schedules(&self) -> zbus::Result<Vec<(String, String, String, String, u32, bool)>>;
    fn reload(&self) -> zbus::Result<()>;
    fn refresh_library(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn paused(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn base_interval(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn effective_interval(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_rule(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn current(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn fit_mode(&self) -> zbus::Result<String>;
}

#[derive(Parser)]
#[command(name = "wallexpress", version, about = "Wallpaper manager for Linux")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Set an image as the wallpaper right now (no daemon needed)
    Set {
        /// Path to the image
        image: PathBuf,
        /// zoom, scaled, stretched, centered, spanned or tiled
        #[arg(long, default_value = "zoom")]
        fit: FitMode,
        /// Use the file where it is instead of copying it into the library
        #[arg(long)]
        no_copy: bool,
    },
    /// Show what WallExpress detects about this system
    Info,
    /// Copy images (or every image in a folder) into the library
    Add {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
    },
    /// List the online sources
    Sources,
    /// Search an online source for wallpapers
    Search {
        #[command(flatten)]
        filters: Filters,
        /// Which page of results to show
        #[arg(long, default_value_t = 1)]
        page: u32,
    },
    /// Download wallpapers matching a search into the library
    Fetch {
        #[command(flatten)]
        filters: Filters,
        /// How many new images to download
        #[arg(short = 'n', long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=100))]
        count: u32,
        /// Also set the first new image as the wallpaper right now
        #[arg(long)]
        set: bool,
    },
    /// Download one wallpaper by its id (as shown by `search`)
    Get {
        id: String,
        /// Which source the id belongs to
        #[arg(long, default_value = "wallhaven")]
        source: String,
        /// Also set it as the wallpaper right now
        #[arg(long)]
        set: bool,
    },
    /// Print the path of the config file
    Config,

    /// Shuffle to the next wallpaper now (daemon)
    Next,
    /// Pause automatic shuffling (daemon)
    Pause,
    /// Resume automatic shuffling (daemon)
    Resume,
    /// Change the base shuffle interval: seconds, or 90s / 10m / 2h (daemon)
    Interval {
        #[arg(value_parser = parse_duration)]
        every: u32,
    },
    /// Change how images are fitted to the screen (daemon)
    Fit { mode: FitMode },
    /// Manage time-of-day schedules (daemon)
    Schedule {
        #[command(subcommand)]
        action: ScheduleCmd,
    },
    /// Re-read the config file after editing it by hand (daemon)
    Reload,
    /// Show the daemon's state
    Status,
}

/// What to look for; shared by `search` and `fetch`.
#[derive(Args, Clone)]
struct Filters {
    /// Search words (leave empty to browse)
    query: Vec<String>,
    /// Which source to use (see `wallexpress sources`)
    #[arg(long, default_value = "wallhaven")]
    source: String,
    /// Minimum resolution, WIDTHxHEIGHT (use 0x0 for no limit)
    #[arg(long, value_parser = parse_resolution, default_value = "1920x1080")]
    min_res: (u32, u32),
    /// Aspect ratio, e.g. 16x9
    #[arg(long, value_parser = parse_ratio)]
    ratio: Option<String>,
    /// relevance, random, latest, views, favorites or toplist
    #[arg(long, default_value = "relevance")]
    sort: Sort,
    /// general, anime, people (comma separated; default: all)
    #[arg(long, value_delimiter = ',')]
    category: Vec<String>,
}

impl Filters {
    fn to_query(&self, page: u32) -> SearchQuery {
        SearchQuery {
            text: self.query.join(" "),
            page,
            min_resolution: Some(self.min_res),
            ratio: self.ratio.clone(),
            sort: self.sort,
            categories: self.category.clone(),
        }
    }
}

#[derive(Subcommand)]
enum ScheduleCmd {
    /// Add a rule, e.g.: schedule add work --from 09:00 --to 17:00 --days mon-fri --every 1h
    Add {
        /// A name for the rule (use quotes if it has spaces)
        name: String,
        /// Start time, 24-hour HH:MM
        #[arg(long)]
        from: String,
        /// End time, 24-hour HH:MM. Earlier than --from means it runs past midnight.
        #[arg(long)]
        to: String,
        /// mon-fri, sat,sun, weekdays, weekends or all
        #[arg(long, default_value = "all")]
        days: String,
        /// Shuffle interval while the rule is active: 90, 90s, 10m, 2h
        #[arg(long, value_parser = parse_duration, required_unless_present = "pause", conflicts_with = "pause")]
        every: Option<u32>,
        /// Don't shuffle at all while the rule is active
        #[arg(long)]
        pause: bool,
    },
    /// List rules. The first rule that matches the current time wins.
    List,
    /// Remove a rule by name
    Remove { name: String },
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(e) = run().await {
        // `{:#}` prints the whole cause chain on one line, without a backtrace.
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Set {
            image,
            fit,
            no_copy,
        } => set(image, fit, no_copy),
        Command::Info => info(),
        Command::Add { paths } => {
            add(paths)?;
            notify_daemon().await;
            Ok(())
        }
        Command::Sources => sources(),
        Command::Search { filters, page } => search(&filters, page),
        Command::Fetch {
            filters,
            count,
            set: set_now,
        } => {
            fetch(&filters, count, set_now)?;
            notify_daemon().await;
            Ok(())
        }
        Command::Get {
            id,
            source,
            set: set_now,
        } => {
            get(&id, &source, set_now)?;
            notify_daemon().await;
            Ok(())
        }
        Command::Config => config(),

        Command::Next => {
            let shown = connect().await?.next().await.map_err(friendly)?;
            println!("Now showing {shown}");
            Ok(())
        }
        Command::Pause => {
            connect().await?.pause().await.map_err(friendly)?;
            println!("Paused");
            Ok(())
        }
        Command::Resume => {
            connect().await?.resume().await.map_err(friendly)?;
            println!("Resumed");
            Ok(())
        }
        Command::Interval { every } => {
            connect()
                .await?
                .set_interval(every)
                .await
                .map_err(friendly)?;
            println!("Shuffling every {}", format_duration(every));
            Ok(())
        }
        Command::Fit { mode } => {
            connect()
                .await?
                .set_fit(&mode.to_string())
                .await
                .map_err(friendly)?;
            println!("Fit mode: {mode}");
            Ok(())
        }
        Command::Reload => {
            connect().await?.reload().await.map_err(friendly)?;
            println!("Config reloaded");
            Ok(())
        }
        Command::Schedule { action } => schedule(action).await,
        Command::Status => status().await,
    }
}

async fn connect() -> Result<DaemonProxy<'static>> {
    let conn = zbus::Connection::session()
        .await
        .context("could not connect to the session bus")?;
    // The daemon doesn't announce property changes yet, so don't cache: always ask it.
    DaemonProxy::builder(&conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(friendly)
}

/// Turn D-Bus errors into something a human can act on.
fn friendly(e: zbus::Error) -> anyhow::Error {
    if let zbus::Error::MethodError(name, detail, _) = &e {
        match name.as_str() {
            "org.freedesktop.DBus.Error.ServiceUnknown" => {
                return anyhow!(
                    "the WallExpress daemon is not running (start it with `wallexpressd`)"
                );
            }
            // Our own daemon's errors: show just its message.
            "org.freedesktop.DBus.Error.Failed" => {
                if let Some(message) = detail {
                    return anyhow!("{message}");
                }
            }
            _ => {}
        }
    }
    anyhow::Error::new(e)
}

async fn status() -> Result<()> {
    let d = connect().await?;
    let paused = d.paused().await.map_err(friendly)?;
    let base = d.base_interval().await.map_err(friendly)?;
    let effective = d.effective_interval().await.map_err(friendly)?;
    let rule = d.active_rule().await.map_err(friendly)?;
    let current = d.current().await.map_err(friendly)?;
    let fit = d.fit_mode().await.map_err(friendly)?;

    let state = if paused {
        "paused (manually)".to_string()
    } else if effective == 0 {
        format!("paused by schedule \"{rule}\"")
    } else {
        "running".to_string()
    };
    let interval = match (effective, rule.is_empty()) {
        (0, _) => format!("{} (base)", format_duration(base)),
        (e, true) => format_duration(e),
        (e, false) => format!(
            "{} (schedule \"{rule}\"; base {})",
            format_duration(e),
            format_duration(base)
        ),
    };

    println!("state    : {state}");
    println!("interval : {interval}");
    println!("fit      : {fit}");
    println!(
        "current  : {}",
        if current.is_empty() {
            "(none yet)"
        } else {
            &current
        }
    );
    if !current.is_empty() {
        if let Some(source) = meta::load(Path::new(&current)) {
            println!("source   : {}", source.credit());
        }
    }
    Ok(())
}

/// Tell a running daemon that the library changed. Silent if it isn't running.
async fn notify_daemon() {
    if let Ok(daemon) = connect().await {
        let _ = daemon.refresh_library().await;
    }
}

// --- online sources ------------------------------------------------------------------------

fn provider(id: &str) -> Result<Box<dyn Provider>> {
    wallexpress_providers::by_id(id).ok_or_else(|| {
        let known: Vec<&str> = wallexpress_providers::all()
            .iter()
            .map(|p| p.id())
            .collect();
        anyhow!("unknown source '{id}' (available: {})", known.join(", "))
    })
}

fn sources() -> Result<()> {
    println!("{:<12} {:<12} NOTES", "ID", "NAME");
    for p in wallexpress_providers::all() {
        println!("{:<12} {:<12} {}", p.id(), p.name(), p.notes());
    }
    Ok(())
}

fn human_size(bytes: Option<u64>) -> String {
    match bytes {
        None => "-".to_string(),
        Some(b) if b >= 1_048_576 => format!("{:.1} MB", b as f64 / 1_048_576.0),
        Some(b) => format!("{} KB", b.div_ceil(1024)),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn search(filters: &Filters, page: u32) -> Result<()> {
    let provider = provider(&filters.source)?;
    let result = provider.search(&filters.to_query(page))?;

    if result.photos.is_empty() {
        println!("No results. Try other words, or a lower --min-res.");
        return Ok(());
    }

    println!("{:<10} {:<11} {:>8}  PAGE", "ID", "RESOLUTION", "SIZE");
    for p in &result.photos {
        println!(
            "{:<10} {:<11} {:>8}  {}",
            p.id,
            format!("{}x{}", p.width, p.height),
            human_size(p.file_size),
            p.page_url
        );
    }
    println!(
        "\npage {} of {} ({} results). Download one with `wallexpress get <ID>`, or several with `wallexpress fetch ...`.",
        result.page, result.last_page, result.total
    );
    Ok(())
}

/// Download one photo into the library unless it's already there. Returns the path and
/// whether it was newly downloaded.
fn save_photo(provider: &dyn Provider, photo: &Photo) -> Result<(PathBuf, bool), ProviderError> {
    let dir = library::library_dir()?;
    if let Some(path) = existing_download(&dir, photo.provider, &photo.id) {
        return Ok((path, false));
    }

    let path = provider.download(photo, &dir)?;

    let source = ImageMeta::new(
        photo.provider,
        &photo.id,
        &photo.page_url,
        photo.author.clone(),
        photo.author_url.clone(),
    );
    if let Err(e) = meta::save(&path, &source) {
        eprintln!(
            "warning: could not save the source info for {}: {e}",
            file_name(&path)
        );
    }
    Ok((path, true))
}

/// Don't page through results forever on a single `fetch`.
const MAX_PAGES: u32 = 10;

fn fetch(filters: &Filters, count: u32, set_now: bool) -> Result<()> {
    let provider = provider(&filters.source)?;
    let (mut new, mut skipped, mut failed) = (Vec::<PathBuf>::new(), 0u32, 0u32);

    let mut page = 1;
    'pages: while page <= MAX_PAGES {
        let result = provider.search(&filters.to_query(page))?;
        if result.photos.is_empty() {
            break;
        }
        for photo in &result.photos {
            if new.len() as u32 >= count {
                break 'pages;
            }
            match save_photo(provider.as_ref(), photo) {
                Ok((path, true)) => {
                    println!(
                        "+ {}  ({}x{}, {})",
                        file_name(&path),
                        photo.width,
                        photo.height,
                        human_size(photo.file_size)
                    );
                    new.push(path);
                }
                Ok((_, false)) => skipped += 1,
                // Rate limit: stop at once, everything after it would fail too.
                Err(e @ ProviderError::RateLimited { .. }) => return Err(e.into()),
                Err(e) => {
                    eprintln!("! {}: {e}", photo.id);
                    failed += 1;
                }
            }
        }
        if page >= result.last_page {
            break;
        }
        page += 1;
    }

    if new.is_empty() && skipped == 0 && failed == 0 {
        println!("Nothing matched. Try other words, or a lower --min-res.");
        return Ok(());
    }

    let mut summary = format!("Downloaded {} new image(s)", new.len());
    if skipped > 0 {
        summary += &format!(", skipped {skipped} you already have");
    }
    if failed > 0 {
        summary += &format!(", {failed} failed");
    }
    println!("{summary}. Library: {}", library::library_dir()?.display());

    if set_now {
        if let Some(first) = new.first() {
            set_downloaded(first)?;
        }
    }
    Ok(())
}

fn get(id: &str, source: &str, set_now: bool) -> Result<()> {
    let provider = provider(source)?;
    let photo = provider.photo(id)?;
    let (path, is_new) = save_photo(provider.as_ref(), &photo)?;

    println!(
        "{} {}",
        if is_new {
            "Downloaded"
        } else {
            "Already in the library:"
        },
        path.display()
    );
    if let Some(source) = meta::load(&path) {
        println!("source: {}", source.credit());
    }
    if set_now {
        set_downloaded(&path)?;
    }
    Ok(())
}

/// Set a library image as the wallpaper, using the fit mode from the config.
fn set_downloaded(path: &Path) -> Result<()> {
    let fit = Config::load()?.fit;
    set(path.to_path_buf(), fit, true)
}

async fn schedule(action: ScheduleCmd) -> Result<()> {
    let d = connect().await?;
    match action {
        ScheduleCmd::Add {
            name,
            from,
            to,
            days,
            every,
            pause,
        } => {
            d.add_schedule(&name, &from, &to, &days, every.unwrap_or(0), pause)
                .await
                .map_err(friendly)?;
            println!("Added schedule \"{name}\"");
        }
        ScheduleCmd::Remove { name } => {
            d.remove_schedule(&name).await.map_err(friendly)?;
            println!("Removed schedule \"{name}\"");
        }
        ScheduleCmd::List => {
            let rules = d.list_schedules().await.map_err(friendly)?;
            if rules.is_empty() {
                println!("No schedules. Add one with `wallexpress schedule add --help`.");
                return Ok(());
            }
            println!(
                "{:<20} {:<5}  {:<5}  {:<26} ACTION",
                "NAME", "FROM", "TO", "DAYS"
            );
            for (name, from, to, days, every, pause) in rules {
                let action = if pause {
                    "pause".to_string()
                } else {
                    format!("every {}", format_duration(every))
                };
                println!("{name:<20} {from:<5}  {to:<5}  {days:<26} {action}");
            }
        }
    }
    Ok(())
}

fn config() -> Result<()> {
    let path = Config::path()?;
    println!("{}", path.display());
    if !path.exists() {
        eprintln!("(it doesn't exist yet: the daemon creates it on first start)");
    }
    Ok(())
}

fn set(image: PathBuf, fit: FitMode, no_copy: bool) -> Result<()> {
    if !image.is_file() {
        bail!("not a file: {}", image.display());
    }
    if !library::is_supported_image(&image) {
        bail!("unsupported image type: {}", image.display());
    }

    let target = if no_copy {
        image
    } else {
        library::import_image(&image).context("copying image into the library")?
    };

    let setter = wallexpress_setter::detect().context("no wallpaper backend for this desktop")?;
    setter.set(&target, fit)?;

    println!("Wallpaper set via {}: {}", setter.name(), target.display());
    Ok(())
}

fn add(paths: Vec<PathBuf>) -> Result<()> {
    let mut added = 0;

    for path in paths {
        let files: Vec<PathBuf> = if path.is_dir() {
            fs::read_dir(&path)
                .with_context(|| format!("reading {}", path.display()))?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|p| p.is_file())
                .collect()
        } else {
            vec![path]
        };

        for file in files {
            if !library::is_supported_image(&file) {
                eprintln!("skipping (not a supported image): {}", file.display());
                continue;
            }
            library::import_image(&file)
                .with_context(|| format!("importing {}", file.display()))?;
            added += 1;
        }
    }

    println!(
        "Added {added} image(s) to {}",
        library::library_dir()?.display()
    );
    Ok(())
}

fn info() -> Result<()> {
    println!("session type : {}", wallexpress_setter::session_type());
    println!(
        "desktop      : {}",
        wallexpress_setter::current_desktops().join(":")
    );
    println!("library      : {}", library::library_dir()?.display());
    println!("config       : {}", Config::path()?.display());
    match wallexpress_setter::detect() {
        Ok(setter) => println!("backend      : {}", setter.name()),
        Err(e) => println!("backend      : none ({e})"),
    }
    Ok(())
}

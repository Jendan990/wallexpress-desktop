//! Persistent configuration (`~/.config/wallexpress/config.toml`): base settings plus
//! time-of-day schedule rules.
//!
//! This module is pure data and logic. It never touches D-Bus or the desktop, which keeps
//! it easy to unit-test. The daemon owns the file at runtime.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Datelike, NaiveDateTime, NaiveTime, Weekday};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::setter::FitMode;

pub const MIN_INTERVAL_SECS: u32 = 5;
pub const DEFAULT_INTERVAL_SECS: u32 = 30 * 60;

const HEADER: &str = "\
# WallExpress configuration.
# Edit by hand if you like, then run `wallexpress reload` to apply the changes.
# Comments are not preserved when settings are changed through the CLI.

";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{path}: {message}")]
    File { path: PathBuf, message: String },
    #[error("{0}")]
    Invalid(String),
}

fn file_err(path: &Path, e: impl std::fmt::Display) -> ConfigError {
    ConfigError::File {
        path: path.to_path_buf(),
        message: e.to_string(),
    }
}

fn check_interval(secs: u32) -> Result<(), String> {
    if secs < MIN_INTERVAL_SECS {
        Err(format!(
            "interval must be at least {MIN_INTERVAL_SECS} seconds"
        ))
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// The config file
// ---------------------------------------------------------------------------------------

fn default_interval() -> u32 {
    DEFAULT_INTERVAL_SECS
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)] // a typo like `intervall_secs` is an error, not silently ignored
pub struct Config {
    /// Seconds between shuffles when no schedule rule applies.
    #[serde(default = "default_interval")]
    pub interval_secs: u32,
    #[serde(default)]
    pub fit: FitMode,
    /// Manual pause. Overrides every schedule rule.
    #[serde(default)]
    pub paused: bool,
    /// Time-of-day rules. The first rule that matches the current time wins.
    #[serde(default, rename = "schedule", skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<Rule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval_secs: DEFAULT_INTERVAL_SECS,
            fit: FitMode::default(),
            paused: false,
            schedules: Vec::new(),
        }
    }
}

impl Config {
    /// `~/.config/wallexpress/config.toml` (follows `XDG_CONFIG_HOME`).
    pub fn path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("org", "wallexpress", "WallExpress")
            .ok_or_else(|| ConfigError::Invalid("could not determine the home directory".into()))?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    /// Load the config; a missing file means "all defaults".
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(&Self::path()?)
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|msg| file_err(path, msg)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(file_err(path, e)),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        config.validate().map_err(|e| e.to_string())?;
        Ok(config)
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to(&Self::path()?)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let body = toml::to_string_pretty(self).map_err(|e| file_err(path, e))?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| file_err(dir, e))?;
        }
        // Write a temporary file, then rename it over the real one. A rename is atomic, so a
        // crash can never leave a half-written config behind.
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("{HEADER}{body}")).map_err(|e| file_err(&tmp, e))?;
        fs::rename(&tmp, path).map_err(|e| file_err(path, e))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        check_interval(self.interval_secs).map_err(ConfigError::Invalid)?;

        let mut seen: Vec<String> = Vec::new();
        for rule in &self.schedules {
            rule.validate().map_err(ConfigError::Invalid)?;
            let key = rule.name.trim().to_lowercase();
            if seen.contains(&key) {
                return Err(ConfigError::Invalid(format!(
                    "duplicate schedule name '{}'",
                    rule.name
                )));
            }
            seen.push(key);
        }
        Ok(())
    }

    pub fn remove_rule(&mut self, name: &str) -> Result<(), ConfigError> {
        let before = self.schedules.len();
        self.schedules
            .retain(|r| !r.name.trim().eq_ignore_ascii_case(name.trim()));
        if self.schedules.len() == before {
            return Err(ConfigError::Invalid(format!("no schedule named '{name}'")));
        }
        Ok(())
    }

    /// What the shuffler should be doing at `now` (local wall-clock time).
    pub fn effective(&self, now: NaiveDateTime) -> Effective {
        if self.paused {
            return Effective {
                plan: Plan::Paused,
                rule: None,
            };
        }

        match self.schedules.iter().find(|r| r.is_active(now)) {
            Some(rule) if rule.pause => Effective {
                plan: Plan::Paused,
                rule: Some(rule.name.clone()),
            },
            Some(rule) => Effective {
                plan: Plan::Every(Duration::from_secs(
                    rule.every.unwrap_or(self.interval_secs) as u64,
                )),
                rule: Some(rule.name.clone()),
            },
            None => Effective {
                plan: Plan::Every(Duration::from_secs(self.interval_secs as u64)),
                rule: None,
            },
        }
    }

    /// Time until the next moment any rule starts or ends (those are the only moments the
    /// answer of [`Config::effective`] can change by itself). `None` if there are no rules.
    pub fn until_next_boundary(&self, now: NaiveDateTime) -> Option<Duration> {
        const DAY_NANOS: i64 = 86_400 * 1_000_000_000;
        let t = now.time();

        self.schedules
            .iter()
            .flat_map(|r| [r.from, r.to])
            .map(|edge| {
                let mut nanos = edge
                    .signed_duration_since(t)
                    .num_nanoseconds()
                    .unwrap_or(DAY_NANOS);
                if nanos <= 0 {
                    nanos += DAY_NANOS; // that edge already passed today: next one is tomorrow
                }
                Duration::from_nanos(nanos as u64)
            })
            .min()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Paused,
    Every(Duration),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub plan: Plan,
    /// Name of the schedule rule that decided `plan`, if one did.
    pub rule: Option<String>,
}

// ---------------------------------------------------------------------------------------
// Schedule rules
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub name: String,
    /// Start of the window, 24-hour `HH:MM`.
    #[serde(with = "hhmm")]
    pub from: NaiveTime,
    /// End of the window (exclusive). If earlier than `from`, the window crosses midnight.
    #[serde(with = "hhmm")]
    pub to: NaiveTime,
    /// Days the window applies to; empty means every day. For a window that crosses
    /// midnight, the day is the one it *starts* on.
    #[serde(default, with = "weekdays", skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Weekday>,
    /// Seconds between shuffles while this rule is active...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<u32>,
    /// ...or `true` to not shuffle at all while it is active. Set exactly one of the two.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pause: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Rule {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("a schedule needs a name".into());
        }
        if self.from == self.to {
            return Err(format!(
                "schedule '{}': `from` and `to` must be different times",
                self.name
            ));
        }
        match (self.every, self.pause) {
            (Some(_), true) => Err(format!(
                "schedule '{}': set either `every` or `pause`, not both",
                self.name
            )),
            (None, false) => Err(format!(
                "schedule '{}': set `every` (seconds between shuffles) or `pause = true`",
                self.name
            )),
            (Some(secs), false) => {
                check_interval(secs).map_err(|e| format!("schedule '{}': {e}", self.name))
            }
            (None, true) => Ok(()),
        }
    }

    fn day_matches(&self, day: Weekday) -> bool {
        self.days.is_empty() || self.days.contains(&day)
    }

    pub fn is_active(&self, now: NaiveDateTime) -> bool {
        let t = now.time();
        if self.from < self.to {
            self.day_matches(now.weekday()) && t >= self.from && t < self.to
        } else {
            // Crosses midnight. Late part: today's evening. Early part: the tail of a window
            // that started yesterday, so it's *yesterday's* weekday that has to match.
            (t >= self.from && self.day_matches(now.weekday()))
                || (t < self.to && self.day_matches(now.weekday().pred()))
        }
    }
}

mod hhmm {
    use chrono::NaiveTime;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(t: &NaiveTime, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&t.format("%H:%M").to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveTime, D::Error> {
        let text = String::deserialize(d)?;
        super::parse_hhmm(&text).map_err(serde::de::Error::custom)
    }
}

mod weekdays {
    use chrono::Weekday;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(days: &[Weekday], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(days.iter().map(|d| super::day_name(*d)))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Weekday>, D::Error> {
        let names = Vec::<String>::deserialize(d)?;
        names
            .iter()
            .map(|n| super::parse_day(n))
            .collect::<Result<_, _>>()
            .map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------------------
// Parsing and formatting helpers (shared by the daemon and the CLI)
// ---------------------------------------------------------------------------------------

const ALL_DAYS: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

pub fn day_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "mon",
        Weekday::Tue => "tue",
        Weekday::Wed => "wed",
        Weekday::Thu => "thu",
        Weekday::Fri => "fri",
        Weekday::Sat => "sat",
        Weekday::Sun => "sun",
    }
}

pub fn parse_day(s: &str) -> Result<Weekday, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "mon" | "monday" => Ok(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Ok(Weekday::Tue),
        "wed" | "wednesday" => Ok(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Ok(Weekday::Thu),
        "fri" | "friday" => Ok(Weekday::Fri),
        "sat" | "saturday" => Ok(Weekday::Sat),
        "sun" | "sunday" => Ok(Weekday::Sun),
        other => Err(format!(
            "unknown day '{other}' (use mon, tue, wed, thu, fri, sat or sun)"
        )),
    }
}

/// Parse a days spec: `mon-fri`, `sat,sun`, `fri-mon` (wraps around the week), `weekdays`,
/// `weekends`, or `all`. An empty result means "every day".
pub fn parse_days(spec: &str) -> Result<Vec<Weekday>, String> {
    let spec = spec.trim().to_ascii_lowercase();

    let mut days: Vec<Weekday> = match spec.as_str() {
        "" | "all" | "every" | "everyday" | "daily" => Vec::new(),
        "weekdays" => ALL_DAYS[..5].to_vec(),
        "weekends" => ALL_DAYS[5..].to_vec(),
        _ => {
            let mut out = Vec::new();
            for part in spec.split(',') {
                match part.split_once('-') {
                    Some((a, b)) => {
                        let (start, end) = (parse_day(a)?, parse_day(b)?);
                        let mut d = start;
                        loop {
                            out.push(d);
                            if d == end {
                                break;
                            }
                            d = d.succ();
                        }
                    }
                    None => out.push(parse_day(part)?),
                }
            }
            out
        }
    };

    days.sort_by_key(|d| d.num_days_from_monday());
    days.dedup();
    if days.len() == 7 {
        days.clear();
    }
    Ok(days)
}

pub fn days_to_string(days: &[Weekday]) -> String {
    if days.is_empty() {
        "every day".to_string()
    } else {
        days.iter()
            .map(|d| day_name(*d))
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// 24-hour `HH:MM`.
pub fn parse_hhmm(s: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M")
        .map_err(|_| format!("'{s}' is not a time of day (use 24-hour HH:MM, like 09:30)"))
}

/// `90`, `90s`, `10m`, `2h` or `1d` -> seconds.
pub fn parse_duration(spec: &str) -> Result<u32, String> {
    let s = spec.trim().to_ascii_lowercase();
    let (digits, unit) = match s.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => s.split_at(i),
        None => (s.as_str(), "s"),
    };

    let bad = || format!("'{spec}' is not a duration (examples: 90, 90s, 10m, 2h)");
    let n: u32 = digits.parse().map_err(|_| bad())?;
    let multiplier: u32 = match unit.trim() {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 3600,
        "d" => 86_400,
        _ => return Err(bad()),
    };
    n.checked_mul(multiplier)
        .ok_or_else(|| format!("'{spec}' is too long"))
}

/// Seconds -> `1h30m`, `10m`, `45s`.
pub fn format_duration(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut out = String::new();
    if h > 0 {
        out += &format!("{h}h");
    }
    if m > 0 {
        out += &format!("{m}m");
    }
    if s > 0 || out.is_empty() {
        out += &format!("{s}s");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    /// 2026-12-02 is a Wednesday, so: 12-04 Fri, 12-05 Sat, 12-06 Sun.
    fn at(day: u32, hour: u32, min: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day)
            .unwrap()
            .and_hms_opt(hour, min, 0)
            .unwrap()
    }

    fn rule(name: &str, from: &str, to: &str, days: &str, every: Option<u32>, pause: bool) -> Rule {
        Rule {
            name: name.into(),
            from: parse_hhmm(from).unwrap(),
            to: parse_hhmm(to).unwrap(),
            days: parse_days(days).unwrap(),
            every,
            pause,
        }
    }

    fn every(secs: u64) -> Plan {
        Plan::Every(Duration::from_secs(secs))
    }

    #[test]
    fn config_round_trips_through_toml() {
        let config = Config {
            interval_secs: 600,
            fit: FitMode::Scaled,
            paused: true,
            schedules: vec![
                rule("work", "09:00", "17:00", "mon-fri", Some(3600), false),
                rule("night", "22:30", "06:00", "all", None, true),
            ],
        };
        let text = toml::to_string_pretty(&config).unwrap();
        assert_eq!(Config::parse(&text).unwrap(), config);
        // The file should read naturally.
        assert!(text.contains("[[schedule]]"), "{text}");
        assert!(text.contains("fit = \"scaled\""), "{text}");
        assert!(text.contains("days = ["), "{text}");
    }

    #[test]
    fn hand_written_config_parses_and_missing_fields_default() {
        let config = Config::parse(
            r#"
            fit = "centered"

            [[schedule]]
            name = "weekend"
            from = "08:00"
            to = "23:00"
            days = ["Sat", "sunday"]
            every = 120
            "#,
        )
        .unwrap();
        assert_eq!(config.interval_secs, DEFAULT_INTERVAL_SECS);
        assert!(!config.paused);
        assert_eq!(config.fit, FitMode::Centered);
        assert_eq!(config.schedules[0].days, vec![Weekday::Sat, Weekday::Sun]);
    }

    #[test]
    fn typos_and_bad_values_are_rejected() {
        assert!(Config::parse("intervall_secs = 60").is_err());
        assert!(Config::parse("interval_secs = 1").is_err());
        assert!(Config::parse("fit = \"sideways\"").is_err());
        assert!(Config::parse("[[schedule]]\nname='x'\nfrom='9am'\nto='17:00'\nevery=60").is_err());
    }

    #[test]
    fn rule_needs_exactly_one_action() {
        assert!(rule("a", "09:00", "10:00", "all", Some(60), true)
            .validate()
            .is_err());
        assert!(rule("a", "09:00", "10:00", "all", None, false)
            .validate()
            .is_err());
        assert!(rule("a", "09:00", "10:00", "all", Some(2), false)
            .validate()
            .is_err());
        assert!(rule("a", "09:00", "09:00", "all", Some(60), false)
            .validate()
            .is_err());
        assert!(rule("a", "09:00", "10:00", "all", Some(60), false)
            .validate()
            .is_ok());
        assert!(rule("a", "09:00", "10:00", "all", None, true)
            .validate()
            .is_ok());
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let mut config = Config::default();
        config
            .schedules
            .push(rule("Work", "09:00", "10:00", "all", Some(60), false));
        config
            .schedules
            .push(rule("work", "11:00", "12:00", "all", Some(60), false));
        assert!(config.validate().is_err());
    }

    #[test]
    fn effective_follows_the_clock_and_the_day() {
        let config = Config {
            interval_secs: 1800,
            schedules: vec![rule("work", "09:00", "17:00", "mon-fri", Some(3600), false)],
            ..Config::default()
        };

        let wed_10 = config.effective(at(2, 10, 0));
        assert_eq!(wed_10.plan, every(3600));
        assert_eq!(wed_10.rule.as_deref(), Some("work"));

        assert_eq!(config.effective(at(2, 17, 0)).plan, every(1800)); // `to` is exclusive
        assert_eq!(config.effective(at(2, 8, 59)).plan, every(1800));
        assert_eq!(config.effective(at(5, 10, 0)).plan, every(1800)); // Saturday
        assert_eq!(config.effective(at(2, 10, 0)).rule.as_deref(), Some("work"));
    }

    #[test]
    fn first_matching_rule_wins() {
        let config = Config {
            schedules: vec![
                rule("meeting", "10:00", "11:00", "all", None, true),
                rule("work", "09:00", "17:00", "all", Some(600), false),
            ],
            ..Config::default()
        };
        assert_eq!(config.effective(at(2, 10, 30)).plan, Plan::Paused);
        assert_eq!(
            config.effective(at(2, 10, 30)).rule.as_deref(),
            Some("meeting")
        );
        assert_eq!(config.effective(at(2, 11, 30)).plan, every(600));
    }

    #[test]
    fn manual_pause_overrides_rules() {
        let config = Config {
            paused: true,
            schedules: vec![rule("work", "00:00", "23:59", "all", Some(60), false)],
            ..Config::default()
        };
        let eff = config.effective(at(2, 12, 0));
        assert_eq!(eff.plan, Plan::Paused);
        assert_eq!(eff.rule, None);
    }

    #[test]
    fn windows_crossing_midnight_use_the_start_day() {
        let config = Config {
            schedules: vec![rule("night", "22:00", "06:00", "fri", None, true)],
            ..Config::default()
        };
        assert_eq!(config.effective(at(4, 23, 0)).plan, Plan::Paused); // Fri 23:00
        assert_eq!(config.effective(at(5, 3, 0)).plan, Plan::Paused); // Sat 03:00 (started Fri)
        assert_ne!(config.effective(at(5, 23, 0)).plan, Plan::Paused); // Sat 23:00
        assert_ne!(config.effective(at(4, 3, 0)).plan, Plan::Paused); // Fri 03:00 (started Thu)
        assert_ne!(config.effective(at(4, 12, 0)).plan, Plan::Paused); // Fri noon
    }

    #[test]
    fn boundary_is_the_nearest_rule_edge() {
        let config = Config {
            schedules: vec![rule("work", "09:00", "17:00", "all", Some(60), false)],
            ..Config::default()
        };
        assert_eq!(
            config.until_next_boundary(at(2, 8, 0)),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            config.until_next_boundary(at(2, 12, 0)),
            Some(Duration::from_secs(5 * 3600))
        );
        // Exactly on an edge: that edge counts as already passed.
        assert_eq!(
            config.until_next_boundary(at(2, 17, 0)),
            Some(Duration::from_secs(16 * 3600))
        );
        assert_eq!(Config::default().until_next_boundary(at(2, 8, 0)), None);
    }

    #[test]
    fn days_specs() {
        assert_eq!(parse_days("mon-fri").unwrap(), ALL_DAYS[..5].to_vec());
        assert_eq!(parse_days("weekdays").unwrap(), ALL_DAYS[..5].to_vec());
        assert_eq!(parse_days("Sat, Sun").unwrap(), ALL_DAYS[5..].to_vec());
        assert_eq!(
            parse_days("fri-mon").unwrap(),
            vec![Weekday::Mon, Weekday::Fri, Weekday::Sat, Weekday::Sun]
        );
        assert_eq!(
            parse_days("mon,mon,tue").unwrap(),
            vec![Weekday::Mon, Weekday::Tue]
        );
        assert!(parse_days("all").unwrap().is_empty());
        assert!(parse_days("mon-sun").unwrap().is_empty()); // all seven = every day
        assert!(parse_days("funday").is_err());
        assert_eq!(days_to_string(&[]), "every day");
        assert_eq!(days_to_string(&ALL_DAYS[..3]), "mon,tue,wed");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90").unwrap(), 90);
        assert_eq!(parse_duration("90s").unwrap(), 90);
        assert_eq!(parse_duration("10m").unwrap(), 600);
        assert_eq!(parse_duration(" 2H ").unwrap(), 7200);
        assert_eq!(parse_duration("1d").unwrap(), 86_400);
        assert!(parse_duration("").is_err());
        assert!(parse_duration("m").is_err());
        assert!(parse_duration("5x").is_err());
        assert!(parse_duration("-5").is_err());
        assert!(parse_duration("99999999d").is_err());
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(600), "10m");
        assert_eq!(format_duration(5400), "1h30m");
        assert_eq!(format_duration(0), "0s");
    }

    #[test]
    fn saves_atomically_and_loads_back() {
        let dir = std::env::temp_dir().join(format!("wallexpress-test-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        // Missing file -> defaults.
        assert_eq!(Config::load_from(&path).unwrap(), Config::default());

        let config = Config {
            interval_secs: 42,
            schedules: vec![rule("x", "01:00", "02:00", "sat", Some(10), false)],
            ..Config::default()
        };
        config.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path).unwrap(), config);
        assert!(!path.with_extension("toml.tmp").exists());

        // A broken file is an error, never silently replaced by defaults.
        fs::write(&path, "interval_secs = \"soon\"").unwrap();
        assert!(Config::load_from(&path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}

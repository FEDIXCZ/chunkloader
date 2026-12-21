//! Plugin configuration (`data/config.json`). Pure parsing, so it is host-testable.
//!
//! The file is JSON with `//` comments: every key gets a short explanation above it.

use serde::Serialize;
use serde_json::Value;

use crate::{
    iterator::Pattern,
    lang::{Lang, Msg},
    model::{DEFAULT_RADIUS_BLOCKS, MAX_RADIUS_BLOCKS},
    msg,
    shape::Shape,
};

pub const MAX_BATCH: usize = 256;
/// Lowest `max_loaded_chunks` besides 0: a few players alone keep hundreds of chunks loaded, so a
/// smaller limit would stall every task.
pub const MIN_LOADED_CHUNKS: u32 = 1_000;

/// What running tasks do while players are online.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayersOnline {
    /// Run as usual.
    Ignore,
    /// Start no new chunks until the server is empty.
    Pause,
    /// Cap the rate at `players_online_rate_limit`.
    Slow,
}

impl PlayersOnline {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "ignore" | "off" => Some(Self::Ignore),
            "pause" => Some(Self::Pause),
            "slow" => Some(Self::Slow),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Config {
    /// Saved tasks resume on their own when the plugin loads.
    pub continue_on_restart: bool,
    /// Also load chunks that already exist when generating.
    pub force_load_existing_chunks: bool,
    /// No periodic progress messages.
    pub silent: bool,
    /// Periodic progress messages in the starter's chat.
    pub chat_progress: bool,
    /// Seconds between progress messages, at least 1.
    pub update_interval: u64,
    /// Chunks in flight per task, 1..=256.
    pub batch_size: usize,
    /// Chunks per second per task, 0 = unlimited.
    pub rate_limit: u32,
    /// Shrink the chunks in flight while the server tick takes longer than `max_mspt`.
    pub auto_throttle: bool,
    /// Milliseconds per tick above which the throttle backs off, 10..=1000.
    pub max_mspt: u32,
    /// Chunks the world may hold in memory before tasks wait for unloads, 0 = no limit.
    pub max_loaded_chunks: u32,
    /// Minutes between world saves while a task runs, 0 = never (the server still saves).
    pub save_interval: u64,
    pub players_online: PlayersOnline,
    /// Chunks per second per task while players are online in `slow` mode, at least 1.
    pub players_online_rate_limit: u32,
    /// Language of console replies and log lines. Players get their client language.
    pub language: Lang,
    /// Ask GitHub once a day whether a newer release exists.
    pub update_check: bool,
    /// Players that must be online before `players_online` applies, at least 1.
    pub players_online_min: u32,
    /// Seconds between progress lines in the server log, at least 1.
    pub log_interval: u64,
    /// Selection a sender starts with: radius in blocks, shape and pattern.
    pub default_radius: i32,
    pub default_shape: Shape,
    pub default_pattern: Pattern,
    /// Largest world border diameter (blocks) that `trim outside` and the `world` pattern scan.
    pub max_border_diameter: u32,
}

/// Short explanation written above each key of the config file, in file order.
const COMMENTS: &[(&str, &str)] = &[
    (
        "continue_on_restart",
        "Resume saved tasks automatically when the server starts.",
    ),
    (
        "force_load_existing_chunks",
        "Also load chunks that already exist (normally they are skipped).",
    ),
    (
        "batch_size",
        "Chunks generated at the same time per task (1-256). Higher = faster, more load.",
    ),
    (
        "rate_limit",
        "Max chunks per second per task. 0 = unlimited.",
    ),
    (
        "auto_throttle",
        "Slow down automatically when the server lags (tick time above max_mspt).",
    ),
    (
        "max_mspt",
        "Tick time in ms above which auto_throttle slows down (10-1000). 50 ms = 20 TPS limit.",
    ),
    (
        "max_loaded_chunks",
        "Wait while the world holds more chunks in memory than this (protects RAM, min 1000). 0 = no limit.",
    ),
    (
        "save_interval",
        "Minutes between world saves while a task runs (less lost work after a crash). 0 = off.",
    ),
    (
        "players_online",
        "What tasks do while players are online: \"ignore\", \"pause\" or \"slow\".",
    ),
    (
        "players_online_min",
        "How many players must be online before players_online applies (min 1).",
    ),
    (
        "players_online_rate_limit",
        "Chunks per second per task in \"slow\" mode (min 1).",
    ),
    (
        "silent",
        "true = no periodic progress messages (chat and server log).",
    ),
    (
        "chat_progress",
        "Send periodic progress to the player who started the task in chat.",
    ),
    (
        "update_interval",
        "Seconds between progress messages (min 1).",
    ),
    (
        "log_interval",
        "Seconds between progress lines in the server log (min 1).",
    ),
    (
        "language",
        "Console and log language: \"en\" or \"cs\". Players get their client language.",
    ),
    (
        "default_radius",
        "Default radius in blocks for new selections.",
    ),
    (
        "default_shape",
        "Default shape: square, circle, rectangle, ellipse, diamond, triangle, pentagon, hexagon or star.",
    ),
    (
        "default_pattern",
        "Default pattern: concentric, spiral, loop, strip, ring, region or world.",
    ),
    (
        "max_border_diameter",
        "Largest world border (blocks) that trim and the world pattern accept.",
    ),
    (
        "update_check",
        "Check GitHub once a day for a new version and tell operators.",
    ),
];

/// Removes `//` line and `/* */` block comments outside of strings, so the rest parses as JSON.
pub fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            match c {
                '\\' => out.extend(chars.next()),
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|&n| n != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
                out.push(' ');
            }
            _ => out.push(c),
        }
    }
    out
}

impl Config {
    pub const DEFAULT: Self = Self {
        continue_on_restart: false,
        force_load_existing_chunks: false,
        silent: false,
        chat_progress: true,
        update_interval: 1,
        batch_size: 32,
        rate_limit: 0,
        auto_throttle: true,
        max_mspt: 40,
        max_loaded_chunks: 20_000,
        save_interval: 5,
        players_online: PlayersOnline::Ignore,
        players_online_rate_limit: 10,
        language: Lang::En,
        update_check: true,
        players_online_min: 1,
        log_interval: 5,
        default_radius: DEFAULT_RADIUS_BLOCKS,
        default_shape: Shape::Square,
        default_pattern: Pattern::Concentric,
        max_border_diameter: 100_000,
    };

    /// Keys of a complete config file, in file order.
    pub fn keys() -> Vec<String> {
        match serde_json::to_value(Self::DEFAULT) {
            Ok(Value::Object(map)) => map.keys().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// Whether a config text lacks any known key (an older file), so it should be rewritten
    /// with the values it has plus the defaults of the new keys.
    pub fn lacks_keys(text: &str) -> bool {
        match serde_json::from_str::<Value>(&strip_comments(text)) {
            Ok(Value::Object(obj)) => Self::keys().iter().any(|k| !obj.contains_key(k)),
            _ => false,
        }
    }

    /// Whether a config file should be rewritten: it lacks keys, has keys this version no longer
    /// knows (such as the removed boss bar options) or has no explanations yet. The user's values
    /// are kept either way.
    pub fn needs_rewrite(text: &str) -> bool {
        let unknown = match serde_json::from_str::<Value>(&strip_comments(text)) {
            Ok(Value::Object(obj)) => {
                let keys = Self::keys();
                obj.keys().any(|k| !keys.contains(k))
            }
            _ => false,
        };
        unknown || Self::lacks_keys(text) || !text.contains("//")
    }

    /// Whether `players` online players trigger the `players_online` rule.
    pub const fn players_trigger(&self, players: u32) -> bool {
        players >= self.players_online_min
    }

    /// Chunks per second per task, 0 = unlimited, with the players-online rule applied.
    pub fn effective_rate(&self, players_online: bool) -> u32 {
        if !(players_online && self.players_online == PlayersOnline::Slow) {
            return self.rate_limit;
        }
        match self.rate_limit {
            0 => self.players_online_rate_limit,
            r => r.min(self.players_online_rate_limit),
        }
    }

    /// Parses config text. Missing or wrongly typed keys fall back to defaults, unknown keys are
    /// ignored and out-of-range numbers are clamped. Invalid JSON gives the defaults and a warning.
    pub fn parse(text: &str) -> (Self, Option<Msg>) {
        let value: Value = match serde_json::from_str(&strip_comments(text)) {
            Ok(v) => v,
            Err(e) => {
                return (
                    Self::DEFAULT,
                    Some(msg!(
                        "config is not valid JSON ({0}), using defaults",
                        e.to_string()
                    )),
                );
            }
        };
        let Some(obj) = value.as_object() else {
            return (
                Self::DEFAULT,
                Some(msg!("config is not a JSON object, using defaults")),
            );
        };
        let d = Self::DEFAULT;
        let flag =
            |key: &str, default: bool| obj.get(key).and_then(Value::as_bool).unwrap_or(default);
        let text = |key: &str| obj.get(key).and_then(Value::as_str);
        let num = |key: &str| {
            obj.get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        };
        let cfg = Self {
            continue_on_restart: flag("continue_on_restart", d.continue_on_restart),
            force_load_existing_chunks: flag(
                "force_load_existing_chunks",
                d.force_load_existing_chunks,
            ),
            silent: flag("silent", d.silent),
            chat_progress: flag("chat_progress", d.chat_progress),
            update_interval: num("update_interval")
                .map_or(d.update_interval, |v| v.max(1.0) as u64),
            batch_size: num("batch_size").map_or(d.batch_size, |v| v as usize),
            rate_limit: num("rate_limit").map_or(d.rate_limit, |v| v.max(0.0) as u32),
            auto_throttle: flag("auto_throttle", d.auto_throttle),
            max_mspt: num("max_mspt").map_or(d.max_mspt, |v| v.max(0.0) as u32),
            players_online: obj
                .get("players_online")
                .and_then(Value::as_str)
                .and_then(PlayersOnline::parse)
                .unwrap_or(d.players_online),
            players_online_rate_limit: num("players_online_rate_limit")
                .map_or(d.players_online_rate_limit, |v| v.max(0.0) as u32),
            language: obj
                .get("language")
                .and_then(Value::as_str)
                .and_then(Lang::from_code)
                .unwrap_or(d.language),
            update_check: flag("update_check", d.update_check),
            max_loaded_chunks: num("max_loaded_chunks")
                .map_or(d.max_loaded_chunks, |v| v.max(0.0) as u32),
            save_interval: num("save_interval").map_or(d.save_interval, |v| v.max(0.0) as u64),
            players_online_min: num("players_online_min")
                .map_or(d.players_online_min, |v| v.max(0.0) as u32),
            log_interval: num("log_interval").map_or(d.log_interval, |v| v.max(1.0) as u64),
            default_radius: num("default_radius").map_or(d.default_radius, |v| {
                v.clamp(1.0, f64::from(MAX_RADIUS_BLOCKS)) as i32
            }),
            default_shape: text("default_shape")
                .and_then(|s| s.parse().ok())
                .unwrap_or(d.default_shape),
            default_pattern: text("default_pattern")
                .and_then(|s| s.parse().ok())
                .filter(|p| *p != Pattern::Csv)
                .unwrap_or(d.default_pattern),
            max_border_diameter: num("max_border_diameter")
                .map_or(d.max_border_diameter, |v| v.max(0.0) as u32),
        };
        (cfg.clamped(), None)
    }

    #[must_use]
    pub fn clamped(mut self) -> Self {
        self.update_interval = self.update_interval.max(1);
        self.batch_size = self.batch_size.clamp(1, MAX_BATCH);
        self.max_mspt = self.max_mspt.clamp(10, 1000);
        self.players_online_rate_limit = self.players_online_rate_limit.max(1);
        self.players_online_min = self.players_online_min.max(1);
        self.log_interval = self.log_interval.max(1);
        self.default_radius = self.default_radius.clamp(1, MAX_RADIUS_BLOCKS);
        self.max_border_diameter = self.max_border_diameter.clamp(1_000, 60_000_000);
        if self.max_loaded_chunks != 0 {
            self.max_loaded_chunks = self.max_loaded_chunks.max(MIN_LOADED_CHUNKS);
        }
        self
    }

    /// The config file text: pretty JSON with a short `//` comment above each key.
    pub fn encode(&self) -> String {
        let Ok(Value::Object(map)) = serde_json::to_value(self) else {
            return String::new();
        };
        let mut out =
            String::from("// ChunkLoader config. Apply changes with /chunkloader reload.\n{\n");
        let last = COMMENTS.len().saturating_sub(1);
        for (i, (key, comment)) in COMMENTS.iter().enumerate() {
            let value = map.get(*key).unwrap_or(&Value::Null);
            let comma = if i == last { "" } else { "," };
            out.push_str(&format!("  // {comment}\n  \"{key}\": {value}{comma}\n"));
        }
        out.push_str("}\n");
        out
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_object_gives_defaults() {
        assert_eq!(Config::parse("{}"), (Config::DEFAULT, None));
    }

    #[test]
    fn values_are_read_and_unknown_keys_ignored() {
        let (c, w) = Config::parse(
            r#"{"continue_on_restart":true,"silent":true,"update_interval":5,
                "batch_size":64,"rate_limit":100,"mystery":1}"#,
        );
        assert!(w.is_none());
        assert!(c.continue_on_restart && c.silent && !c.force_load_existing_chunks);
        assert_eq!(
            (c.update_interval, c.batch_size, c.rate_limit),
            (5, 64, 100)
        );
    }

    #[test]
    fn out_of_range_is_clamped() {
        let (c, _) = Config::parse(r#"{"update_interval":0,"batch_size":100000,"rate_limit":-4}"#);
        assert_eq!((c.update_interval, c.batch_size, c.rate_limit), (1, 256, 0));
        let (c, _) = Config::parse(r#"{"batch_size":0}"#);
        assert_eq!(c.batch_size, 1);
    }

    #[test]
    fn wrong_types_fall_back_per_key() {
        let (c, w) = Config::parse(r#"{"silent":"yes","batch_size":"big","update_interval":3}"#);
        assert!(w.is_none());
        assert_eq!((c.silent, c.batch_size, c.update_interval), (false, 32, 3));
    }

    #[test]
    fn bad_json_warns_and_defaults() {
        let (c, w) = Config::parse("{nope");
        assert_eq!(c, Config::DEFAULT);
        assert!(w.is_some());
        let (c, w) = Config::parse("[1]");
        assert_eq!(c, Config::DEFAULT);
        assert!(w.is_some());
    }

    #[test]
    fn players_online_and_throttle_keys() {
        let (c, _) = Config::parse(
            r#"{"players_online":"SLOW","players_online_rate_limit":0,"max_mspt":3,"auto_throttle":false}"#,
        );
        assert_eq!(c.players_online, PlayersOnline::Slow);
        assert_eq!((c.players_online_rate_limit, c.max_mspt), (1, 10));
        assert!(!c.auto_throttle);
        let (c, _) = Config::parse(r#"{"players_online":"sometimes"}"#);
        assert_eq!(c.players_online, PlayersOnline::Ignore);
    }

    #[test]
    fn slow_mode_caps_the_rate_only_with_players_online() {
        let mut c = Config {
            players_online: PlayersOnline::Slow,
            players_online_rate_limit: 10,
            ..Config::DEFAULT
        };
        assert_eq!((c.effective_rate(false), c.effective_rate(true)), (0, 10));
        c.rate_limit = 5;
        assert_eq!((c.effective_rate(false), c.effective_rate(true)), (5, 5));
        c.rate_limit = 50;
        assert_eq!(c.effective_rate(true), 10);
        c.players_online = PlayersOnline::Pause;
        assert_eq!(c.effective_rate(true), 50);
    }

    #[test]
    fn memory_and_save_keys() {
        assert_eq!(
            (
                Config::DEFAULT.max_loaded_chunks,
                Config::DEFAULT.save_interval
            ),
            (20_000, 5)
        );
        let (c, _) = Config::parse(r#"{"max_loaded_chunks":10,"save_interval":0}"#);
        assert_eq!(
            (c.max_loaded_chunks, c.save_interval),
            (MIN_LOADED_CHUNKS, 0)
        );
        let (c, _) = Config::parse(r#"{"max_loaded_chunks":0,"save_interval":-3}"#);
        assert_eq!((c.max_loaded_chunks, c.save_interval), (0, 0));
    }

    #[test]
    fn new_keys_parse_and_clamp() {
        let (c, _) = Config::parse(
            r#"{"players_online_min":0,"log_interval":30,"default_radius":0,
                "default_shape":"circle","default_pattern":"csv","max_border_diameter":5}"#,
        );
        assert_eq!(c.players_online_min, 1);
        assert_eq!(c.log_interval, 30);
        assert_eq!(c.default_radius, 1);
        assert_eq!(c.default_shape, Shape::Circle);
        assert_eq!(c.default_pattern, Pattern::Concentric);
        assert_eq!(c.max_border_diameter, 1_000);
        let (c, _) = Config::parse(r#"{"default_shape":"blob"}"#);
        assert_eq!(c.default_shape, Shape::Square);
        assert!(c.players_trigger(1) && !c.players_trigger(0));
    }

    #[test]
    fn old_files_lack_keys_complete_ones_do_not() {
        let old = r#"{"continue_on_restart":false,"force_load_existing_chunks":false,"silent":false,
            "update_interval":1,"batch_size":32,"rate_limit":0}"#;
        assert!(Config::lacks_keys(old));
        assert!(!Config::lacks_keys(&Config::DEFAULT.encode()));
        assert!(!Config::lacks_keys("{broken"));
        // Values of an old file survive the rewrite.
        let (c, _) = Config::parse(r#"{"rate_limit":12}"#);
        assert_eq!(Config::parse(&c.encode()).0.rate_limit, 12);
    }

    #[test]
    fn every_key_has_a_comment_and_comments_are_ignored() {
        let mut commented: Vec<_> = COMMENTS.iter().map(|(k, _)| k.to_string()).collect();
        commented.sort();
        assert_eq!(
            commented,
            Config::keys(),
            "COMMENTS must list every key once"
        );
        let text = Config::DEFAULT.encode();
        assert_eq!(text.matches("  // ").count(), Config::keys().len());
        assert!(!Config::needs_rewrite(&text));
        let (c, w) = Config::parse(
            "// top\n{ /* block */ \"silent\": true, // trailing\n \"language\": \"cs\" }",
        );
        assert!(w.is_none());
        assert!(c.silent);
        assert_eq!(c.language, Lang::Cs);
        // Slashes inside strings stay.
        assert_eq!(strip_comments(r#"{"a":"x//y\"/*"}"#), r#"{"a":"x//y\"/*"}"#);
    }

    #[test]
    fn complete_file_without_comments_is_rewritten() {
        let plain = serde_json::to_string_pretty(&Config::DEFAULT).unwrap();
        assert!(!Config::lacks_keys(&plain));
        assert!(Config::needs_rewrite(&plain));
        // Keys that were removed (boss bar) get dropped by a rewrite.
        let old = Config::DEFAULT
            .encode()
            .replacen('{', "{\n  \"progress_bossbar\": true,", 1);
        assert!(Config::needs_rewrite(&old));
    }

    #[test]
    fn encode_roundtrips() {
        let c = Config {
            silent: true,
            chat_progress: false,
            rate_limit: 7,
            update_interval: 9,
            players_online: PlayersOnline::Pause,
            language: Lang::Cs,
            default_shape: Shape::Star,
            default_pattern: Pattern::Spiral,
            default_radius: 1234,
            max_border_diameter: 200_000,
            players_online_min: 3,
            log_interval: 60,
            ..Config::DEFAULT
        };
        assert_eq!(Config::parse(&c.encode()), (c, None));
    }
}

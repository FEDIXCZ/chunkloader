//! Plugin configuration (`data/config.json`). Pure parsing, so it is host-testable.

use serde::Serialize;
use serde_json::Value;

use crate::{
    lang::{Lang, Msg},
    msg,
};

pub const MAX_BATCH: usize = 256;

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
    pub players_online: PlayersOnline,
    /// Chunks per second per task while players are online in `slow` mode, at least 1.
    pub players_online_rate_limit: u32,
    /// Show progress to the starter in a boss bar instead of chat messages.
    pub progress_bossbar: bool,
    /// Language of console replies and log lines. Players get their client language.
    pub language: Lang,
    /// Ask GitHub once a day whether a newer release exists.
    pub update_check: bool,
}

impl Config {
    pub const DEFAULT: Self = Self {
        continue_on_restart: false,
        force_load_existing_chunks: false,
        silent: false,
        update_interval: 1,
        batch_size: 32,
        rate_limit: 0,
        auto_throttle: true,
        max_mspt: 40,
        players_online: PlayersOnline::Ignore,
        players_online_rate_limit: 10,
        progress_bossbar: true,
        language: Lang::En,
        update_check: true,
    };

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
        let value: Value = match serde_json::from_str(text) {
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
            progress_bossbar: flag("progress_bossbar", d.progress_bossbar),
            language: obj
                .get("language")
                .and_then(Value::as_str)
                .and_then(Lang::from_code)
                .unwrap_or(d.language),
            update_check: flag("update_check", d.update_check),
        };
        (cfg.clamped(), None)
    }

    #[must_use]
    pub fn clamped(mut self) -> Self {
        self.update_interval = self.update_interval.max(1);
        self.batch_size = self.batch_size.clamp(1, MAX_BATCH);
        self.max_mspt = self.max_mspt.clamp(10, 1000);
        self.players_online_rate_limit = self.players_online_rate_limit.max(1);
        self
    }

    pub fn encode(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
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
    fn encode_roundtrips() {
        let c = Config {
            silent: true,
            rate_limit: 7,
            update_interval: 9,
            players_online: PlayersOnline::Pause,
            progress_bossbar: false,
            language: Lang::Cs,
            ..Config::DEFAULT
        };
        assert_eq!(Config::parse(&c.encode()), (c, None));
    }
}

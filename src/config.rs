//! Plugin configuration (`data/config.json`). Pure parsing, so it is host-testable.

use serde::Serialize;
use serde_json::Value;

pub const MAX_BATCH: usize = 256;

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
}

impl Config {
    pub const DEFAULT: Self = Self {
        continue_on_restart: false,
        force_load_existing_chunks: false,
        silent: false,
        update_interval: 1,
        batch_size: 32,
        rate_limit: 0,
    };

    /// Parses config text. Missing or wrongly typed keys fall back to defaults, unknown keys are
    /// ignored and out-of-range numbers are clamped. Invalid JSON gives the defaults and a warning.
    pub fn parse(text: &str) -> (Self, Option<String>) {
        let value: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                return (
                    Self::DEFAULT,
                    Some(format!("config is not valid JSON ({e}), using defaults")),
                );
            }
        };
        let Some(obj) = value.as_object() else {
            return (
                Self::DEFAULT,
                Some("config is not a JSON object, using defaults".to_string()),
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
        };
        (cfg.clamped(), None)
    }

    #[must_use]
    pub fn clamped(mut self) -> Self {
        self.update_interval = self.update_interval.max(1);
        self.batch_size = self.batch_size.clamp(1, MAX_BATCH);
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
    fn encode_roundtrips() {
        let c = Config {
            silent: true,
            rate_limit: 7,
            update_interval: 9,
            ..Config::DEFAULT
        };
        assert_eq!(Config::parse(&c.encode()), (c, None));
    }
}

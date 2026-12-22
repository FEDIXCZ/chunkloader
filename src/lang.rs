//! Message translations (English and Czech).
//!
//! Messages are built as [`Msg`] values: an English template with `{0}`, `{1}`, ... placeholders
//! and its arguments. They are rendered for each recipient: players in their client language,
//! the console and the log in the configured `language`. Templates without a translation stay
//! English. Arguments can be messages themselves, so a reason inside a sentence is translated too.

use std::fmt;

use serde::{Serialize, Serializer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Cs,
}

impl Lang {
    /// A config value or a client locale (`en`, `cs`, `cs_cz`, `en_US`, ...). Unknown codes
    /// give `None`.
    pub fn from_code(code: &str) -> Option<Self> {
        let code = code.to_ascii_lowercase();
        let base = code.split(['_', '-']).next().unwrap_or_default();
        match base {
            "en" => Some(Self::En),
            "cs" | "cz" => Some(Self::Cs),
            _ => None,
        }
    }

    /// The language of a client locale: Czech for `cs_*`, English for everything else.
    pub fn from_locale(locale: &str) -> Self {
        Self::from_code(locale).unwrap_or(Self::En)
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Cs => "cs",
        }
    }
}

impl Serialize for Lang {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.code())
    }
}

/// A message that is rendered per recipient.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Untranslated text: names, numbers, file paths, host error texts.
    Text(String),
    /// An English template and its arguments.
    Tr(&'static str, Vec<Msg>),
}

impl Msg {
    pub fn render(&self, lang: Lang) -> String {
        match self {
            Self::Text(s) => s.clone(),
            Self::Tr(template, args) => fill(translate(lang, template), args, lang),
        }
    }

    /// Plain text argument.
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text(s.into())
    }

    /// Whether the English text contains `needle` (for tests and log checks).
    pub fn contains(&self, needle: &str) -> bool {
        self.render(Lang::En).contains(needle)
    }
}

/// English rendering, used for logs in tests and anywhere no recipient is known.
impl fmt::Display for Msg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(Lang::En))
    }
}

impl From<String> for Msg {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<&str> for Msg {
    fn from(s: &str) -> Self {
        Self::Text(s.to_string())
    }
}

impl From<&String> for Msg {
    fn from(s: &String) -> Self {
        Self::Text(s.clone())
    }
}

impl From<&Msg> for Msg {
    fn from(m: &Msg) -> Self {
        m.clone()
    }
}

macro_rules! from_display {
    ($($t:ty),*) => {$(
        impl From<$t> for Msg {
            fn from(v: $t) -> Self {
                Self::Text(v.to_string())
            }
        }
    )*};
}
from_display!(i32, i64, u32, u64, usize);

/// Builds a [`Msg`]: `msg!("Paused {0} task(s).", n)`. Arguments are anything that converts
/// into a `Msg`; format floats before passing them.
#[macro_export]
macro_rules! msg {
    ($template:literal $(, $arg:expr)* $(,)?) => {
        $crate::lang::Msg::Tr($template, vec![$($crate::lang::Msg::from($arg)),*])
    };
}

fn translate(lang: Lang, template: &'static str) -> &'static str {
    match lang {
        Lang::En => template,
        Lang::Cs => CS
            .iter()
            .find(|(en, _)| *en == template)
            .map_or(template, |(_, cs)| cs),
    }
}

/// Replaces `{0}` to `{9}` with the rendered arguments. Anything else is copied as is.
fn fill(template: &str, args: &[Msg], lang: Lang) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let bytes = tail.as_bytes();
        if bytes.len() >= 3 && bytes[1].is_ascii_digit() && bytes[2] == b'}' {
            let index = usize::from(bytes[1] - b'0');
            if let Some(arg) = args.get(index) {
                out.push_str(&arg.render(lang));
            }
            rest = &tail[3..];
        } else {
            out.push('{');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Czech templates, keyed by the English template.
static CS: &[(&str, &str)] = &[
    ("Missing argument '{0}'.", "Chybí argument '{0}'."),
    ("Number too large.", "Číslo je příliš velké."),
    (
        "Missing or invalid number '{0}'.",
        "Chybí nebo je neplatné číslo '{0}'.",
    ),
    ("No worlds are loaded.", "Není načtený žádný svět."),
    ("World '{0}' not found.", "Svět '{0}' nebyl nalezen."),
    (
        "Pattern csv needs a file name.",
        "Vzor csv potřebuje název souboru.",
    ),
    (
        "[ChunkLoader] Task started for {0} at {1}, {2} with a radius of {3} ({4} chunks, {5} {6}).",
        "[ChunkLoader] Úloha pro {0} spuštěna na {1}, {2} s poloměrem {3} ({4} chunků, {5} {6}).",
    ),
    (
        "every generated chunk outside the {0} of radius {1} at {2}, {3} (scanning {4} chunks of world border area)",
        "každý vygenerovaný chunk mimo tvar {0} s poloměrem {1} na {2}, {3} (prohledá se {4} chunků v oblasti world borderu)",
    ),
    (
        "every generated chunk inside the {0} of radius {1} at {2}, {3}",
        "každý vygenerovaný chunk uvnitř tvaru {0} s poloměrem {1} na {2}, {3}",
    ),
    (
        "[ChunkLoader] This will permanently delete {0} in {1}. Loaded chunks are retried for a few minutes, then skipped. Run /chunkloader confirm within 30 seconds.",
        "[ChunkLoader] Tímto se natrvalo smaže {0} ve světě {1}. Načtené chunky se pár minut zkouší znovu, pak se přeskočí. Do 30 sekund potvrď příkazem /chunkloader confirm.",
    ),
    (
        "No running tasks to pause.",
        "Žádná běžící úloha k pozastavení.",
    ),
    (
        "[ChunkLoader] Paused {0} task(s).",
        "[ChunkLoader] Pozastaveno úloh: {0}.",
    ),
    (
        "No paused tasks to continue.",
        "Žádná pozastavená úloha k pokračování.",
    ),
    (
        "[ChunkLoader] Continuing {0} task(s).",
        "[ChunkLoader] Pokračuje úloh: {0}.",
    ),
    ("No tasks to cancel.", "Žádná úloha ke zrušení."),
    (
        "[ChunkLoader] This will cancel {0} task(s). Run /chunkloader confirm within 30 seconds.",
        "[ChunkLoader] Tímto se zruší úloh: {0}. Do 30 sekund potvrď příkazem /chunkloader confirm.",
    ),
    (
        "[ChunkLoader] Config reloaded with defaults: {0}.",
        "[ChunkLoader] Config znovu načten s výchozími hodnotami: {0}.",
    ),
    (
        "[ChunkLoader] Config reloaded.",
        "[ChunkLoader] Config znovu načten.",
    ),
    (
        "[ChunkLoader] Progress messages every {0} second(s).",
        "[ChunkLoader] Zprávy o průběhu každých {0} s.",
    ),
    (
        "[ChunkLoader] Progress messages are now off (silent).",
        "[ChunkLoader] Zprávy o průběhu jsou teď vypnuté (silent).",
    ),
    (
        "[ChunkLoader] Progress in chat is now on.",
        "[ChunkLoader] Průběh v chatu je teď zapnutý.",
    ),
    (
        "[ChunkLoader] Progress in chat is now off.",
        "[ChunkLoader] Průběh v chatu je teď vypnutý.",
    ),
    ("Toggle progress in chat", "Zapnout/vypnout průběh v chatu"),
    (
        "[ChunkLoader] Progress messages are now on.",
        "[ChunkLoader] Zprávy o průběhu jsou teď zapnuté.",
    ),
    (
        "[ChunkLoader] Rate limit removed.",
        "[ChunkLoader] Limit rychlosti zrušen.",
    ),
    (
        "[ChunkLoader] Limited to {0} chunks per second per task.",
        "[ChunkLoader] Omezeno na {0} chunků za sekundu na úlohu.",
    ),
    (
        "[ChunkLoader] Commands, page {0}/{1}:",
        "[ChunkLoader] Příkazy, strana {0}/{1}:",
    ),
    (
        "[ChunkLoader] No tasks are running.",
        "[ChunkLoader] Neběží žádná úloha.",
    ),
    (
        "[ChunkLoader] World changed to {0}.",
        "[ChunkLoader] Svět změněn na {0}.",
    ),
    (
        "Only players can omit the coordinates.",
        "Souřadnice může vynechat jen hráč.",
    ),
    (
        "[ChunkLoader] Center changed to {0}, {1}.",
        "[ChunkLoader] Střed změněn na {0}, {1}.",
    ),
    (
        "[ChunkLoader] Radius changed to {0}.",
        "[ChunkLoader] Poloměr změněn na {0}.",
    ),
    (
        "[ChunkLoader] Selection set to a rectangle centered at {0}, {1} with a radius of {2}.",
        "[ChunkLoader] Výběr nastaven na obdélník se středem {0}, {1} a poloměrem {2}.",
    ),
    (
        "[ChunkLoader] Shape changed to {0}.",
        "[ChunkLoader] Tvar změněn na {0}.",
    ),
    (
        "[ChunkLoader] Pattern changed to {0}{1}.",
        "[ChunkLoader] Vzor změněn na {0}{1}.",
    ),
    (
        "[ChunkLoader] Center changed to world spawn {0}, {1}.",
        "[ChunkLoader] Střed změněn na spawn světa {0}, {1}.",
    ),
    (
        "[ChunkLoader] Selection set from world border: center {0}, {1}, radius {2} blocks.",
        "[ChunkLoader] Výběr nastaven podle world borderu: střed {0}, {1}, poloměr {2} bloků.",
    ),
    (
        "waiting while players are online",
        "čeká, dokud jsou hráči online",
    ),
    (
        "waiting for the server to catch up",
        "čeká, až server dožene zpoždění",
    ),
    (
        "{0}, only where players spent at most {1} minute(s) (accurate to about a minute; such chunks are loaded once to read the time, so this trim is slower)",
        "{0}, jen tam, kde hráči strávili nejvýš {1} min (přesnost asi minuta; tyto chunky se kvůli zjištění času jednou načtou, takže je tenhle trim pomalejší)",
    ),
    (
        "waiting for loaded chunks to be unloaded",
        "čeká, až se uvolní načtené chunky",
    ),
    (
        "[ChunkLoader] Could not save world {0}: {1}",
        "[ChunkLoader] Svět {0} se nepodařilo uložit: {1}",
    ),
    (
        "[ChunkLoader] Saved world {0}.",
        "[ChunkLoader] Svět {0} uložen.",
    ),
    (
        "[ChunkLoader] {0} holds {1} loaded chunks (limit {2}), waiting until Pumpkin unloads some.",
        "[ChunkLoader] {0} má v paměti {1} chunků (limit {2}), čekám, až Pumpkin nějaké uvolní.",
    ),
    (
        "Nothing to confirm. A confirmation expires after 30 seconds.",
        "Není co potvrdit. Potvrzení vyprší po 30 sekundách.",
    ),
    (
        "[ChunkLoader] Cancelled {0} task(s).",
        "[ChunkLoader] Zrušeno úloh: {0}.",
    ),
    (
        "[ChunkLoader] Trim started for {0} ({1} chunks to scan).",
        "[ChunkLoader] Ořez spuštěn pro {0} (k prohledání {1} chunků).",
    ),
    ("cannot read {0}: {1}", "nelze přečíst {0}: {1}"),
    ("{0}: {1}", "{0}: {1}"),
    (
        "{0} changed since the task started",
        "{0} se od spuštění úlohy změnil",
    ),
    (
        "[ChunkLoader] Task for {0} stays paused and saved: {1}",
        "[ChunkLoader] Úloha pro {0} zůstává pozastavená a uložená: {1}",
    ),
    ("no csv file name saved", "není uložen název csv souboru"),
    (
        "A task is already present for {0}. Cancel it first.",
        "Pro {0} už úloha existuje. Nejdřív ji zruš.",
    ),
    (
        "[ChunkLoader] Task for {0} stays paused: {1}",
        "[ChunkLoader] Úloha pro {0} zůstává pozastavená: {1}",
    ),
    ("csv list not reloaded", "seznam z csv nebyl znovu načten"),
    (" ({0})", " ({0})"),
    (
        "[ChunkLoader] {0} paused for {1}. Processed: {2} chunks ({3}%), Current: {4}, {5}{6}{7}",
        "[ChunkLoader] {0} pro {1}: pozastaveno. Zpracováno: {2} chunků ({3} %), Aktuální: {4}, {5}{6}{7}",
    ),
    ("Task", "Generování"),
    ("Trim", "Ořez"),
    (
        ", Retrying: {0} (round {1}/{2})",
        ", Opakuje se: {0} (kolo {1}/{2})",
    ),
    (
        ", Deleted: {0}, Skipped: {1}{2}",
        ", Smazáno: {0}, Přeskočeno: {1}{2}",
    ),
    (
        "[ChunkLoader] {0} running for {1}{2}. Processed: {3} chunks ({4}%), ETA: {5}, Rate: {6} cps, Current: {7}, {8}{9}",
        "[ChunkLoader] {0} pro {1} běží{2}. Zpracováno: {3} chunků ({4} %), Zbývá: {5}, Rychlost: {6} chunků/s, Aktuální: {7}, {8}{9}",
    ),
    (
        "[ChunkLoader] World '{0}' is not loaded, its task is paused and stays saved. Use /chunkloader continue once the world is back.",
        "[ChunkLoader] Svět '{0}' není načtený, jeho úloha je pozastavená a zůstává uložená. Až bude svět zpět, použij /chunkloader continue.",
    ),
    (
        "[ChunkLoader] Task paused for {0}: could not load chunk {1}, {2}. Progress is saved. Use /chunkloader continue to retry.",
        "[ChunkLoader] Úloha pro {0} pozastavena: chunk {1}, {2} se nepodařilo načíst. Průběh je uložený. Pro nový pokus použij /chunkloader continue.",
    ),
    (
        "[ChunkLoader] Trim scan finished for {0}. Retrying {1} loaded chunk(s) every {2} s, up to {3} rounds.",
        "[ChunkLoader] Prohledání pro ořez {0} dokončeno. Načtené chunky ({1}) se zkouší znovu každých {2} s, nejvýš {3} kol.",
    ),
    (
        "[ChunkLoader] {0} finished for {1}. Processed: {2} chunks ({3}%){4}, Total time: {5}",
        "[ChunkLoader] {0} pro {1}: hotovo. Zpracováno: {2} chunků ({3} %){4}, Celkový čas: {5}",
    ),
    (
        "The radius {0} is too large, the limit is {1} blocks.",
        "Poloměr {0} je příliš velký, limit je {1} bloků.",
    ),
    (
        "The world border is too large ({0} blocks, limit {1}). Set a world border first.",
        "World border je příliš velký ({0} bloků, limit {1}). Nejdřív nastav world border.",
    ),
    ("{0} x {1} blocks (x by z)", "{0} x {1} bloků (x krát z)"),
    ("{0} blocks", "{0} bloků"),
    (
        "unknown pattern '{0}', expected one of: {1}",
        "neznámý vzor '{0}', očekává se jeden z: {1}",
    ),
    (
        "pattern csv needs a file name: pattern csv <name>",
        "vzor csv potřebuje název souboru: pattern csv <název>",
    ),
    (
        "pattern {0} takes no value",
        "vzor {0} nebere žádnou hodnotu",
    ),
    ("CSV file name is empty", "název CSV souboru je prázdný"),
    (
        "invalid CSV file name '{0}': must not contain /, \\, : or ..",
        "neplatný název CSV souboru '{0}': nesmí obsahovat /, \\, : ani ..",
    ),
    (
        "line {0}: expected 'x,z' chunk coordinates, got '{1}'",
        "řádek {0}: očekávají se souřadnice chunku 'x,z', přišlo '{1}'",
    ),
    (
        "unknown shape '{0}', expected square, circle, rectangle, ellipse (oval), diamond, triangle, pentagon, hexagon or star",
        "neznámý tvar '{0}', očekává se square, circle, rectangle, ellipse (oval), diamond, triangle, pentagon, hexagon nebo star",
    ),
    (
        "config is not valid JSON ({0}), using defaults",
        "config není platný JSON ({0}), použijí se výchozí hodnoty",
    ),
    (
        "config is not a JSON object, using defaults",
        "config není JSON objekt, použijí se výchozí hodnoty",
    ),
    ("unknown", "neznámý"),
    (
        "[ChunkLoader] Resumed {0} saved task(s).",
        "[ChunkLoader] Obnoveno uložených úloh: {0}.",
    ),
    (
        "[ChunkLoader] Loaded {0} saved task(s). Use /chunkloader continue to resume them.",
        "[ChunkLoader] Načteno uložených úloh: {0}. Pokračuj příkazem /chunkloader continue.",
    ),
    (
        "[ChunkLoader] Version {0} is available (this server runs {1}). Download: {2}",
        "[ChunkLoader] Je dostupná verze {0} (server má {1}). Stažení: {2}",
    ),
    (
        "[ChunkLoader] You are running the latest version ({0}).",
        "[ChunkLoader] Máš nejnovější verzi ({0}).",
    ),
    (
        "Update check failed: {0}",
        "Kontrola aktualizací selhala: {0}",
    ),
    ("Check for a new version now", "Zkontrolovat novou verzi"),
    ("Start a generation task", "Spustit generování"),
    ("Pause tasks", "Pozastavit úlohy"),
    ("Resume paused tasks", "Pokračovat v pozastavených úlohách"),
    (
        "Cancel tasks (needs /chunkloader confirm)",
        "Zrušit úlohy (potřebuje /chunkloader confirm)",
    ),
    (
        "Confirm a pending cancel or trim",
        "Potvrdit čekající zrušení nebo ořez",
    ),
    ("Show all tasks", "Zobrazit všechny úlohy"),
    ("Set the selection's world", "Nastavit svět výběru"),
    (
        "Set the center, default your position",
        "Nastavit střed, výchozí je tvoje pozice",
    ),
    ("Set the radius in blocks", "Nastavit poloměr v blocích"),
    (
        "Select a rectangle by two corners",
        "Vybrat obdélník dvěma rohy",
    ),
    ("Set the shape", "Nastavit tvar"),
    ("Set the visiting order", "Nastavit pořadí procházení"),
    ("Center on the world spawn", "Vystředit na spawn světa"),
    ("Select the world border", "Vybrat world border"),
    (
        "Delete generated chunks (needs /chunkloader confirm)",
        "Smazat vygenerované chunky (potřebuje /chunkloader confirm)",
    ),
    (
        "Seconds between progress messages",
        "Sekundy mezi zprávami o průběhu",
    ),
    (
        "Toggle progress messages",
        "Zapnout/vypnout zprávy o průběhu",
    ),
    (
        "Cap chunks per second, 0 = off",
        "Omezit chunky za sekundu, 0 = bez limitu",
    ),
    ("Reload data/config.json", "Znovu načíst data/config.json"),
    ("Show this list", "Zobrazit tento seznam"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_locales() {
        assert_eq!(Lang::from_code("cs_cz"), Some(Lang::Cs));
        assert_eq!(Lang::from_code("EN-us"), Some(Lang::En));
        assert_eq!(Lang::from_code("de"), None);
        assert_eq!(Lang::from_locale("de_de"), Lang::En);
        assert_eq!(Lang::from_locale("cs_cz"), Lang::Cs);
    }

    #[test]
    fn fill_places_arguments_and_keeps_other_braces() {
        let m = Msg::Tr("{1} then {0} {x} {", vec![Msg::text("a"), Msg::text("b")]);
        assert_eq!(m.render(Lang::En), "b then a {x} {");
    }

    #[test]
    fn nested_messages_render_in_the_same_language() {
        let m = crate::msg!(
            "[ChunkLoader] Task for {0} stays paused: {1}",
            "w",
            crate::msg!("unknown")
        );
        assert_eq!(
            m.render(Lang::Cs),
            "[ChunkLoader] Úloha pro w zůstává pozastavená: neznámý"
        );
        assert_eq!(
            m.render(Lang::En),
            "[ChunkLoader] Task for w stays paused: unknown"
        );
    }

    /// Every template used in the source has a Czech translation with the same placeholders,
    /// and no translation is left over.
    #[test]
    fn every_template_is_translated() {
        let mut used = Vec::new();
        for file in [
            include_str!("commands.rs"),
            include_str!("task.rs"),
            include_str!("model.rs"),
            include_str!("iterator.rs"),
            include_str!("shape.rs"),
            include_str!("config.rs"),
            include_str!("progress.rs"),
            include_str!("help.rs"),
            include_str!("plugin.rs"),
            include_str!("update.rs"),
        ] {
            let code = file.split("#[cfg(test)]").next().unwrap_or(file);
            for marker in ["msg!(", "tr_entry("] {
                for part in code.split(marker).skip(1) {
                    let part = part.trim_start();
                    if let Some(body) = part.strip_prefix('"') {
                        let end = body.find('"').expect("closed literal");
                        used.push(body[..end].replace("\\\\", "\\"));
                    }
                }
            }
        }
        used.extend(
            crate::help::ENTRIES
                .iter()
                .map(|(_, desc)| (*desc).to_string()),
        );
        assert!(used.len() > 50, "found only {} templates", used.len());
        let placeholders = |s: &str| {
            let mut v: Vec<usize> = (0..10)
                .filter(|i| s.contains(&format!("{{{i}}}")))
                .collect();
            v.sort_unstable();
            v
        };
        for en in &used {
            let cs = CS.iter().find(|(e, _)| e == en);
            let Some((_, cs)) = cs else {
                panic!("no Czech translation for {en:?}");
            };
            assert_eq!(placeholders(en), placeholders(cs), "{en:?}");
        }
        for (en, _) in CS {
            assert!(used.iter().any(|u| u == en), "unused translation {en:?}");
        }
    }
}

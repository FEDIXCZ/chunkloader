//! `/chunkloader help` text and paging.

use crate::lang::{Lang, Msg};

pub const PER_PAGE: usize = 8;

/// Usage and description. Descriptions are English templates, see [`crate::lang`].
pub const ENTRIES: &[(&str, &str)] = &[
    (
        "start [world] [shape] [centerX centerZ] [radius] [radiusZ]",
        "Start a generation task",
    ),
    ("pause [world]", "Pause tasks"),
    ("continue [world]", "Resume paused tasks"),
    (
        "cancel [world]",
        "Cancel tasks (needs /chunkloader confirm)",
    ),
    ("confirm", "Confirm a pending cancel or trim"),
    ("progress", "Show all tasks"),
    ("world <world>", "Set the selection's world"),
    ("center [x z]", "Set the center, default your position"),
    ("radius <r> [rZ]", "Set the radius in blocks"),
    ("corners <x1 z1 x2 z2>", "Select a rectangle by two corners"),
    ("shape <shape>", "Set the shape"),
    ("pattern <pattern> [value]", "Set the visiting order"),
    ("spawn", "Center on the world spawn"),
    ("worldborder", "Select the world border"),
    (
        "trim [world] [shape] [cx cz] [r] [rZ] [inside|outside] [inhabited <min>]",
        "Delete generated chunks (needs /chunkloader confirm)",
    ),
    ("quiet <seconds>", "Seconds between progress messages"),
    ("silent", "Toggle progress messages"),
    ("chat", "Toggle progress in chat"),
    ("limit <cps>", "Cap chunks per second, 0 = off"),
    ("reload", "Reload data/config.json"),
    ("update", "Check for a new version now"),
    ("help [page]", "Show this list"),
];

pub fn page_count(entries: usize, per_page: usize) -> usize {
    entries.div_ceil(per_page).max(1)
}

/// Lines of one page (1-based, clamped into range) and the clamped page and page count.
pub fn page(
    entries: &[(&'static str, &'static str)],
    page: usize,
    per_page: usize,
    lang: Lang,
) -> (Vec<String>, usize, usize) {
    let pages = page_count(entries.len(), per_page);
    let page = page.clamp(1, pages);
    let lines = entries
        .iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .map(|(usage, desc)| {
            format!(
                "/chunkloader {usage} - {}",
                Msg::Tr(desc, Vec::new()).render(lang)
            )
        })
        .collect();
    (lines, page, pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_cover_all_entries_once() {
        let pages = page_count(ENTRIES.len(), PER_PAGE);
        let mut seen = 0;
        for p in 1..=pages {
            let (lines, got, total) = page(ENTRIES, p, PER_PAGE, Lang::En);
            assert_eq!((got, total), (p, pages));
            assert!(lines.len() <= PER_PAGE && !lines.is_empty());
            seen += lines.len();
        }
        assert_eq!(seen, ENTRIES.len());
    }

    #[test]
    fn out_of_range_page_is_clamped() {
        let pages = page_count(ENTRIES.len(), PER_PAGE);
        assert_eq!(page(ENTRIES, 0, PER_PAGE, Lang::En).1, 1);
        assert_eq!(page(ENTRIES, 99, PER_PAGE, Lang::En).1, pages);
    }

    #[test]
    fn page_math() {
        assert_eq!(page_count(0, 8), 1);
        assert_eq!(page_count(8, 8), 1);
        assert_eq!(page_count(9, 8), 2);
        assert_eq!(page_count(20, 8), 3);
    }
}

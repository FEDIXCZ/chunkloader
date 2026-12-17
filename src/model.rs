//! Pure data model: the user's selection and the task description that gets persisted.

use serde::{Deserialize, Serialize};

use crate::{
    iterator::{ChunkIterator, Pattern},
    lang::Msg,
    msg,
    shape::{Poly, Region, Shape},
};

/// Largest world border diameter (blocks) that tasks scanning the border accept.
pub const MAX_BORDER_DIAMETER: f64 = 100_000.0;

/// Largest selection radius in blocks, on either axis.
pub const MAX_RADIUS_BLOCKS: i32 = 30_000_000;

/// Rejects radii that would make a task absurdly large.
pub fn check_radius(blocks: i32) -> Result<(), Msg> {
    if blocks <= MAX_RADIUS_BLOCKS {
        Ok(())
    } else {
        Err(msg!(
            "The radius {0} is too large, the limit is {1} blocks.",
            blocks,
            MAX_RADIUS_BLOCKS
        ))
    }
}

/// Checks that a world border is small enough to scan or iterate.
pub fn check_border(diameter: f64) -> Result<(), Msg> {
    if diameter.is_finite() && diameter <= MAX_BORDER_DIAMETER {
        Ok(())
    } else {
        Err(msg!(
            "The world border is too large ({0} blocks, limit {1}). Set a world border first.",
            format!("{diameter:.0}"),
            format!("{MAX_BORDER_DIAMETER:.0}")
        ))
    }
}

/// What a task does with each chunk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskKind {
    #[default]
    Generate,
    Trim,
}

impl TaskKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Generate => "Task",
            Self::Trim => "Trim",
        }
    }
}

/// Extra data of a trim task. The task's own region is the area that is scanned. In outside mode
/// that is the world border square and the `keep_*` region is what survives. In inside mode the
/// scanned region is the selection and every chunk in it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimSpec {
    pub outside: bool,
    /// Read from files saved by an earlier version, never set on new tasks. A trim carrying it
    /// refuses to run (see `has_legacy_filter`) so it can never become an unfiltered trim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inhabited_max: Option<i64>,
    pub keep_shape: Shape,
    pub keep_center_x: i32,
    pub keep_center_z: i32,
    pub keep_radius_x: i32,
    pub keep_radius_z: i32,
}

impl TrimSpec {
    /// Chunks added to the keep radii in outside mode. A chunk is kept when its index offset lies
    /// in the keep shape, but a chunk that merely overlaps the selected blocks can sit up to one
    /// chunk further out per axis. Square and rectangle are exact. The other shapes get enough
    /// margin that the keep region covers every overlapping chunk (a single chunk is not enough
    /// for a circle: the corner offset is sqrt(2) chunks).
    pub const fn keep_margin(shape: Shape) -> i32 {
        match shape {
            Shape::Square | Shape::Rectangle => 0,
            Shape::Circle | Shape::Ellipse | Shape::Diamond => 2,
            Shape::Hexagon | Shape::Pentagon => 3,
            Shape::Triangle => 3,
            Shape::Star => 5,
        }
    }

    pub const fn keep_region(&self) -> Region {
        Region::new(
            self.keep_shape,
            self.keep_center_x,
            self.keep_center_z,
            self.keep_radius_x,
            self.keep_radius_z,
        )
    }

    /// Whether a scanned chunk is in the delete set. `poly` is
    /// `keep_region().poly()`, passed in so hot loops build it once.
    pub fn selects(&self, poly: Option<&Poly>, x: i32, z: i32) -> bool {
        !self.outside || !self.keep_region().contains_with(poly, x, z)
    }

    /// Whether this trim was saved with the removed inhabited filter and must not run.
    pub const fn has_legacy_filter(&self) -> bool {
        self.inhabited_max.is_some()
    }
}

pub const DEFAULT_RADIUS_BLOCKS: i32 = 500;

/// Converts a block coordinate to the chunk that contains it.
pub const fn block_to_chunk(block: i32) -> i32 {
    block.div_euclid(16)
}

/// Converts a radius in blocks to chunks, rounding up like Chunky.
pub const fn radius_to_chunks(blocks: i32) -> i32 {
    if blocks <= 0 {
        0
    } else {
        (blocks - 1) / 16 + 1
    }
}

/// What `/chunkloader world|center|radius|shape|pattern|corners` edit. Coordinates are in blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub world: Option<String>,
    pub center_x: i32,
    pub center_z: i32,
    /// Radius along x in blocks. Single-radius shapes use only this one.
    pub radius_x: i32,
    /// Radius along z in blocks. Used by rectangle and ellipse.
    pub radius_z: i32,
    pub shape: Shape,
    pub pattern: Pattern,
    /// File name (without `.csv`) for `Pattern::Csv`.
    pub csv: Option<String>,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            world: None,
            center_x: 0,
            center_z: 0,
            radius_x: DEFAULT_RADIUS_BLOCKS,
            radius_z: DEFAULT_RADIUS_BLOCKS,
            shape: Shape::Square,
            pattern: Pattern::Concentric,
            csv: None,
        }
    }
}

impl Selection {
    /// Sets both radii (blocks).
    pub const fn set_radius(&mut self, x: i32, z: i32) {
        self.radius_x = x;
        self.radius_z = z;
    }

    /// Makes the selection a rectangle spanning two block corners. The center is the
    /// midpoint (rounded down) and the radii are the half extents (rounded up), so both
    /// corners lie inside.
    pub fn set_corners(&mut self, x1: i32, z1: i32, x2: i32, z2: i32) {
        let mid = |a: i32, b: i32| {
            i32::try_from((i64::from(a) + i64::from(b)).div_euclid(2)).unwrap_or(0)
        };
        let half = |a: i32, b: i32| {
            i32::try_from((i64::from(a) - i64::from(b)).abs().saturating_add(1) / 2)
                .unwrap_or(i32::MAX)
        };
        self.shape = Shape::Rectangle;
        self.center_x = mid(x1, x2);
        self.center_z = mid(z1, z2);
        self.radius_x = half(x1, x2);
        self.radius_z = half(z1, z2);
    }

    /// Radius text for messages: both radii when they differ and the shape uses both.
    pub fn radius_text(&self) -> Msg {
        if self.shape.uses_two_radii() && self.radius_x != self.radius_z {
            msg!("{0} x {1} blocks (x by z)", self.radius_x, self.radius_z)
        } else {
            msg!("{0} blocks", self.radius_x)
        }
    }

    pub fn to_spec(&self, world: String) -> TaskSpec {
        TaskSpec {
            world,
            center_x: block_to_chunk(self.center_x),
            center_z: block_to_chunk(self.center_z),
            radius_x: radius_to_chunks(self.radius_x),
            radius_z: radius_to_chunks(self.radius_z),
            shape: self.shape,
            pattern: self.pattern,
            processed: 0,
            csv: if self.pattern == Pattern::Csv {
                self.csv.clone()
            } else {
                None
            },
            only_existing: self.pattern == Pattern::World,
            kind: TaskKind::Generate,
            trim: None,
            retry: Vec::new(),
            csv_len: None,
            csv_hash: None,
            last: None,
        }
    }
}

/// A generation task as saved to disk. Coordinates are in chunks.
///
/// Old save files have a single `radius`; it loads as both `radius_x` and `radius_z`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawTaskSpec")]
pub struct TaskSpec {
    pub world: String,
    pub center_x: i32,
    pub center_z: i32,
    pub radius_x: i32,
    pub radius_z: i32,
    pub shape: Shape,
    pub pattern: Pattern,
    pub processed: u64,
    /// CSV file name for `Pattern::Csv`.
    pub csv: Option<String>,
    /// Only load chunks that already exist (world pattern).
    pub only_existing: bool,
    pub kind: TaskKind,
    /// Present for trim tasks.
    pub trim: Option<TrimSpec>,
    /// Trim chunks that were loaded when the delete was tried and are retried later.
    pub retry: Vec<(i32, i32)>,
    /// Length and hash of the csv list when the task started, see [`csv_fingerprint`].
    pub csv_len: Option<u64>,
    pub csv_hash: Option<u64>,
    /// Last chunk of the processed prefix. Concentric and spiral tasks resume right after it
    /// instead of walking every processed position again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<(i32, i32)>,
}

#[derive(Deserialize)]
struct RawTaskSpec {
    world: String,
    center_x: i32,
    center_z: i32,
    #[serde(alias = "radius")]
    radius_x: i32,
    radius_z: Option<i32>,
    shape: Shape,
    pattern: Pattern,
    processed: u64,
    #[serde(default)]
    csv: Option<String>,
    #[serde(default)]
    only_existing: bool,
    #[serde(default)]
    kind: TaskKind,
    #[serde(default)]
    trim: Option<TrimSpec>,
    #[serde(default)]
    retry: Vec<(i32, i32)>,
    #[serde(default)]
    csv_len: Option<u64>,
    #[serde(default)]
    csv_hash: Option<u64>,
    #[serde(default)]
    last: Option<(i32, i32)>,
}

impl From<RawTaskSpec> for TaskSpec {
    fn from(r: RawTaskSpec) -> Self {
        Self {
            world: r.world,
            center_x: r.center_x,
            center_z: r.center_z,
            radius_x: r.radius_x,
            radius_z: r.radius_z.unwrap_or(r.radius_x),
            shape: r.shape,
            pattern: r.pattern,
            processed: r.processed,
            csv: r.csv,
            only_existing: r.only_existing,
            kind: r.kind,
            trim: r.trim,
            retry: r.retry,
            csv_len: r.csv_len,
            csv_hash: r.csv_hash,
            last: r.last,
        }
    }
}

impl TaskSpec {
    pub const fn region(&self) -> Region {
        Region::new(
            self.shape,
            self.center_x,
            self.center_z,
            self.radius_x,
            self.radius_z,
        )
    }

    /// Iterator positioned after the chunks that were already processed. For the csv pattern
    /// pass the parsed chunk list; other patterns ignore it.
    pub fn iterator_with(&self, csv: Option<Vec<(i32, i32)>>) -> ChunkIterator {
        let it = match (self.pattern, csv) {
            (Pattern::Csv, list) => ChunkIterator::from_list(list.unwrap_or_default()),
            _ => ChunkIterator::new(self.region(), self.pattern),
        };
        if self.processed > 0
            && let Some(last) = self.last
            && let Some(resumed) = it.clone().resume_after(last)
        {
            return resumed;
        }
        it.skip_first(self.processed)
    }

    /// Iterator for non-csv patterns.
    pub fn iterator(&self) -> ChunkIterator {
        self.iterator_with(None)
    }

    /// Total chunks of a non-csv task (for csv it is the list length, see [`ChunkIterator::total`]).
    pub fn total(&self) -> u64 {
        self.region().total()
    }

    /// Turns the task into the world pattern's square from the world border. Values are in
    /// blocks. The shape becomes a square covering the border.
    pub fn apply_world_border(&mut self, center_x: f64, center_z: f64, diameter: f64) {
        let to_i32 = |v: f64| v.floor().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
        let radius = (diameter / 2.0).ceil().clamp(1.0, f64::from(i32::MAX)) as i32;
        self.shape = Shape::Square;
        self.center_x = block_to_chunk(to_i32(center_x));
        self.center_z = block_to_chunk(to_i32(center_z));
        self.radius_x = radius_to_chunks(radius);
        self.radius_z = self.radius_x;
        self.only_existing = true;
    }
}

/// Length and FNV-1a hash of a csv chunk list, to detect that the file changed between runs.
pub fn csv_fingerprint(list: &[(i32, i32)]) -> (u64, u64) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (x, z) in list {
        for b in x.to_le_bytes().into_iter().chain(z.to_le_bytes()) {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    (list.len() as u64, hash)
}

#[derive(Serialize, Deserialize)]
struct SaveFile {
    version: u32,
    tasks: Vec<TaskSpec>,
}

pub fn encode_tasks(tasks: &[TaskSpec]) -> String {
    let file = SaveFile {
        version: 1,
        tasks: tasks.to_vec(),
    };
    serde_json::to_string_pretty(&file).unwrap_or_default()
}

pub fn decode_tasks(text: &str) -> Result<Vec<TaskSpec>, String> {
    serde_json::from_str::<SaveFile>(text)
        .map(|f| f.tasks)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_chunk_conversion() {
        assert_eq!(block_to_chunk(0), 0);
        assert_eq!(block_to_chunk(15), 0);
        assert_eq!(block_to_chunk(16), 1);
        assert_eq!(block_to_chunk(-1), -1);
        assert_eq!(block_to_chunk(-16), -1);
        assert_eq!(block_to_chunk(-17), -2);
        assert_eq!(radius_to_chunks(0), 0);
        assert_eq!(radius_to_chunks(1), 1);
        assert_eq!(radius_to_chunks(16), 1);
        assert_eq!(radius_to_chunks(17), 2);
        assert_eq!(radius_to_chunks(500), 32);
    }

    #[test]
    fn selection_to_spec() {
        let sel = Selection {
            center_x: -20,
            center_z: 33,
            radius_x: 100,
            radius_z: 40,
            ..Selection::default()
        };
        let spec = sel.to_spec("world".into());
        assert_eq!(
            (spec.center_x, spec.center_z, spec.radius_x, spec.radius_z),
            (-2, 2, 7, 3)
        );
        assert_eq!(spec.processed, 0);
    }

    #[test]
    fn persistence_roundtrip_and_resume() {
        let mut spec = Selection::default().to_spec("world_nether".into());
        spec.shape = Shape::Star;
        spec.pattern = Pattern::Spiral;
        spec.processed = 123;
        let text = encode_tasks(std::slice::from_ref(&spec));
        let back = decode_tasks(&text).unwrap();
        assert_eq!(back, vec![spec.clone()]);

        let full: Vec<_> = ChunkIterator::new(spec.region(), spec.pattern).collect();
        let resumed: Vec<_> = back[0].iterator().collect();
        assert_eq!(resumed, full[123..]);
    }

    #[test]
    fn old_json_without_radius_z_loads() {
        let old = r#"{"version":1,"tasks":[{"world":"w","center_x":1,"center_z":-2,
            "radius":9,"shape":"circle","pattern":"spiral","processed":4}]}"#;
        let tasks = decode_tasks(old).unwrap();
        assert_eq!(tasks.len(), 1);
        let t = &tasks[0];
        assert_eq!((t.radius_x, t.radius_z), (9, 9));
        assert_eq!(
            (t.shape, t.pattern, t.processed),
            (Shape::Circle, Pattern::Spiral, 4)
        );
    }

    #[test]
    fn new_json_roundtrips_two_radii_and_oval_alias() {
        let mut spec = Selection::default().to_spec("w".into());
        spec.shape = Shape::Ellipse;
        spec.radius_x = 12;
        spec.radius_z = 5;
        let text = encode_tasks(std::slice::from_ref(&spec));
        assert_eq!(decode_tasks(&text).unwrap(), vec![spec]);
        let oval = r#"{"version":1,"tasks":[{"world":"w","center_x":0,"center_z":0,
            "radius_x":3,"radius_z":2,"shape":"oval","pattern":"concentric","processed":0}]}"#;
        assert_eq!(decode_tasks(oval).unwrap()[0].shape, Shape::Ellipse);
    }

    #[test]
    fn old_json_defaults_new_fields() {
        let old = r#"{"version":1,"tasks":[{"world":"w","center_x":0,"center_z":0,
            "radius_x":3,"radius_z":2,"shape":"square","pattern":"concentric","processed":0}]}"#;
        let t = &decode_tasks(old).unwrap()[0];
        assert_eq!((t.csv.clone(), t.only_existing), (None, false));
    }

    #[test]
    fn new_patterns_roundtrip() {
        for pattern in [
            Pattern::Loop,
            Pattern::Strip,
            Pattern::Ring,
            Pattern::Region,
            Pattern::Csv,
            Pattern::World,
        ] {
            let sel = Selection {
                pattern,
                csv: Some("list".into()),
                ..Selection::default()
            };
            let spec = sel.to_spec("w".into());
            assert_eq!(spec.csv.is_some(), pattern == Pattern::Csv);
            assert_eq!(spec.only_existing, pattern == Pattern::World);
            let text = encode_tasks(std::slice::from_ref(&spec));
            assert_eq!(decode_tasks(&text).unwrap(), vec![spec]);
        }
    }

    #[test]
    fn csv_task_uses_list_and_resumes() {
        let mut spec = Selection {
            pattern: Pattern::Csv,
            csv: Some("l".into()),
            ..Selection::default()
        }
        .to_spec("w".into());
        spec.processed = 1;
        let list = vec![(1, 1), (2, 2), (3, 3)];
        let it = spec.iterator_with(Some(list));
        assert_eq!(it.total(), 3);
        assert_eq!(it.collect::<Vec<_>>(), vec![(2, 2), (3, 3)]);
    }

    #[test]
    fn world_border_becomes_square() {
        let mut spec = Selection {
            pattern: Pattern::World,
            shape: Shape::Circle,
            ..Selection::default()
        }
        .to_spec("w".into());
        spec.apply_world_border(0.0, -33.5, 1000.0);
        assert_eq!(spec.shape, Shape::Square);
        assert_eq!((spec.center_x, spec.center_z), (0, -3));
        assert_eq!((spec.radius_x, spec.radius_z), (32, 32));
        assert!(spec.only_existing);
        let pts: Vec<_> = spec.iterator().collect();
        assert_eq!(pts.len() as u64, spec.total());
    }

    #[test]
    fn corners_math() {
        let mut s = Selection::default();
        s.set_corners(0, 0, 100, 40);
        assert_eq!(s.shape, Shape::Rectangle);
        assert_eq!(
            (s.center_x, s.center_z, s.radius_x, s.radius_z),
            (50, 20, 50, 20)
        );

        // swapped corners give the same result
        let mut t = Selection::default();
        t.set_corners(100, 40, 0, 0);
        assert_eq!(s, t);

        // negative coordinates: midpoint rounds down, half extent rounds up
        let mut n = Selection::default();
        n.set_corners(-10, -31, -3, 4);
        assert_eq!((n.center_x, n.center_z), (-7, -14));
        assert_eq!((n.radius_x, n.radius_z), (4, 18));

        // mixed signs
        let mut m = Selection::default();
        m.set_corners(-100, 50, 100, -50);
        assert_eq!(
            (m.center_x, m.center_z, m.radius_x, m.radius_z),
            (0, 0, 100, 50)
        );

        // extremes do not overflow
        let mut e = Selection::default();
        e.set_corners(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        assert_eq!(e.radius_x, i32::MAX);
    }

    #[test]
    fn corners_cover_both_corner_chunks() {
        let mut s = Selection::default();
        s.set_corners(-37, 5, 90, -64);
        let region = s.to_spec("w".into()).region();
        for (x, z) in [(-37, 5), (90, -64), (-37, -64), (90, 5)] {
            assert!(
                region.contains(block_to_chunk(x), block_to_chunk(z)),
                "{x},{z}"
            );
        }
    }

    #[test]
    fn radius_text_shows_both_when_different() {
        let mut s = Selection::default();
        assert_eq!(s.radius_text().to_string(), "500 blocks");
        s.shape = Shape::Rectangle;
        s.radius_z = 100;
        assert_eq!(s.radius_text().to_string(), "500 x 100 blocks (x by z)");
        s.shape = Shape::Circle;
        assert_eq!(s.radius_text().to_string(), "500 blocks");
    }

    #[test]
    fn old_json_defaults_to_generate_kind() {
        let old = r#"{"version":1,"tasks":[{"world":"w","center_x":0,"center_z":0,
            "radius":3,"shape":"square","pattern":"concentric","processed":0}]}"#;
        let t = &decode_tasks(old).unwrap()[0];
        assert_eq!((t.kind, t.trim), (TaskKind::Generate, None));
    }

    #[test]
    fn trim_task_roundtrips() {
        let mut spec = Selection::default().to_spec("w".into());
        spec.kind = TaskKind::Trim;
        spec.trim = Some(TrimSpec {
            outside: true,
            inhabited_max: None,
            keep_shape: Shape::Circle,
            keep_center_x: 1,
            keep_center_z: -1,
            keep_radius_x: 4,
            keep_radius_z: 4,
        });
        let text = encode_tasks(std::slice::from_ref(&spec));
        assert!(text.contains("\"trim\""));
        assert!(!text.contains("inhabited_max"));
        assert_eq!(decode_tasks(&text).unwrap(), vec![spec]);
    }

    #[test]
    fn old_trim_file_keeps_inhabited_max() {
        let old = r#"{"version":1,"tasks":[{"world":"w","center_x":0,"center_z":0,
            "radius":3,"shape":"square","pattern":"region","processed":0,"kind":"trim",
            "trim":{"outside":true,"inhabited_max":600,"keep_shape":"square",
            "keep_center_x":0,"keep_center_z":0,"keep_radius_x":2,"keep_radius_z":2}}]}"#;
        let t = decode_tasks(old).unwrap()[0].trim.unwrap();
        assert_eq!(t.inhabited_max, Some(600));
        assert!(t.has_legacy_filter());
        assert!(!trim(true, None).has_legacy_filter());
    }

    /// Panics if some chunk containing a selected block is outside the keep region.
    fn assert_keep_covers(shape: Shape, cx: i32, cz: i32, rx: i32, rz: i32) {
        let sel = Selection {
            center_x: cx,
            center_z: cz,
            radius_x: rx,
            radius_z: rz,
            shape,
            ..Selection::default()
        };
        let spec = sel.to_spec("w".into());
        let m = TrimSpec::keep_margin(shape);
        let keep = Region::new(
            shape,
            spec.center_x,
            spec.center_z,
            spec.radius_x + m,
            spec.radius_z + m,
        );
        let poly = Poly::new(shape, f64::from(rx));
        for dx in -rx..=rx {
            for dz in -rz..=rz {
                let (x, z) = (i64::from(dx), i64::from(dz));
                let (a, b) = (i64::from(rx), i64::from(rz));
                let selected = match shape {
                    Shape::Square | Shape::Rectangle => true,
                    Shape::Circle => x * x + z * z <= a * a,
                    Shape::Diamond => x.abs() + z.abs() <= a,
                    Shape::Ellipse => x * x * b * b + z * z * a * a <= a * a * b * b,
                    _ => poly
                        .as_ref()
                        .is_some_and(|p| p.contains(f64::from(dx), f64::from(dz))),
                };
                if selected {
                    let (chunk_x, chunk_z) = (block_to_chunk(cx + dx), block_to_chunk(cz + dz));
                    assert!(
                        keep.contains(chunk_x, chunk_z),
                        "{shape:?} center {cx},{cz} r {rx},{rz}: block offset {dx},{dz} chunk {chunk_x},{chunk_z} not kept"
                    );
                }
            }
        }
    }

    #[test]
    fn keep_region_covers_extreme_chunk_offsets() {
        for shape in Shape::ALL {
            for r in 1..=70 {
                for (cx, cz) in [(0, 0), (15, 15), (0, 15), (-1, -16)] {
                    assert_keep_covers(
                        shape,
                        cx,
                        cz,
                        r,
                        if shape.uses_two_radii() { r / 2 + 1 } else { r },
                    );
                }
            }
        }
    }

    #[test]
    fn keep_region_covers_every_chunk_overlapping_selected_blocks() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut rnd = |m: i32| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            i32::try_from((seed >> 33) % u64::from(m.unsigned_abs())).unwrap()
        };
        for shape in Shape::ALL {
            for _ in 0..30 {
                let (cx, cz) = (rnd(4000) - 2000, rnd(4000) - 2000);
                let rx = 1 + rnd(90);
                let rz = if shape.uses_two_radii() {
                    1 + rnd(90)
                } else {
                    rx
                };
                assert_keep_covers(shape, cx, cz, rx, rz);
            }
        }
    }

    #[test]
    fn radius_cap() {
        assert!(check_radius(MAX_RADIUS_BLOCKS).is_ok());
        assert!(check_radius(MAX_RADIUS_BLOCKS + 1).is_err());
        assert!(check_radius(i32::MAX).unwrap_err().contains("30000000"));
    }

    #[test]
    fn csv_fingerprint_detects_changes() {
        let a = csv_fingerprint(&[(1, 2), (3, 4)]);
        assert_eq!(a, csv_fingerprint(&[(1, 2), (3, 4)]));
        assert_ne!(a, csv_fingerprint(&[(3, 4), (1, 2)]));
        assert_ne!(a, csv_fingerprint(&[(1, 2)]));
        assert_eq!(a.0, 2);
    }

    #[test]
    fn retry_and_csv_check_roundtrip_and_default() {
        let mut spec = Selection::default().to_spec("w".into());
        spec.retry = vec![(1, -2), (3, 4)];
        spec.csv_len = Some(5);
        spec.csv_hash = Some(u64::MAX);
        let text = encode_tasks(std::slice::from_ref(&spec));
        assert_eq!(decode_tasks(&text).unwrap(), vec![spec]);
        let old = r#"{"version":1,"tasks":[{"world":"w","center_x":0,"center_z":0,
            "radius":3,"shape":"square","pattern":"concentric","processed":0}]}"#;
        let t = &decode_tasks(old).unwrap()[0];
        assert_eq!((t.retry.len(), t.csv_len, t.csv_hash), (0, None, None));
    }

    fn trim(outside: bool, inhabited_max: Option<i64>) -> TrimSpec {
        TrimSpec {
            outside,
            inhabited_max,
            keep_shape: Shape::Square,
            keep_center_x: 0,
            keep_center_z: 0,
            keep_radius_x: 2,
            keep_radius_z: 2,
        }
    }

    #[test]
    fn trim_outside_deletes_only_outside_keep_region() {
        let t = trim(true, None);
        assert!(!t.selects(None, 0, 0));
        assert!(!t.selects(None, 2, -2));
        assert!(t.selects(None, 3, 0));
        assert!(t.selects(None, 0, -3));
    }

    #[test]
    fn trim_inside_selects_every_scanned_chunk() {
        let t = trim(false, None);
        assert!(t.selects(None, 0, 0));
        assert!(t.selects(None, 50, 50));
    }

    #[test]
    fn trim_outside_uses_polygon_for_keep_shape() {
        let mut t = trim(true, None);
        t.keep_shape = Shape::Circle;
        t.keep_radius_x = 3;
        let poly = t.keep_region().poly();
        assert!(!t.selects(poly.as_ref(), 3, 0));
        assert!(t.selects(poly.as_ref(), 3, 3));
        t.keep_shape = Shape::Hexagon;
        let poly = t.keep_region().poly();
        assert!(!t.selects(poly.as_ref(), 0, 0));
    }

    #[test]
    fn border_limit() {
        assert!(check_border(1000.0).is_ok());
        assert!(check_border(100_000.0).is_ok());
        assert!(check_border(100_001.0).is_err());
        assert!(check_border(5.9e7).is_err());
        assert!(check_border(f64::INFINITY).is_err());
        assert!(check_border(f64::NAN).is_err());
        assert!(
            check_border(5.9e7)
                .unwrap_err()
                .contains("Set a world border first")
        );
    }

    #[test]
    fn bad_save_is_an_error() {
        assert!(decode_tasks("not json").is_err());
    }
}

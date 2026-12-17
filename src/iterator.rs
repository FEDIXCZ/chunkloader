//! Chunk visiting orders. Every pattern yields only chunks inside the region.

use std::{collections::HashSet, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{
    lang::Msg,
    msg,
    shape::{Poly, Region},
};

/// Chunks per region side (a region file holds 32 x 32 chunks).
const REGION: i64 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pattern {
    /// Square rings, each walked clockwise from its top-left corner, moving outward.
    Concentric,
    /// One continuous square spiral outward from the center.
    Spiral,
    /// Row by row over the bounding box, z outer, x inner, ascending.
    Loop,
    /// Like `Loop`, but every other row runs backwards.
    Strip,
    /// 32 x 32 chunk regions in rings outward from the center region, row order inside.
    Ring,
    /// Whole regions in row order, row order inside each region.
    Region,
    /// Chunks listed in a CSV file from the plugin data folder. Shape and center are ignored.
    Csv,
    /// Region order over the world border area. The task only touches chunks that exist.
    World,
}

impl Pattern {
    pub const ALL_NAMES: &'static str = "concentric, spiral, loop, strip, ring, region, csv, world";

    pub const fn name(self) -> &'static str {
        match self {
            Self::Concentric => "concentric",
            Self::Spiral => "spiral",
            Self::Loop => "loop",
            Self::Strip => "strip",
            Self::Ring => "ring",
            Self::Region => "region",
            Self::Csv => "csv",
            Self::World => "world",
        }
    }
}

impl FromStr for Pattern {
    type Err = Msg;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "concentric" => Ok(Self::Concentric),
            "spiral" => Ok(Self::Spiral),
            "loop" => Ok(Self::Loop),
            "strip" => Ok(Self::Strip),
            "ring" => Ok(Self::Ring),
            "region" => Ok(Self::Region),
            "csv" => Ok(Self::Csv),
            "world" => Ok(Self::World),
            other => Err(msg!(
                "unknown pattern '{0}', expected one of: {1}",
                other,
                Self::ALL_NAMES
            )),
        }
    }
}

/// Parses `pattern <name> [value]`. `csv` needs a file name (without `.csv`), others take none.
pub fn parse_pattern_args(
    name: &str,
    value: Option<&str>,
) -> Result<(Pattern, Option<String>), Msg> {
    let pattern: Pattern = name.parse()?;
    if pattern == Pattern::Csv {
        let file =
            value.ok_or_else(|| msg!("pattern csv needs a file name: pattern csv <name>"))?;
        validate_csv_name(file)?;
        Ok((pattern, Some(file.to_string())))
    } else if value.is_some() {
        Err(msg!("pattern {0} takes no value", pattern.name()))
    } else {
        Ok((pattern, None))
    }
}

/// Rejects names that could leave the data folder.
pub fn validate_csv_name(name: &str) -> Result<(), Msg> {
    if name.is_empty() {
        return Err(msg!("CSV file name is empty"));
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains(':') {
        return Err(msg!(
            "invalid CSV file name '{0}': must not contain /, \\, : or ..",
            name
        ));
    }
    Ok(())
}

/// Guest-relative path of a CSV file. The data folder is preopened as `data` inside WASI.
pub fn csv_path(name: &str) -> String {
    format!("data/{name}.csv")
}

/// Parses `x,z` chunk lines. Blank lines and lines starting with `#` are ignored, duplicates
/// are dropped (first occurrence wins).
pub fn parse_csv(text: &str) -> Result<Vec<(i32, i32)>, Msg> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || {
            msg!(
                "line {0}: expected 'x,z' chunk coordinates, got '{1}'",
                i + 1,
                line
            )
        };
        let (a, b) = line.split_once(',').ok_or_else(bad)?;
        let x = a.trim().parse::<i32>().map_err(|_| bad())?;
        let z = b.trim().parse::<i32>().map_err(|_| bad())?;
        if seen.insert((x, z)) {
            out.push((x, z));
        }
    }
    Ok(out)
}

/// Absolute chunk coordinates `(x, z)` over an inclusive box, rows in z order. With a clip
/// region only the chunks of that region are visited, empty cells are never touched.
#[derive(Clone, Debug)]
struct Rows {
    min_x: i64,
    max_x: i64,
    min_z: i64,
    max_z: i64,
    clip: Option<Region>,
    strip: bool,
    /// Current row.
    z: i64,
    /// Absolute inclusive x ranges of the current row, in visiting order.
    spans: Vec<(i64, i64)>,
    /// Index of the span being walked and the next x in it.
    si: usize,
    x: i64,
    backward: bool,
    loaded: bool,
    done: bool,
}

impl Rows {
    fn new(min_x: i64, max_x: i64, min_z: i64, max_z: i64, strip: bool) -> Self {
        Self::clipped(min_x, max_x, min_z, max_z, strip, None)
    }

    fn clipped(
        min_x: i64,
        max_x: i64,
        min_z: i64,
        max_z: i64,
        strip: bool,
        clip: Option<Region>,
    ) -> Self {
        Self {
            min_x,
            max_x,
            min_z,
            max_z,
            clip,
            strip,
            z: min_z,
            spans: Vec::new(),
            si: 0,
            x: 0,
            backward: false,
            loaded: false,
            done: min_x > max_x || min_z > max_z,
        }
    }

    /// Absolute x ranges of row `z` in ascending order, clipped to the box.
    fn row_spans(&self, z: i64) -> Vec<(i64, i64)> {
        match &self.clip {
            None => vec![(self.min_x, self.max_x)],
            Some(r) => {
                let cx = i64::from(r.center_x);
                r.row_spans(z - i64::from(r.center_z))
                    .into_iter()
                    .map(|(a, b)| ((cx + a).max(self.min_x), (cx + b).min(self.max_x)))
                    .filter(|(a, b)| a <= b)
                    .collect()
            }
        }
    }

    fn row_is_backward(&self, z: i64) -> bool {
        self.strip && (z - self.min_z) % 2 == 1
    }

    fn load_row(&mut self) {
        let mut spans = self.row_spans(self.z);
        self.backward = self.row_is_backward(self.z);
        if self.backward {
            spans.reverse();
        }
        self.spans = spans;
        self.si = 0;
        self.loaded = true;
        self.enter_span();
    }

    fn enter_span(&mut self) {
        if let Some(&(a, b)) = self.spans.get(self.si) {
            self.x = if self.backward { b } else { a };
        }
    }

    /// Number of chunks in the whole box (or clip region part of it).
    fn count(&self) -> u64 {
        if self.min_x > self.max_x || self.min_z > self.max_z {
            return 0;
        }
        (self.min_z..=self.max_z)
            .map(|z| {
                self.row_spans(z)
                    .iter()
                    .map(|&(a, b)| (b - a + 1).unsigned_abs())
                    .sum::<u64>()
            })
            .sum()
    }

    /// Discards up to `n` points from the current position. Whole rows are skipped by their
    /// count, so the cost depends on the number of rows. Returns how many were not skipped.
    fn skip(&mut self, mut n: u64) -> u64 {
        while n > 0 && !self.done {
            if !self.loaded {
                let in_row: u64 = self
                    .row_spans(self.z)
                    .iter()
                    .map(|&(a, b)| (b - a + 1).unsigned_abs())
                    .sum();
                if n >= in_row {
                    n -= in_row;
                    self.advance_row();
                    continue;
                }
                self.load_row();
            }
            if self.next_point().is_none() {
                break;
            }
            n -= 1;
        }
        n
    }

    fn advance_row(&mut self) {
        self.loaded = false;
        if self.z >= self.max_z {
            self.done = true;
        } else {
            self.z += 1;
        }
    }

    fn next_point(&mut self) -> Option<(i64, i64)> {
        loop {
            if self.done {
                return None;
            }
            if !self.loaded {
                self.load_row();
            }
            let Some(&(a, b)) = self.spans.get(self.si) else {
                self.advance_row();
                continue;
            };
            let out = (self.x, self.z);
            let at_end = if self.backward {
                self.x <= a
            } else {
                self.x >= b
            };
            if at_end {
                self.si += 1;
                self.enter_span();
            } else if self.backward {
                self.x -= 1;
            } else {
                self.x += 1;
            }
            return Some(out);
        }
    }
}

/// Order in which regions are visited.
#[derive(Clone, Debug)]
enum RegionSeq {
    Rows(Rows),
    /// Rings around the center region, clipped to the region box.
    Rings {
        raw: Box<Raw>,
        center: (i64, i64),
        min: (i64, i64),
        max: (i64, i64),
    },
}

impl RegionSeq {
    fn next_region(&mut self) -> Option<(i64, i64)> {
        match self {
            Self::Rows(rows) => rows.next_point(),
            Self::Rings {
                raw,
                center,
                min,
                max,
            } => loop {
                let (dx, dz) = raw.next_offset()?;
                let rx = center.0 + i64::from(dx);
                let rz = center.1 + i64::from(dz);
                if rx >= min.0 && rx <= max.0 && rz >= min.1 && rz <= max.1 {
                    return Some((rx, rz));
                }
            },
        }
    }
}

/// Walks regions, and the chunks of each region (clipped to the box) in row order.
#[derive(Clone, Debug)]
struct RegionWalk {
    seq: RegionSeq,
    /// Bounding box `(min_x, max_x, min_z, max_z)` in absolute chunks.
    bbox: (i64, i64, i64, i64),
    clip: Region,
    cur: Option<Rows>,
}

impl RegionWalk {
    fn next_point(&mut self) -> Option<(i64, i64)> {
        loop {
            if let Some(rows) = &mut self.cur {
                if let Some(p) = rows.next_point() {
                    return Some(p);
                }
                self.cur = None;
            }
            let (rx, rz) = self.seq.next_region()?;
            self.cur = Some(self.rows_of(rx, rz));
        }
    }

    fn rows_of(&self, rx: i64, rz: i64) -> Rows {
        let (bx0, bx1, bz0, bz1) = self.bbox;
        Rows::clipped(
            bx0.max(rx * REGION),
            bx1.min(rx * REGION + REGION - 1),
            bz0.max(rz * REGION),
            bz1.min(rz * REGION + REGION - 1),
            false,
            Some(self.clip),
        )
    }

    /// Discards the first `n` chunks of a fresh walk. Whole regions are skipped by their count.
    fn skip(&mut self, mut n: u64) {
        while n > 0 {
            let Some((rx, rz)) = self.seq.next_region() else {
                return;
            };
            let mut rows = self.rows_of(rx, rz);
            let total = rows.count();
            if n >= total {
                n -= total;
                continue;
            }
            rows.skip(n);
            self.cur = Some(rows);
            return;
        }
    }
}

/// Unfiltered offsets from the center, covering the full square `[-r, r]^2` exactly once.
#[derive(Clone, Debug)]
enum Raw {
    Concentric {
        radius: i32,
        ring: i32,
        index: i32,
        done: bool,
    },
    /// Point 0 is the center, then 1 east, 1 south, 2 west, 2 north, 3 east, and so on.
    /// The first `(2r+1)^2` points are exactly the square `[-r, r]^2`.
    Spiral {
        x: i32,
        z: i32,
        dir: u8,
        seg_len: i32,
        seg_left: i32,
        second_leg: bool,
        remaining: u64,
        started: bool,
    },
}

impl Raw {
    fn new(pattern: Pattern, radius: i32) -> Self {
        let radius = radius.max(0);
        match pattern {
            _ if pattern != Pattern::Spiral => Self::Concentric {
                radius,
                ring: 0,
                index: 0,
                done: false,
            },
            _ => {
                let side = 2 * u64::from(radius.unsigned_abs()) + 1;
                Self::Spiral {
                    x: 0,
                    z: 0,
                    dir: 0,
                    seg_len: 1,
                    seg_left: 1,
                    second_leg: false,
                    remaining: side * side,
                    started: false,
                }
            }
        }
    }

    /// Same as calling [`Self::next_offset`] `n` times, in O(1) for concentric and in
    /// O(segments) for spiral.
    fn advance(&mut self, n: u64) {
        match self {
            Self::Concentric {
                radius,
                ring,
                index,
                done,
            } => {
                if n == 0 || *done {
                    return;
                }
                // Points before ring r: (2r - 1)^2, so ring r starts at (2r - 1)^2.
                let side = 2 * u64::from(radius.unsigned_abs()) + 1;
                if n >= side * side {
                    *done = true;
                    return;
                }
                let r = n.isqrt().div_ceil(2);
                let start = (2 * r - 1) * (2 * r - 1);
                // r <= radius and the offset is below 8r, both fit i32.
                *ring = r as i32;
                *index = (n - start) as i32;
            }
            Self::Spiral {
                x,
                z,
                dir,
                seg_len,
                seg_left,
                second_leg,
                remaining,
                started,
            } => {
                let mut n = n.min(*remaining);
                if n > 0 && !*started {
                    *started = true;
                    *remaining -= 1;
                    n -= 1;
                }
                while n > 0 {
                    let step = n.min(u64::from(seg_left.unsigned_abs()));
                    let d = step as i32;
                    match *dir {
                        0 => *x += d,
                        1 => *z += d,
                        2 => *x -= d,
                        _ => *z -= d,
                    }
                    *seg_left -= d;
                    *remaining -= step;
                    n -= step;
                    if *seg_left == 0 {
                        *dir = (*dir + 1) % 4;
                        if *second_leg {
                            *seg_len += 1;
                        }
                        *second_leg = !*second_leg;
                        *seg_left = *seg_len;
                    }
                }
            }
        }
    }

    fn next_offset(&mut self) -> Option<(i32, i32)> {
        match self {
            Self::Concentric {
                radius,
                ring,
                index,
                done,
            } => {
                if *done {
                    return None;
                }
                let r = *ring;
                if r == 0 {
                    *ring = 1;
                    if *radius == 0 {
                        *done = true;
                    }
                    return Some((0, 0));
                }
                let side = *index / (2 * r);
                let off = *index % (2 * r);
                let point = match side {
                    0 => (-r + off, -r),
                    1 => (r, -r + off),
                    2 => (r - off, r),
                    _ => (-r, r - off),
                };
                *index += 1;
                if *index == 8 * r {
                    *index = 0;
                    *ring += 1;
                    if *ring > *radius {
                        *done = true;
                    }
                }
                Some(point)
            }
            Self::Spiral {
                x,
                z,
                dir,
                seg_len,
                seg_left,
                second_leg,
                remaining,
                started,
            } => {
                if *remaining == 0 {
                    return None;
                }
                if *started {
                    match *dir {
                        0 => *x += 1,
                        1 => *z += 1,
                        2 => *x -= 1,
                        _ => *z -= 1,
                    }
                    *seg_left -= 1;
                    if *seg_left == 0 {
                        *dir = (*dir + 1) % 4;
                        if *second_leg {
                            *seg_len += 1;
                        }
                        *second_leg = !*second_leg;
                        *seg_left = *seg_len;
                    }
                } else {
                    *started = true;
                }
                *remaining -= 1;
                Some((*x, *z))
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Source {
    /// Offsets from the center, covering the square `[-extent, extent]^2`.
    Offsets(Raw),
    /// Absolute chunks of the bounding box in row or serpentine order.
    Rows(Rows),
    /// Region by region.
    Walk(RegionWalk),
    /// An explicit chunk list and the index of the next one.
    List(Vec<(i32, i32)>, usize),
}

/// Iterates the chunks of a [`Region`] in the chosen [`Pattern`], or an explicit list.
#[derive(Clone, Debug)]
pub struct ChunkIterator {
    region: Region,
    poly: Option<Poly>,
    source: Source,
}

impl ChunkIterator {
    /// Region based iteration. `Pattern::Csv` has no region order and yields nothing here,
    /// use [`Self::from_list`] for it.
    pub fn new(region: Region, pattern: Pattern) -> Self {
        let (min_dx, max_dx, min_dz, max_dz) = region.bounds();
        let cx = i64::from(region.center_x);
        let cz = i64::from(region.center_z);
        let bbox = (cx + min_dx, cx + max_dx, cz + min_dz, cz + max_dz);
        let source = match pattern {
            Pattern::Concentric | Pattern::Spiral => {
                Source::Offsets(Raw::new(pattern, region.extent()))
            }
            Pattern::Loop | Pattern::Strip => Source::Rows(Rows::clipped(
                bbox.0,
                bbox.1,
                bbox.2,
                bbox.3,
                pattern == Pattern::Strip,
                Some(region),
            )),
            Pattern::Region | Pattern::World => Source::Walk(RegionWalk {
                seq: RegionSeq::Rows(Rows::new(
                    bbox.0.div_euclid(REGION),
                    bbox.1.div_euclid(REGION),
                    bbox.2.div_euclid(REGION),
                    bbox.3.div_euclid(REGION),
                    false,
                )),
                bbox,
                clip: region,
                cur: None,
            }),
            Pattern::Ring => {
                let min = (bbox.0.div_euclid(REGION), bbox.2.div_euclid(REGION));
                let max = (bbox.1.div_euclid(REGION), bbox.3.div_euclid(REGION));
                let center = (cx.div_euclid(REGION), cz.div_euclid(REGION));
                let reach = (center.0 - min.0)
                    .max(max.0 - center.0)
                    .max(center.1 - min.1)
                    .max(max.1 - center.1);
                Source::Walk(RegionWalk {
                    seq: RegionSeq::Rings {
                        raw: Box::new(Raw::new(
                            Pattern::Concentric,
                            i32::try_from(reach).unwrap_or(i32::MAX),
                        )),
                        center,
                        min,
                        max,
                    },
                    bbox,
                    clip: region,
                    cur: None,
                })
            }
            Pattern::Csv => Source::List(Vec::new(), 0),
        };
        Self {
            region,
            poly: region.poly(),
            source,
        }
    }

    /// Iterator over an explicit list (already deduplicated), for the csv pattern.
    pub fn from_list(list: Vec<(i32, i32)>) -> Self {
        Self {
            region: Region::new(crate::shape::Shape::Square, 0, 0, 0, 0),
            poly: None,
            source: Source::List(list, 0),
        }
    }

    /// Number of chunks this iterator yields from the start.
    pub fn total(&self) -> u64 {
        match &self.source {
            Source::List(list, _) => list.len() as u64,
            _ => self.region.total(),
        }
    }

    /// Discards the first `n` yielded chunks, for resuming a saved task.
    #[must_use]
    pub fn skip_first(mut self, n: u64) -> Self {
        if let Source::List(list, idx) = &mut self.source {
            *idx = usize::try_from(n).unwrap_or(usize::MAX).min(list.len());
            return self;
        }
        match &mut self.source {
            Source::Rows(rows) => {
                rows.skip(n);
            }
            Source::Walk(walk) => walk.skip(n),
            _ => {
                for _ in 0..n {
                    if self.next().is_none() {
                        break;
                    }
                }
            }
        }
        self
    }

    /// Positions a concentric or spiral iterator right after the chunk `last`, so a saved task
    /// resumes without walking every processed position. Ring `r` of the square starts after
    /// `(2r - 1)^2` points in both orders, so only that ring is walked. `None` for other
    /// patterns or a chunk outside the square, the caller then falls back to
    /// [`Self::skip_first`].
    #[must_use]
    pub fn resume_after(mut self, last: (i32, i32)) -> Option<Self> {
        let Source::Offsets(raw) = &mut self.source else {
            return None;
        };
        let dx = i64::from(last.0) - i64::from(self.region.center_x);
        let dz = i64::from(last.1) - i64::from(self.region.center_z);
        let r = dx.unsigned_abs().max(dz.unsigned_abs());
        if r > u64::from(self.region.extent().unsigned_abs()) {
            return None;
        }
        if r > 0 {
            raw.advance((2 * r - 1) * (2 * r - 1));
        }
        for _ in 0..=8 * r {
            let (ox, oz) = raw.next_offset()?;
            if (i64::from(ox), i64::from(oz)) == (dx, dz) {
                return Some(self);
            }
        }
        None
    }

    fn next_absolute(&mut self) -> Option<(i64, i64)> {
        match &mut self.source {
            Source::Offsets(raw) => {
                let (dx, dz) = raw.next_offset()?;
                Some((
                    i64::from(self.region.center_x) + i64::from(dx),
                    i64::from(self.region.center_z) + i64::from(dz),
                ))
            }
            Source::Rows(rows) => rows.next_point(),
            Source::Walk(walk) => walk.next_point(),
            Source::List(..) => None,
        }
    }
}

impl Iterator for ChunkIterator {
    type Item = (i32, i32);

    fn next(&mut self) -> Option<Self::Item> {
        if let Source::List(list, idx) = &mut self.source {
            let item = list.get(*idx).copied();
            if item.is_some() {
                *idx += 1;
            }
            return item;
        }
        loop {
            let (x, z) = self.next_absolute()?;
            let (Ok(x), Ok(z)) = (i32::try_from(x), i32::try_from(z)) else {
                continue;
            };
            // Row based sources only yield chunks of the region already.
            if !matches!(self.source, Source::Offsets(_))
                || self.region.contains_with(self.poly.as_ref(), x, z)
            {
                return Some((x, z));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::shape::Shape;

    const PATTERNS: [Pattern; 7] = [
        Pattern::Concentric,
        Pattern::Spiral,
        Pattern::Loop,
        Pattern::Strip,
        Pattern::Ring,
        Pattern::Region,
        Pattern::World,
    ];
    const SHAPES: [Shape; 9] = Shape::ALL;

    fn region_of(x: i32, z: i32) -> (i32, i32) {
        (x.div_euclid(32), z.div_euclid(32))
    }

    #[test]
    fn counts_match_total_and_no_duplicates_all_inside() {
        for pattern in PATTERNS {
            for shape in SHAPES {
                for radius in [0, 1, 2, 3, 7, 16, 25, 70] {
                    let region = Region::new(shape, -5, 9, radius, radius / 2 + 1);
                    let it = ChunkIterator::new(region, pattern);
                    let total = it.total();
                    let all: Vec<_> = it.collect();
                    let set: HashSet<_> = all.iter().copied().collect();
                    assert_eq!(all.len() as u64, total, "{pattern:?} {shape:?} r={radius}");
                    assert_eq!(set.len(), all.len(), "duplicates {pattern:?} {shape:?}");
                    assert!(all.iter().all(|&(x, z)| region.contains(x, z)));
                }
            }
        }
    }

    #[test]
    fn starts_at_center() {
        for pattern in [Pattern::Concentric, Pattern::Spiral] {
            let region = Region::uniform(Shape::Square, 4, 4, 5);
            assert_eq!(ChunkIterator::new(region, pattern).next(), Some((4, 4)));
        }
    }

    #[test]
    fn concentric_order_is_by_ring() {
        let region = Region::uniform(Shape::Square, 0, 0, 6);
        let mut last = 0;
        for (x, z) in ChunkIterator::new(region, Pattern::Concentric) {
            let ring = x.abs().max(z.abs());
            assert!(ring >= last, "ring went backwards at {x},{z}");
            last = ring;
        }
        assert_eq!(last, 6);
    }

    #[test]
    fn spiral_steps_are_adjacent() {
        let region = Region::uniform(Shape::Square, 0, 0, 8);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Spiral).collect();
        for w in pts.windows(2) {
            let d = (w[0].0 - w[1].0).abs() + (w[0].1 - w[1].1).abs();
            assert_eq!(d, 1, "{:?} -> {:?}", w[0], w[1]);
        }
    }

    #[test]
    fn loop_is_ascending_rows() {
        let region = Region::uniform(Shape::Square, -3, 2, 6);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Loop).collect();
        assert_eq!(pts.first(), Some(&(-9, -4)));
        assert_eq!(pts.last(), Some(&(3, 8)));
        for w in pts.windows(2) {
            assert!(
                (w[0].1, w[0].0) < (w[1].1, w[1].0),
                "{:?} -> {:?}",
                w[0],
                w[1]
            );
        }
    }

    #[test]
    fn strip_alternates_row_direction() {
        let region = Region::uniform(Shape::Square, 0, 0, 3);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Strip).collect();
        let rows: Vec<Vec<i32>> = pts
            .chunk_by(|a, b| a.1 == b.1)
            .map(|row| row.iter().map(|p| p.0).collect())
            .collect();
        assert_eq!(rows.len(), 7);
        for (i, row) in rows.iter().enumerate() {
            let mut sorted = row.clone();
            sorted.sort_unstable();
            if i % 2 == 1 {
                sorted.reverse();
            }
            assert_eq!(*row, sorted, "row {i}");
        }
        // serpentine: each step is to an adjacent chunk
        for w in pts.windows(2) {
            let d = (w[0].0 - w[1].0).abs() + (w[0].1 - w[1].1).abs();
            assert_eq!(d, 1);
        }
    }

    #[test]
    fn strip_with_circle_rows_still_alternate() {
        let region = Region::uniform(Shape::Circle, 0, 0, 10);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Strip).collect();
        let rows: Vec<&[(i32, i32)]> = pts.chunk_by(|a, b| a.1 == b.1).collect();
        for (i, row) in rows.iter().enumerate() {
            let asc = row.windows(2).all(|w| w[0].0 < w[1].0);
            let desc = row.windows(2).all(|w| w[0].0 > w[1].0);
            assert!(if i % 2 == 0 { asc } else { desc }, "row {i}");
        }
    }

    /// Number of times consecutive chunks change region.
    fn region_switches(pts: &[(i32, i32)]) -> usize {
        pts.windows(2)
            .filter(|w| region_of(w[0].0, w[0].1) != region_of(w[1].0, w[1].1))
            .count()
    }

    #[test]
    fn region_and_ring_have_region_locality() {
        let region = Region::uniform(Shape::Square, 10, -20, 100);
        for pattern in [Pattern::Region, Pattern::Ring, Pattern::World] {
            let pts: Vec<_> = ChunkIterator::new(region, pattern).collect();
            let regions: HashSet<_> = pts.iter().map(|&(x, z)| region_of(x, z)).collect();
            // each region is visited in one contiguous run
            assert_eq!(region_switches(&pts) + 1, regions.len(), "{pattern:?}");
        }
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Loop).collect();
        assert!(region_switches(&pts) > 100);
    }

    #[test]
    fn region_pattern_orders_regions_in_rows() {
        let region = Region::uniform(Shape::Square, 0, 0, 70);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Region).collect();
        let mut order = Vec::new();
        for &(x, z) in &pts {
            let r = region_of(x, z);
            if order.last() != Some(&r) {
                order.push(r);
            }
        }
        let keys: Vec<_> = order.iter().map(|&(rx, rz)| (rz, rx)).collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        // inside the first region: row order
        let first: Vec<_> = pts
            .iter()
            .take_while(|&&(x, z)| region_of(x, z) == order[0])
            .collect();
        assert!(
            first
                .windows(2)
                .all(|w| (w[0].1, w[0].0) < (w[1].1, w[1].0))
        );
    }

    #[test]
    fn ring_regions_move_outward() {
        let region = Region::uniform(Shape::Square, 20, 40, 150);
        let center = region_of(20, 40);
        let pts: Vec<_> = ChunkIterator::new(region, Pattern::Ring).collect();
        assert_eq!(region_of(pts[0].0, pts[0].1), center);
        let mut last = 0;
        for &(x, z) in &pts {
            let (rx, rz) = region_of(x, z);
            let d = (rx - center.0).abs().max((rz - center.1).abs());
            assert!(d >= last, "ring distance went backwards at {x},{z}");
            last = d;
        }
        assert!(last >= 3);
    }

    #[test]
    fn resume_skips_exactly_n() {
        for pattern in PATTERNS {
            for shape in SHAPES {
                let region = Region::new(shape, 2, -2, 9, 5);
                let full: Vec<_> = ChunkIterator::new(region, pattern).collect();
                for n in [0u64, 1, 5, 40, full.len() as u64 - 1] {
                    let rest: Vec<_> = ChunkIterator::new(region, pattern).skip_first(n).collect();
                    assert_eq!(rest, full[n as usize..], "{pattern:?} {shape:?} n={n}");
                }
                let none: Vec<_> = ChunkIterator::new(region, pattern)
                    .skip_first(full.len() as u64 + 10)
                    .collect();
                assert!(none.is_empty());
            }
        }
    }

    #[test]
    fn resume_skips_exactly_n_across_rows_and_regions() {
        for pattern in [
            Pattern::Loop,
            Pattern::Strip,
            Pattern::Region,
            Pattern::Ring,
            Pattern::World,
        ] {
            for shape in SHAPES {
                let region = Region::new(shape, -3, 40, 45, 30);
                let full: Vec<_> = ChunkIterator::new(region, pattern).collect();
                for n in (0..full.len())
                    .step_by(37)
                    .chain([full.len() - 1, full.len()])
                {
                    let rest: Vec<_> = ChunkIterator::new(region, pattern)
                        .skip_first(n as u64)
                        .collect();
                    assert_eq!(rest, full[n..], "{pattern:?} {shape:?} n={n}");
                }
            }
        }
    }

    #[test]
    fn csv_list_iterator_and_resume() {
        let list = vec![(0, 0), (-5, 7), (3, -9), (100, 100)];
        let it = ChunkIterator::from_list(list.clone());
        assert_eq!(it.total(), 4);
        assert_eq!(it.collect::<Vec<_>>(), list);
        let rest: Vec<_> = ChunkIterator::from_list(list.clone())
            .skip_first(2)
            .collect();
        assert_eq!(rest, list[2..]);
        let none = ChunkIterator::from_list(list.clone()).skip_first(99);
        assert_eq!(none.total(), 4);
        assert_eq!(none.count(), 0);
    }

    #[test]
    fn csv_parser() {
        let text = "\u{feff}# header\n\n 1, 2 \n-3,-4\n1,2\n  # note\n0,0\r\n";
        assert_eq!(parse_csv(text).unwrap(), vec![(1, 2), (-3, -4), (0, 0)]);
        assert_eq!(parse_csv("").unwrap(), vec![]);
    }

    #[test]
    fn csv_parser_reports_line_numbers() {
        let err = parse_csv("1,2\n# c\n\nabc\n").unwrap_err();
        assert!(err.to_string().starts_with("line 4:"), "{err}");
        assert!(
            parse_csv("1,2\n3\n")
                .unwrap_err()
                .to_string()
                .starts_with("line 2:")
        );
        assert!(parse_csv("1,2,3\n").is_err());
        assert!(parse_csv("1,99999999999\n").is_err());
    }

    #[test]
    fn csv_name_validation() {
        for ok in ["spawn", "my-list_1", "a.b"] {
            assert!(validate_csv_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../x",
            "a/b",
            "a\\b",
            "..",
            "a..b",
            "C:x",
            "/etc/passwd",
        ] {
            assert!(validate_csv_name(bad).is_err(), "{bad}");
        }
        assert_eq!(csv_path("spawn"), "data/spawn.csv");
    }

    #[test]
    fn pattern_args() {
        assert_eq!(
            parse_pattern_args("Csv", Some("list")).unwrap(),
            (Pattern::Csv, Some("list".to_string()))
        );
        assert!(parse_pattern_args("csv", None).is_err());
        assert!(parse_pattern_args("csv", Some("../x")).is_err());
        assert!(parse_pattern_args("loop", Some("x")).is_err());
        assert_eq!(
            parse_pattern_args("ring", None).unwrap(),
            (Pattern::Ring, None)
        );
        assert!(parse_pattern_args("nope", None).is_err());
        for p in PATTERNS {
            assert_eq!(p.name().parse::<Pattern>().unwrap(), p);
        }
    }

    #[test]
    fn resume_after_matches_skip_first_for_offset_patterns() {
        let shapes = [
            Shape::Square,
            Shape::Circle,
            Shape::Star,
            Shape::Triangle,
            Shape::Rectangle,
        ];
        for pattern in [Pattern::Concentric, Pattern::Spiral] {
            for shape in shapes {
                for (rx, rz) in [(0, 0), (1, 1), (4, 2), (7, 7)] {
                    let region = Region::new(shape, 3, -5, rx, rz);
                    let full: Vec<_> = ChunkIterator::new(region, pattern).collect();
                    for k in 1..=full.len() {
                        let resumed: Vec<_> = ChunkIterator::new(region, pattern)
                            .resume_after(full[k - 1])
                            .expect("a yielded chunk is inside the square")
                            .collect();
                        assert_eq!(resumed, full[k..], "{pattern:?} {shape:?} {rx} {rz} {k}");
                    }
                }
            }
        }
    }

    #[test]
    fn resume_after_refuses_other_patterns_and_far_chunks() {
        let region = Region::uniform(Shape::Square, 0, 0, 3);
        assert!(
            ChunkIterator::new(region, Pattern::Loop)
                .resume_after((0, 0))
                .is_none()
        );
        assert!(
            ChunkIterator::new(region, Pattern::Spiral)
                .resume_after((4, 0))
                .is_none()
        );
    }

    #[test]
    fn raw_advance_matches_stepping() {
        for pattern in [Pattern::Concentric, Pattern::Spiral] {
            for n in 0..140 {
                let mut stepped = Raw::new(pattern, 5);
                for _ in 0..n {
                    stepped.next_offset();
                }
                let mut jumped = Raw::new(pattern, 5);
                jumped.advance(n);
                let a: Vec<_> = std::iter::from_fn(|| stepped.next_offset()).collect();
                let b: Vec<_> = std::iter::from_fn(|| jumped.next_offset()).collect();
                assert_eq!(a, b, "{pattern:?} {n}");
            }
        }
    }

    #[test]
    fn resume_is_fast_on_huge_regions() {
        let region = Region::uniform(Shape::Circle, 0, 0, 1_000_000);
        let it = ChunkIterator::new(region, Pattern::Spiral)
            .resume_after((-500_000, 500_000))
            .unwrap();
        assert_eq!(it.take(2).count(), 2);
    }
}

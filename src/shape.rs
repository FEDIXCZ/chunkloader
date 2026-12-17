//! Selection shapes, expressed in chunk coordinates.
//!
//! All geometry is relative to the center chunk. A chunk is tested by its integer offset
//! `(dx, dz)` from the center, treated as a point. North is -z, east is +x.

use std::f64::consts::PI;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Distance tolerance (in chunks) for points on a polygon edge.
const EPS: f64 = 1e-9;
/// Inner radius of the star relative to its outer radius.
const STAR_INNER: f64 = 0.382;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Square,
    Circle,
    Rectangle,
    #[serde(alias = "oval")]
    Ellipse,
    Diamond,
    Triangle,
    Pentagon,
    Hexagon,
    Star,
}

impl Shape {
    pub const ALL: [Self; 9] = [
        Self::Square,
        Self::Circle,
        Self::Rectangle,
        Self::Ellipse,
        Self::Diamond,
        Self::Triangle,
        Self::Pentagon,
        Self::Hexagon,
        Self::Star,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Square => "square",
            Self::Circle => "circle",
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
            Self::Diamond => "diamond",
            Self::Triangle => "triangle",
            Self::Pentagon => "pentagon",
            Self::Hexagon => "hexagon",
            Self::Star => "star",
        }
    }

    /// Whether the shape uses both `radius_x` and `radius_z`. Others use `radius_x` only.
    pub const fn uses_two_radii(self) -> bool {
        matches!(self, Self::Rectangle | Self::Ellipse)
    }
}

impl FromStr for Shape {
    type Err = crate::lang::Msg;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "square" => Ok(Self::Square),
            "circle" => Ok(Self::Circle),
            "rectangle" => Ok(Self::Rectangle),
            "ellipse" | "oval" => Ok(Self::Ellipse),
            "diamond" => Ok(Self::Diamond),
            "triangle" => Ok(Self::Triangle),
            "pentagon" => Ok(Self::Pentagon),
            "hexagon" => Ok(Self::Hexagon),
            "star" => Ok(Self::Star),
            other => Err(crate::msg!(
                "unknown shape '{0}', expected square, circle, rectangle, ellipse (oval), diamond, triangle, pentagon, hexagon or star",
                other
            )),
        }
    }
}

/// Polygon vertices relative to the center, clockwise on screen (x right, z down).
#[derive(Clone, Copy, Debug)]
pub struct Poly {
    pts: [(f64, f64); 10],
    n: usize,
    convex: bool,
}

impl Poly {
    pub(crate) fn new(shape: Shape, r: f64) -> Option<Self> {
        let (n, convex) = match shape {
            Shape::Triangle => (3, true),
            Shape::Pentagon => (5, true),
            Shape::Hexagon => (6, true),
            Shape::Star => (10, false),
            _ => return None,
        };
        let mut pts = [(0.0, 0.0); 10];
        for (k, p) in pts.iter_mut().enumerate().take(n) {
            let (radius, angle) = if convex {
                (r, 2.0 * PI * k as f64 / n as f64)
            } else {
                let rad = if k % 2 == 0 { r } else { r * STAR_INNER };
                (rad, PI * k as f64 / 5.0)
            };
            *p = (radius * angle.sin(), -radius * angle.cos());
        }
        Some(Self { pts, n, convex })
    }

    fn edges(&self) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        (0..self.n).map(|i| (self.pts[i], self.pts[(i + 1) % self.n]))
    }

    pub(crate) fn contains(&self, x: f64, z: f64) -> bool {
        if self.convex {
            return self.edges().all(|(a, b)| {
                let len = (b.0 - a.0).hypot(b.1 - a.1);
                let cross = (b.0 - a.0) * (z - a.1) - (b.1 - a.1) * (x - a.0);
                cross >= -EPS * len
            });
        }
        if self
            .edges()
            .any(|(a, b)| segment_distance(a, b, x, z) <= EPS)
        {
            return true;
        }
        let mut inside = false;
        for (a, b) in self.edges() {
            if (a.1 > z) != (b.1 > z) {
                let cross_x = a.0 + (z - a.1) * (b.0 - a.0) / (b.1 - a.1);
                if x < cross_x {
                    inside = !inside;
                }
            }
        }
        inside
    }

    /// Integer bounding box `(min_dx, max_dx, min_dz, max_dz)` of the vertices.
    fn bounds(&self) -> (i64, i64, i64, i64) {
        let pts = &self.pts[..self.n];
        let min = |f: fn(&(f64, f64)) -> f64| pts.iter().map(f).fold(f64::INFINITY, f64::min);
        let max = |f: fn(&(f64, f64)) -> f64| pts.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
        (
            (min(|p| p.0) - EPS).ceil() as i64,
            (max(|p| p.0) + EPS).floor() as i64,
            (min(|p| p.1) - EPS).ceil() as i64,
            (max(|p| p.1) + EPS).floor() as i64,
        )
    }
}

impl Poly {
    /// Sorted, disjoint, inclusive integer `dx` ranges of the chunks on row `dz` that
    /// [`Self::contains`] accepts. The intervals come from the polygon edges, then the ends
    /// are settled with `contains` itself so the result matches it exactly.
    fn row_spans(&self, dz: i64) -> Vec<(i64, i64)> {
        let z = dz as f64;
        if self.convex {
            self.convex_spans(z)
        } else {
            self.star_spans(z)
        }
    }

    fn convex_spans(&self, z: f64) -> Vec<(i64, i64)> {
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for (a, b) in self.edges() {
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            let dy = b.1 - a.1;
            if dy.abs() <= 1e-9 * len {
                // Level edge: no x bound, `contains` settles it below.
                continue;
            }
            // cross(x) = c - dy * (x - a.0) >= 0
            let c = (b.0 - a.0) * (z - a.1) + EPS * len;
            let bound = a.0 + c / dy;
            if dy > 0.0 {
                hi = hi.min(bound);
            } else {
                lo = lo.max(bound);
            }
        }
        if !lo.is_finite() || !hi.is_finite() || lo > hi + 2.0 {
            return Vec::new();
        }
        let (l, h) = (lo.floor() as i64, hi.floor() as i64);
        let mut ends: Option<(i64, i64)> = None;
        for x in (l - 1..=l + 2).chain(h - 1..=h + 2) {
            if self.contains(x as f64, z) {
                ends = Some(ends.map_or((x, x), |(a, b)| (a.min(x), b.max(x))));
            }
        }
        ends.into_iter().collect()
    }

    fn star_spans(&self, z: f64) -> Vec<(i64, i64)> {
        let mut crossings = Vec::new();
        let mut checked: Vec<i64> = Vec::new();
        for (a, b) in self.edges() {
            if (a.1 > z) != (b.1 > z) {
                crossings.push(a.0 + (z - a.1) * (b.0 - a.0) / (b.1 - a.1));
            }
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            if (b.1 - a.1).abs() <= 1e-9 * len
                && z >= a.1.min(b.1) - 1e-6
                && z <= a.1.max(b.1) + 1e-6
            {
                // Level edge on this row: every chunk along it may be accepted by the edge test.
                let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
                checked.extend(x0.floor() as i64 - 1..=x1.ceil() as i64 + 1);
            }
        }
        crossings.sort_by(f64::total_cmp);
        let mut spans: Vec<(i64, i64)> = Vec::new();
        for pair in crossings.as_chunks::<2>().0 {
            let (c0, c1) = (pair[0].floor() as i64, pair[1].ceil() as i64);
            // Clearly inside; the ends are checked one by one.
            if c0 + 2 <= c1 - 2 {
                spans.push((c0 + 2, c1 - 2));
            }
            checked.extend(c0 - 1..=c0 + 1);
            checked.extend(c1 - 1..=c1 + 1);
        }
        checked.sort_unstable();
        checked.dedup();
        spans.extend(
            checked
                .into_iter()
                .filter(|&x| self.contains(x as f64, z))
                .map(|x| (x, x)),
        );
        spans.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::new();
        for (a, b) in spans {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        merged
    }
}

fn segment_distance(a: (f64, f64), b: (f64, f64), x: f64, z: f64) -> f64 {
    let (vx, vz) = (b.0 - a.0, b.1 - a.1);
    let len2 = vx * vx + vz * vz;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((x - a.0) * vx + (z - a.1) * vz) / len2).clamp(0.0, 1.0)
    };
    (x - (a.0 + t * vx)).hypot(z - (a.1 + t * vz))
}

/// A shape placed in the world: center chunk plus radii in chunks.
///
/// Single-radius shapes use `radius_x` and ignore `radius_z`. A square of radius `r`
/// covers `(2r+1)^2` chunks. A circle keeps the chunks with `dx^2 + dz^2 <= r^2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub shape: Shape,
    pub center_x: i32,
    pub center_z: i32,
    pub radius_x: i32,
    pub radius_z: i32,
}

impl Region {
    pub const fn new(
        shape: Shape,
        center_x: i32,
        center_z: i32,
        radius_x: i32,
        radius_z: i32,
    ) -> Self {
        Self {
            shape,
            center_x,
            center_z,
            radius_x,
            radius_z,
        }
    }

    /// Region with the same radius on both axes.
    pub const fn uniform(shape: Shape, center_x: i32, center_z: i32, radius: i32) -> Self {
        Self::new(shape, center_x, center_z, radius, radius)
    }

    /// Effective non-negative radii `(rx, rz)`.
    fn radii(&self) -> (i64, i64) {
        let rx = i64::from(self.radius_x.max(0));
        let rz = if self.shape.uses_two_radii() {
            i64::from(self.radius_z.max(0))
        } else {
            rx
        };
        (rx, rz)
    }

    /// Polygon data for polygon shapes. Build once and reuse in hot loops.
    pub fn poly(&self) -> Option<Poly> {
        Poly::new(self.shape, self.radii().0 as f64)
    }

    /// Integer bounding box of offsets `(min_dx, max_dx, min_dz, max_dz)`.
    pub fn bounds(&self) -> (i64, i64, i64, i64) {
        let (rx, rz) = self.radii();
        match self.poly() {
            Some(p) if rx > 0 => p.bounds(),
            Some(_) => (0, 0, 0, 0),
            None => (-rx, rx, -rz, rz),
        }
    }

    /// Half-size of the smallest center-aligned square covering the bounding box.
    pub fn extent(&self) -> i32 {
        let (a, b, c, d) = self.bounds();
        let m = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
        i32::try_from(m).unwrap_or(i32::MAX)
    }

    /// Whether the absolute chunk coordinate lies inside the region.
    pub fn contains(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.contains_with(self.poly().as_ref(), chunk_x, chunk_z)
    }

    /// Like [`Self::contains`], with the polygon from [`Self::poly`] supplied by the caller.
    pub fn contains_with(&self, poly: Option<&Poly>, chunk_x: i32, chunk_z: i32) -> bool {
        let dx = i64::from(chunk_x) - i64::from(self.center_x);
        let dz = i64::from(chunk_z) - i64::from(self.center_z);
        let (rx, rz) = self.radii();
        match self.shape {
            Shape::Square | Shape::Rectangle => dx.abs() <= rx && dz.abs() <= rz,
            Shape::Circle => dx * dx + dz * dz <= rx * rx,
            Shape::Diamond => dx.abs() + dz.abs() <= rx,
            Shape::Ellipse => ellipse_contains(dx, dz, rx, rz),
            Shape::Triangle | Shape::Pentagon | Shape::Hexagon | Shape::Star => {
                if rx == 0 {
                    return dx == 0 && dz == 0;
                }
                poly.is_some_and(|p| p.contains(dx as f64, dz as f64))
            }
        }
    }

    /// Inclusive `dx` ranges (offsets from the center) of the chunks inside the region on the
    /// row `dz` offset from the center. Sorted and disjoint, empty when the row misses the shape.
    pub fn row_spans(&self, dz: i64) -> Vec<(i64, i64)> {
        let (rx, rz) = self.radii();
        let half = |h: i64| vec![(-h, h)];
        match self.shape {
            Shape::Square | Shape::Rectangle => {
                if dz.abs() <= rz {
                    half(rx)
                } else {
                    Vec::new()
                }
            }
            Shape::Circle => {
                if dz.abs() <= rx {
                    half((rx * rx - dz * dz).isqrt())
                } else {
                    Vec::new()
                }
            }
            Shape::Diamond => {
                if dz.abs() <= rx {
                    half(rx - dz.abs())
                } else {
                    Vec::new()
                }
            }
            Shape::Ellipse => {
                if rz == 0 {
                    return if dz == 0 { half(rx) } else { Vec::new() };
                }
                if dz.abs() > rz {
                    return Vec::new();
                }
                let (rx2, rz2, dz2) = (
                    i128::from(rx) * i128::from(rx),
                    i128::from(rz) * i128::from(rz),
                    i128::from(dz) * i128::from(dz),
                );
                let h = i64::try_from((rx2 * (rz2 - dz2) / rz2).isqrt()).unwrap_or(i64::MAX);
                half(h)
            }
            Shape::Triangle | Shape::Pentagon | Shape::Hexagon | Shape::Star => {
                if rx == 0 {
                    return if dz == 0 { half(0) } else { Vec::new() };
                }
                self.poly().map_or_else(Vec::new, |p| p.row_spans(dz))
            }
        }
    }

    /// Exact number of chunks inside the region. Closed form for square, rectangle and diamond,
    /// otherwise summed row by row (cost proportional to the number of rows, not the area).
    pub fn total(&self) -> u64 {
        let (rx, rz) = self.radii();
        let (rx, rz) = (rx.unsigned_abs(), rz.unsigned_abs());
        match self.shape {
            Shape::Square | Shape::Rectangle => (2 * rx + 1) * (2 * rz + 1),
            Shape::Diamond => 2 * rx * (rx + 1) + 1,
            _ => {
                let (_, _, z0, z1) = self.bounds();
                (z0..=z1)
                    .flat_map(|dz| self.row_spans(dz))
                    .map(|(a, b)| (b - a + 1).unsigned_abs())
                    .sum()
            }
        }
    }
}

/// `(dx/rx)^2 + (dz/rz)^2 <= 1` in exact integer arithmetic.
fn ellipse_contains(dx: i64, dz: i64, rx: i64, rz: i64) -> bool {
    if rx == 0 {
        return dx == 0 && dz.abs() <= rz;
    }
    if rz == 0 {
        return dz == 0 && dx.abs() <= rx;
    }
    let (dx, dz, rx, rz) = (
        i128::from(dx),
        i128::from(dz),
        i128::from(rx),
        i128::from(rz),
    );
    dx * dx * rz * rz + dz * dz * rx * rx <= rx * rx * rz * rz
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(region: &Region) -> u64 {
        let mut n = 0;
        for x in -60..=60 {
            for z in -60..=60 {
                if region.contains(region.center_x + x, region.center_z + z) {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn square_contains_edges_not_beyond() {
        let r = Region::uniform(Shape::Square, 10, -4, 3);
        assert!(r.contains(10, -4));
        assert!(r.contains(13, -1));
        assert!(r.contains(7, -7));
        assert!(!r.contains(14, -4));
        assert!(!r.contains(10, -8));
    }

    #[test]
    fn circle_excludes_corners() {
        let r = Region::uniform(Shape::Circle, 0, 0, 5);
        assert!(r.contains(5, 0));
        assert!(r.contains(3, 4));
        assert!(!r.contains(4, 4));
        assert!(!r.contains(5, 5));
    }

    #[test]
    fn rectangle_uses_both_radii() {
        let r = Region::new(Shape::Rectangle, 0, 0, 5, 2);
        assert!(r.contains(5, 2));
        assert!(r.contains(-5, -2));
        assert!(!r.contains(6, 0));
        assert!(!r.contains(0, 3));
        assert_eq!(r.total(), 11 * 5);
    }

    #[test]
    fn ellipse_uses_both_radii() {
        let r = Region::new(Shape::Ellipse, 0, 0, 10, 4);
        assert!(r.contains(10, 0));
        assert!(r.contains(0, 4));
        assert!(!r.contains(0, 5));
        assert!(!r.contains(11, 0));
        assert!(!r.contains(10, 4));
        // 6^2/100 + 3^2/16 = 0.36 + 0.5625 <= 1
        assert!(r.contains(6, 3));
        // 8^2/100 + 3^2/16 = 0.64 + 0.5625 > 1
        assert!(!r.contains(8, 3));
    }

    #[test]
    fn ellipse_with_equal_radii_is_circle() {
        for r in 0..20 {
            let e = Region::uniform(Shape::Ellipse, 0, 0, r);
            let c = Region::uniform(Shape::Circle, 0, 0, r);
            assert_eq!(e.total(), c.total());
            for x in -r..=r {
                for z in -r..=r {
                    assert_eq!(e.contains(x, z), c.contains(x, z));
                }
            }
        }
    }

    #[test]
    fn diamond_edges() {
        let r = Region::uniform(Shape::Diamond, 0, 0, 4);
        assert!(r.contains(4, 0));
        assert!(r.contains(2, 2));
        assert!(!r.contains(3, 2));
        assert_eq!(r.total(), 41);
    }

    #[test]
    fn single_radius_shapes_ignore_radius_z() {
        for shape in Shape::ALL.into_iter().filter(|s| !s.uses_two_radii()) {
            let a = Region::new(shape, 0, 0, 6, 6);
            let b = Region::new(shape, 0, 0, 6, 99);
            assert_eq!(a.total(), b.total(), "{shape:?}");
            assert_eq!(a.bounds(), b.bounds(), "{shape:?}");
        }
    }

    #[test]
    fn totals_match_brute_force() {
        for shape in Shape::ALL {
            for rx in 0..30 {
                for rz in [0, 1, rx, rx / 2 + 3, 25] {
                    let region = Region::new(shape, 7, -3, rx, rz);
                    assert_eq!(region.total(), brute(&region), "{shape:?} rx={rx} rz={rz}");
                }
            }
        }
    }

    #[test]
    fn row_spans_and_totals_match_brute_force_at_many_sizes() {
        let radii = (0..=60).chain([77, 100, 157, 200]);
        for shape in Shape::ALL {
            for rx in radii.clone() {
                for rz in [rx, rx / 3 + 1, rx * 2 + 1] {
                    let region = Region::new(shape, 3, -9, rx, rz);
                    let (x0, x1, z0, z1) = region.bounds();
                    let mut total = 0u64;
                    for dz in z0 - 2..=z1 + 2 {
                        let spans = region.row_spans(dz);
                        let mut expect = Vec::new();
                        for dx in x0 - 2..=x1 + 2 {
                            if region.contains(3 + dx as i32, -9 + dz as i32) {
                                expect.push(dx);
                            }
                        }
                        let got: Vec<i64> = spans.iter().flat_map(|&(a, b)| a..=b).collect();
                        assert_eq!(got, expect, "{shape:?} rx={rx} rz={rz} dz={dz}");
                        total += got.len() as u64;
                    }
                    assert_eq!(region.total(), total, "{shape:?} rx={rx} rz={rz}");
                }
            }
        }
    }

    #[test]
    fn huge_totals_are_fast_and_sane() {
        for shape in Shape::ALL {
            let r = Region::uniform(shape, 0, 0, 1_875_000);
            let t = r.total();
            assert!(t > 0, "{shape:?}");
        }
    }

    #[test]
    fn bounds_cover_every_contained_chunk() {
        for shape in Shape::ALL {
            for rx in [0, 1, 2, 5, 13, 30] {
                let region = Region::new(shape, 0, 0, rx, rx + 4);
                let (x0, x1, z0, z1) = region.bounds();
                for x in -60..=60 {
                    for z in -60..=60 {
                        if region.contains(x, z) {
                            assert!(
                                (x0..=x1).contains(&i64::from(x))
                                    && (z0..=z1).contains(&i64::from(z)),
                                "{shape:?} rx={rx} ({x},{z}) outside {:?}",
                                (x0, x1, z0, z1)
                            );
                        }
                    }
                }
                assert!(i64::from(region.extent()) >= x1.max(z1));
            }
        }
    }

    #[test]
    fn symmetry() {
        for shape in Shape::ALL {
            for rx in [0, 1, 4, 9, 20] {
                let region = Region::new(shape, 0, 0, rx, rx / 2 + 1);
                let z_symmetric = !matches!(shape, Shape::Triangle | Shape::Pentagon | Shape::Star);
                for x in -30..=30 {
                    for z in -30..=30 {
                        let c = region.contains(x, z);
                        assert_eq!(
                            c,
                            region.contains(-x, z),
                            "x-mirror {shape:?} rx={rx} ({x},{z})"
                        );
                        if z_symmetric {
                            assert_eq!(
                                c,
                                region.contains(x, -z),
                                "z-mirror {shape:?} rx={rx} ({x},{z})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn polygons_contain_center_and_exclude_far_corners() {
        for shape in [
            Shape::Triangle,
            Shape::Pentagon,
            Shape::Hexagon,
            Shape::Star,
        ] {
            for r in 0..25 {
                let region = Region::uniform(shape, 3, 3, r);
                assert!(region.contains(3, 3), "{shape:?} r={r} center");
                if r > 0 {
                    assert!(!region.contains(3 + r, 3 + r), "{shape:?} r={r} se corner");
                    assert!(!region.contains(3 - r, 3 - r), "{shape:?} r={r} nw corner");
                    assert!(!region.contains(3 + r, 3 - r), "{shape:?} r={r} ne corner");
                    assert!(!region.contains(3 - r, 3 + r), "{shape:?} r={r} sw corner");
                }
            }
        }
    }

    #[test]
    fn triangle_points_north() {
        let r = Region::uniform(Shape::Triangle, 0, 0, 10);
        assert!(r.contains(0, -10));
        assert!(!r.contains(0, 10));
        assert!(r.contains(0, 5));
        assert!(!r.contains(0, 6));
        // wide at the south edge, narrow at the tip
        assert!(r.contains(8, 5));
        assert!(!r.contains(8, -5));
    }

    #[test]
    fn star_has_points_and_notches() {
        let r = Region::uniform(Shape::Star, 0, 0, 20);
        assert!(r.contains(0, -20));
        assert!(r.contains(0, 0));
        // between the north and north-east tips the star is notched
        assert!(!r.contains(8, -16));
        assert!(Region::uniform(Shape::Pentagon, 0, 0, 20).total() > r.total());
    }

    #[test]
    fn parse_shape() {
        assert_eq!("Circle".parse::<Shape>(), Ok(Shape::Circle));
        assert_eq!("oval".parse::<Shape>(), Ok(Shape::Ellipse));
        for s in Shape::ALL {
            assert_eq!(s.name().parse::<Shape>(), Ok(s));
        }
        assert!("blob".parse::<Shape>().is_err());
    }
}

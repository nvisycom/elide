//! Closed polygon.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::{Coordinate, Point};

/// A closed polygon, given by its ordered vertices, the last joined to the
/// first.
///
/// Generic over the coordinate scalar (a [`Coordinate`]).
///
/// A richer location than a [`BoundingBox`] for detections whose extent is not
/// rectangular: rotated text, a region traced by a vision model, a signature.
/// The boundary is implicitly closed, so the last vertex connects back to the
/// first.
///
/// Like [`BoundingBox`], `Polygon<f64>` is a fractional geometric claim; the
/// overlap test ([`overlaps`]) lives only on that float instantiation, as it is
/// pure floating-point geometry.
///
/// [`BoundingBox`]: super::BoundingBox
/// [`overlaps`]: Self::overlaps
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Polygon<C: Coordinate>(Vec<Point<C>>);

#[cfg(feature = "schema")]
super::schema::coordinate_transparent_schema!(Polygon(Vec<Point<C>>));

impl<C: Coordinate> Polygon<C> {
    /// Polygon from its ordered vertices.
    pub fn new(vertices: impl Into<Vec<Point<C>>>) -> Self {
        Self(vertices.into())
    }

    /// Polygon's vertices, in order.
    pub fn vertices(&self) -> &[Point<C>] {
        &self.0
    }

    /// Number of vertices.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the polygon has no vertices.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Polygon<f64> {
    /// Whether this polygon overlaps `other`.
    ///
    /// Uses the separating-axis theorem, which is exact for **convex** polygons
    /// (axis-aligned or rotated rectangles, quadrilaterals from an OCR engine,
    /// vision-model regions). Two polygons overlap when no edge-normal axis
    /// separates them. A polygon that encloses no area (fewer than three
    /// vertices, or all of them on one line) never overlaps.
    ///
    /// Touching-but-disjoint polygons (sharing only an edge or vertex) do not
    /// count as overlapping, matching the [`BoundingBox`] convention.
    ///
    /// [`BoundingBox`]: super::BoundingBox
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.doubled_area() == 0.0 || other.doubled_area() == 0.0 {
            return false;
        }
        !self.separates(other) && !other.separates(self)
    }

    /// Whether this polygon contains all of `other`, boundary included.
    ///
    /// Every vertex of `other` must lie on the inner side of every edge of
    /// `self`. For a **convex** polygon that is exact, as `other` lies within
    /// the hull of its vertices. For a concave one the test admits only what
    /// lies within every edge, a subset of the polygon, so it can deny a
    /// containment but never claim a false one. A polygon enclosing no area
    /// contains nothing, and nothing contains an empty polygon.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        let n = self.0.len();
        // The sign of the area gives the winding, and so which side of each
        // edge is inside.
        let winding = self.doubled_area();
        if winding == 0.0 || other.0.is_empty() {
            return false;
        }
        (0..n).all(|i| {
            let start = self.0[i];
            let normal = (self.0[(i + 1) % n] - start).perp();
            other
                .0
                .iter()
                .all(|&p| normal.dot(p - start) * winding.signum() >= 0.0)
        })
    }

    /// Twice the polygon's signed area: positive for one winding, negative for
    /// the other, and zero for a polygon that encloses none (fewer than three
    /// vertices, or all of them on one line).
    ///
    /// Each vertex is measured from the first, so a small polygon far from the
    /// origin keeps its area rather than losing it to the cancellation of
    /// large products.
    fn doubled_area(&self) -> f64 {
        let n = self.0.len();
        if n < 3 {
            return 0.0;
        }
        let origin = self.0[0];
        (0..n)
            .map(|i| {
                (self.0[i] - origin)
                    .perp()
                    .dot(self.0[(i + 1) % n] - origin)
            })
            .sum()
    }

    /// Whether any edge of `self` yields an axis that separates it from `other`
    /// (their projections onto that edge normal don't overlap).
    ///
    /// An edge of no length, between a repeated vertex and itself, has no
    /// normal and so no axis; it is skipped rather than read as a separation.
    fn separates(&self, other: &Self) -> bool {
        for i in 0..self.0.len() {
            let edge = self.0[(i + 1) % self.0.len()] - self.0[i];
            if edge.x == 0.0 && edge.y == 0.0 {
                continue;
            }
            let axis = edge.perp();
            let (a_min, a_max) = self.project(axis);
            let (b_min, b_max) = other.project(axis);
            // A strict gap means a separating axis exists (touching is
            // disjoint).
            if a_max <= b_min || b_max <= a_min {
                return true;
            }
        }
        false
    }

    /// Project the vertices onto `axis`, returning the `(min, max)` of the dot
    /// products.
    fn project(&self, axis: Point<f64>) -> (f64, f64) {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for &p in &self.0 {
            let d = p.dot(axis);
            min = min.min(d);
            max = max.max(d);
        }
        (min, max)
    }
}

impl<C: Coordinate> FromIterator<Point<C>> for Polygon<C> {
    fn from_iter<I: IntoIterator<Item = Point<C>>>(vertices: I) -> Self {
        Self(vertices.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Axis-aligned square `[x, x+s] x [y, y+s]` as a polygon.
    fn square(x: f64, y: f64, s: f64) -> Polygon<f64> {
        Polygon::new(vec![
            Point::new(x, y),
            Point::new(x + s, y),
            Point::new(x + s, y + s),
            Point::new(x, y + s),
        ])
    }

    #[test]
    fn overlapping_squares() {
        assert!(square(0.0, 0.0, 10.0).overlaps(&square(5.0, 5.0, 10.0)));
    }

    #[test]
    fn disjoint_squares() {
        assert!(!square(0.0, 0.0, 10.0).overlaps(&square(20.0, 20.0, 5.0)));
    }

    /// A repeated vertex, as rounding to a grid can leave, adds an edge of no
    /// length, which separates nothing.
    #[test]
    fn a_repeated_vertex_still_overlaps() {
        let repeated = Polygon::new(vec![
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
        ]);
        assert!(repeated.overlaps(&repeated));
        assert!(repeated.overlaps(&square(1.0, 5.0, 2.0)));
    }

    /// A small polygon far from the origin keeps its area, and so overlaps
    /// itself and contains itself.
    #[test]
    fn a_polygon_far_from_the_origin_keeps_its_area() {
        let far = square(134_217_728.0, 134_217_728.0, 1.0);
        assert!(far.overlaps(&far));
        assert!(far.contains(&far));
    }

    /// A polygon with no area, its vertices repeated or on one line, overlaps
    /// nothing.
    #[test]
    fn a_polygon_with_no_area_overlaps_nothing() {
        let point = Polygon::new(vec![Point::new(5.0, 5.0); 3]);
        let line = Polygon::new(vec![
            Point::new(0.0, 5.0),
            Point::new(5.0, 5.0),
            Point::new(10.0, 5.0),
        ]);
        for empty in [point, line] {
            assert!(!empty.overlaps(&square(0.0, 0.0, 10.0)));
            assert!(!square(0.0, 0.0, 10.0).overlaps(&empty));
        }
    }

    #[test]
    fn touching_edges_do_not_overlap() {
        // Right edge of the first meets the left edge of the second.
        assert!(!square(0.0, 0.0, 10.0).overlaps(&square(10.0, 0.0, 10.0)));
    }

    #[test]
    fn rotated_diamond_overlaps_square() {
        // A diamond centered at (5, 5) overlapping a unit square at origin.
        let diamond = Polygon::new(vec![
            Point::new(5.0, 0.0),
            Point::new(10.0, 5.0),
            Point::new(5.0, 10.0),
            Point::new(0.0, 5.0),
        ]);
        assert!(diamond.overlaps(&square(0.0, 0.0, 3.0)));
    }

    #[test]
    fn a_triangle_contains_only_what_lies_within_it() {
        let triangle = Polygon::new(vec![
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(0.0, 10.0),
        ]);
        let inside = Polygon::new(vec![
            Point::new(1.0, 1.0),
            Point::new(3.0, 1.0),
            Point::new(3.0, 3.0),
            Point::new(1.0, 3.0),
        ]);
        let corner = Polygon::new(vec![
            Point::new(7.0, 1.0),
            Point::new(9.0, 1.0),
            Point::new(9.0, 4.0),
            Point::new(7.0, 4.0),
        ]);
        assert!(triangle.contains(&inside));
        assert!(!triangle.contains(&corner));
        assert!(triangle.contains(&triangle));
    }

    #[test]
    fn containment_holds_for_either_winding() {
        let clockwise = Polygon::new(
            square(0.0, 0.0, 10.0)
                .vertices()
                .iter()
                .rev()
                .copied()
                .collect::<Vec<_>>(),
        );
        assert!(clockwise.contains(&square(2.0, 2.0, 3.0)));
        assert!(!clockwise.contains(&square(8.0, 8.0, 3.0)));
    }

    #[test]
    fn containment_includes_boundary_but_rejects_empty_and_zero_area_regions() {
        let outer = square(0.0, 0.0, 10.0);
        let touching = square(8.0, 8.0, 2.0);
        let outside = square(8.0, 8.0, 2.5);
        let empty = Polygon::new(Vec::new());
        let collinear = Polygon::new(vec![
            Point::new(0.0, 0.0),
            Point::new(2.0, 2.0),
            Point::new(4.0, 4.0),
        ]);

        assert!(outer.contains(&touching));
        assert!(!outer.contains(&outside));
        assert!(!outer.contains(&empty));
        assert!(!empty.contains(&touching));
        assert!(!collinear.contains(&collinear));
    }

    #[test]
    fn degenerate_polygon_never_overlaps() {
        let line = Polygon::new(vec![Point::new(0.0, 0.0), Point::new(10.0, 0.0)]);
        assert!(!line.overlaps(&square(0.0, 0.0, 10.0)));
    }
}

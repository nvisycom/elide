//! [`ImageLocation`]: a 2-D region within image content.

use std::cmp::Ordering;
use std::num::NonZeroU32;

use elide_core::audit::AuditHash;
use elide_core::modality::{ModalityLocation, Overlap};
use elide_core::primitive::FixedScale;
#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::primitive::{BoundingBox, Point, Polygon};

/// A region of an image: a bounding box, optionally a tighter polygon.
///
/// An axis-aligned [`BoundingBox`] in pixel coordinates locates the region; an
/// optional [`Polygon`] captures a rotated or quadrilateral shape when the
/// source produced one (OCR engines that emit 4-point polygons), and an
/// optional page number addresses multi-page documents.
///
/// Coordinates are held in whole thousandths of a pixel, the steps an audit
/// hash covers, so a location verifies after a trip through any serialized
/// form. Each is rounded to a step as the location is made or read: the
/// bounding box outward, its top-left corner down and its bottom-right corner
/// up, so it still covers every pixel the original touched, and a polygon
/// vertex to the nearest step. Coordinates are kept within a billion pixels of
/// the origin; a NaN reads as `0`.
#[derive(Debug, Clone, PartialEq, Eq, AuditHash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "Repr", into = "Repr"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A region of an image: a bounding box in pixel coordinates, optionally a \
        tighter polygon for a rotated or quadrilateral shape (as OCR engines emit), \
        and optionally a page number for multi-page documents."
    )
)]
pub struct ImageLocation {
    /// Top-left corner of the bounding box.
    min: Step,
    /// Bottom-right corner of the bounding box.
    max: Step,
    /// Polygon vertices when the region is rotated or quadrilateral.
    polygon: Option<Vec<Step>>,
    /// 1-based page number, for multi-page documents like PDFs.
    page: Option<NonZeroU32>,
}

/// Thousandths of a pixel, the steps coordinates are held in.
///
/// Part of the audit hash format: changing it changes the hash of every image
/// location.
const MILLIPIXELS: FixedScale = FixedScale::new(1_000.0);

/// The farthest a coordinate sits from the origin, in pixels. Keeps every step
/// exactly representable as an `f64`.
const MAX_PIXELS: f64 = 1e9;

impl ImageLocation {
    /// Location from the bounding box alone, every optional field unset.
    pub fn new(bounding_box: BoundingBox<f64>) -> Self {
        Self {
            min: Step::new(bounding_box.min, FixedScale::floor),
            max: Step::new(bounding_box.max, FixedScale::ceil),
            polygon: None,
            page: None,
        }
    }

    /// Axis-aligned bounding box of the region, in pixel coordinates.
    pub fn bounding_box(&self) -> BoundingBox<f64> {
        BoundingBox::new(self.min.into(), self.max.into())
    }

    /// Polygon vertices when the region is rotated or quadrilateral.
    /// Axis-aligned-only sources leave this unset.
    pub fn polygon(&self) -> Option<Polygon<f64>> {
        let vertices = self.polygon.as_ref()?;
        Some(vertices.iter().copied().map(Point::from).collect())
    }

    /// Set the page number.
    #[must_use]
    pub fn with_page(mut self, page: NonZeroU32) -> Self {
        self.page = Some(page);
        self
    }

    /// Set the region polygon.
    #[must_use]
    pub fn with_polygon(mut self, polygon: Polygon<f64>) -> Self {
        let vertices = polygon.vertices().iter();
        self.polygon = Some(
            vertices
                .map(|&vertex| Step::new(vertex, FixedScale::nearest))
                .collect(),
        );
        self
    }

    /// Region's shape as a polygon: its explicit [`polygon`] when set,
    /// otherwise its bounding box as a rectangle.
    ///
    /// [`polygon`]: Self::polygon
    fn shape(&self) -> Polygon<f64> {
        self.polygon()
            .unwrap_or_else(|| self.bounding_box().to_polygon())
    }
}

impl ModalityLocation for ImageLocation {
    fn page(&self) -> Option<NonZeroU32> {
        self.page
    }

    fn overlap(&self, other: &Self) -> Overlap {
        // Regions on different pages never overlap, even with identical
        // coordinates.
        if self.page != other.page {
            return Overlap::Disjoint;
        }
        // Exact shapes refine the bounding-box test: a rotated or
        // quadrilateral polygon is honored when present, so two boxes whose
        // polygons don't actually intersect aren't a false overlap.
        if !self.shape().overlaps(&other.shape()) {
            return Overlap::Disjoint;
        }
        // Containment and the IoU measure use the bounding box; exact
        // polygon containment is not modelled.
        self.bounding_box().overlap(&other.bounding_box())
    }

    fn covers(&self, other: &Self) -> bool {
        // Exact shapes, not bounding boxes: a triangle's box contains
        // regions that reach outside the triangle.
        self == other || (self.page == other.page && self.shape().contains(&other.shape()))
    }

    fn union(&self, other: &Self) -> Option<Self> {
        // A single region can't span two pages; require agreement.
        if self.page != other.page {
            return None;
        }
        // The union of two boxes is an axis-aligned rectangle, so any
        // rotated/quadrilateral polygon is dropped, the bounding union is
        // what gets redacted.
        Some(Self {
            min: Step {
                x: self.min.x.min(other.min.x),
                y: self.min.y.min(other.min.y),
            },
            max: Step {
                x: self.max.x.max(other.max.x),
                y: self.max.y.max(other.max.y),
            },
            polygon: None,
            page: self.page,
        })
    }

    fn span_cmp(&self, other: &Self) -> Ordering {
        // By area: the larger region is the more specific match.
        self.bounding_box()
            .area()
            .total_cmp(&other.bounding_box().area())
    }

    fn position_cmp(&self, other: &Self) -> Ordering {
        // Reading order: page (an unpaged region first), then top-to-bottom,
        // then left-to-right.
        self.page
            .cmp(&other.page)
            .then(self.min.y.cmp(&other.min.y))
            .then(self.min.x.cmp(&other.min.x))
    }
}

/// A point in whole thousandths of a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, AuditHash)]
struct Step {
    x: i64,
    y: i64,
}

impl Step {
    /// `point` in whole steps on each axis, rounded by `round`, within
    /// [`MAX_PIXELS`] of the origin.
    fn new(point: Point<f64>, round: fn(FixedScale, f64) -> i64) -> Self {
        let steps = |value: f64| round(MILLIPIXELS, value.clamp(-MAX_PIXELS, MAX_PIXELS));
        Self {
            x: steps(point.x),
            y: steps(point.y),
        }
    }
}

impl From<Step> for Point<f64> {
    fn from(step: Step) -> Self {
        Point::new(MILLIPIXELS.value(step.x), MILLIPIXELS.value(step.y))
    }
}

/// The serialized form of an [`ImageLocation`], in pixels.
#[cfg(feature = "serde")]
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct Repr {
    /// Axis-aligned bounding box of the region, in pixel coordinates.
    bounding_box: BoundingBox<f64>,
    /// Polygon vertices when the region is rotated or quadrilateral.
    /// Axis-aligned-only sources leave this unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    polygon: Option<Polygon<f64>>,
    /// 1-based page number, for multi-page documents like PDFs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<NonZeroU32>,
}

#[cfg(feature = "serde")]
impl From<Repr> for ImageLocation {
    fn from(repr: Repr) -> Self {
        let mut location = Self::new(repr.bounding_box);
        if let Some(polygon) = repr.polygon {
            location = location.with_polygon(polygon);
        }
        if let Some(page) = repr.page {
            location = location.with_page(page);
        }
        location
    }
}

#[cfg(feature = "serde")]
impl From<ImageLocation> for Repr {
    fn from(location: ImageLocation) -> Self {
        Self {
            bounding_box: location.bounding_box(),
            polygon: location.polygon(),
            page: location.page,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::primitive::{Dimensions, Point};

    fn page(number: u32) -> NonZeroU32 {
        NonZeroU32::new(number).unwrap()
    }

    /// A location over the box at `(x, y)` sized `w` by `h`.
    fn loc([x, y, w, h]: [f64; 4]) -> ImageLocation {
        ImageLocation::new(BoundingBox::from_origin(
            Point::new(x, y),
            Dimensions::new(w, h),
        ))
    }

    #[test]
    fn overlaps_requires_same_page() {
        let a = loc([0.0, 0.0, 10.0, 10.0]);
        let b = loc([5.0, 5.0, 10.0, 10.0]);
        assert!(a.overlaps(&b));
        let b_page2 = b.with_page(page(2));
        assert!(!a.overlaps(&b_page2));
    }

    #[test]
    fn a_polygon_covers_by_its_shape_not_its_box() {
        let triangle = loc([0.0, 0.0, 10.0, 10.0]).with_polygon(Polygon::new(vec![
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(0.0, 10.0),
        ]));
        assert!(triangle.covers(&loc([1.0, 1.0, 2.0, 2.0])));
        assert!(!triangle.covers(&loc([7.0, 1.0, 2.0, 3.0])));
        assert!(loc([0.0, 0.0, 10.0, 10.0]).covers(&loc([7.0, 1.0, 2.0, 3.0])));
        assert!(triangle.covers(&triangle));
        assert!(
            !triangle
                .clone()
                .with_page(page(2))
                .covers(&loc([1.0, 1.0, 2.0, 2.0]))
        );
    }

    #[test]
    fn span_cmp_orders_by_area() {
        let small = loc([0.0, 0.0, 2.0, 2.0]);
        let large = loc([0.0, 0.0, 10.0, 10.0]);
        assert_eq!(small.span_cmp(&large), Ordering::Less);
    }

    #[test]
    fn the_box_rounds_outward_and_a_vertex_to_the_nearest_step() {
        let location = loc([0.1236, 2.0, 1.0, 1.0]).with_polygon(Polygon::new(vec![
            Point::new(0.0006, f64::NAN),
            Point::new(1e12, -1e12),
        ]));
        assert_eq!(location.bounding_box().min, Point::new(0.123, 2.0));
        assert_eq!(location.bounding_box().max, Point::new(1.124, 3.0));
        let polygon = location.polygon().unwrap();
        assert_eq!(polygon.vertices()[0], Point::new(0.001, 0.0));
        assert_eq!(polygon.vertices()[1], Point::new(MAX_PIXELS, -MAX_PIXELS));
    }

    /// An edge just past a pixel boundary still covers the pixel it reaches
    /// into, and an edge on the boundary does not reach past it.
    #[test]
    fn an_edge_by_a_pixel_boundary_keeps_its_pixel() {
        let dims = Dimensions::new(20, 20);
        let pixels = |min: Point<f64>, max: Point<f64>| {
            ImageLocation::new(BoundingBox::new(min, max))
                .bounding_box()
                .to_pixels(dims)
                .unwrap()
        };
        let past = pixels(Point::new(5.0, 5.0), Point::new(10.0004, 6.0));
        assert_eq!(past.max.x, 11);
        let short = pixels(Point::new(10.9996, 5.0), Point::new(12.0, 6.0));
        assert_eq!(short.min.x, 10);
        let on = pixels(Point::new(10.0, 5.0), Point::new(12.0, 6.0));
        assert_eq!((on.min.x, on.max.x), (10, 12));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_location_read_back_hashes_the_same() {
        let location = loc([0.1, 0.2, 333.333, 1e-3]).with_page(page(2));
        let json = serde_json::to_string(&location).unwrap();
        let back: ImageLocation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, location);
        assert_eq!(back.digest(), location.digest());
    }

    #[test]
    fn position_cmp_is_reading_order() {
        let top = loc([50.0, 0.0, 5.0, 5.0]);
        let bottom_left = loc([0.0, 100.0, 5.0, 5.0]);
        // Top row sorts before a lower row regardless of x.
        assert_eq!(top.position_cmp(&bottom_left), Ordering::Less);
    }
}

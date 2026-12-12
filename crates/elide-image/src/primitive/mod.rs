//! Image primitives: the 2-D geometry an image location is built from.
//!
//! A [`Point`] and the axis-aligned [`BoundingBox`] built from two of them,
//! generic over the coordinate scalar: `BoundingBox<f64>` is a fractional
//! geometric claim, `BoundingBox<u32>` the concrete pixels a crop or fill
//! addresses. Its normalized `0.0..=1.0` form is
//! [`UnitBoundingBox`] (owned by
//! `elide-core`; [`UnitBoundingBoxExt`] adds the pixel-space bridge here), its
//! rotated form a closed [`Polygon`], and [`Dimensions`] convert between
//! normalized and pixel space. These are the shapes; binding one to the modality
//! (as [`ImageLocation`]) is the modality's job.
//!
//! [`UnitBoundingBox`]: elide_core::primitive::UnitBoundingBox
//! [`ImageLocation`]: crate::modality::ImageLocation

mod bounding_box;
mod dimensions;
mod point;
mod polygon;
#[cfg(feature = "schema")]
mod schema;
mod unit_bounding_box;

pub use elide_core::primitive::Color;

pub use self::bounding_box::BoundingBox;
pub use self::dimensions::Dimensions;
pub use self::point::{Coordinate, Point};
pub use self::polygon::Polygon;
pub use self::unit_bounding_box::UnitBoundingBoxExt;

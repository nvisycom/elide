//! [`UnitBoundingBox`]: an axis-aligned box in normalized `0.0..=1.0`
//! coordinates.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use super::FixedScale;
use crate::audit::AuditHash;

/// An axis-aligned box in normalized `0.0..=1.0` coordinates, from the
/// top-left.
///
/// `(0, 0)` is the top-left corner of the medium and `(1, 1)` the bottom-right,
/// with `y` increasing downward.
///
/// It names a position *within* a rendered medium without knowing its pixel
/// size, so one value serves a viewer at any zoom: a highlight over a PDF page,
/// a region a vision-language model reports, a box on an image. The producer
/// divides device coordinates by the medium's dimensions; the consumer
/// multiplies back by whatever size it renders at.
///
/// Serialized as the flat `{ x, y, width, height }` a renderer wants (`x`/`y`
/// the top-left origin, both in fractions). Values are not clamped to
/// `0.0..=1.0`: the type carries the *intent* of unit-square coordinates, not
/// a hard invariant, and a box may legitimately sit slightly outside the
/// medium.
///
/// Stored in whole millionths of the medium, the steps an audit hash covers,
/// so a box verifies after a trip through any serialized form. A box made
/// from floats is rounded outward to whole steps, its origin down and its far
/// edges up, so it still covers everything the floats did; a non-finite value
/// reads as `0` or the farthest step on its side.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, AuditHash
)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "Repr", into = "Repr"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnitBoundingBox {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl UnitBoundingBox {
    /// A normalized box from a top-left origin `(x, y)` and a size, all in
    /// `0.0..=1.0` fractions.
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let left = FixedScale::MICROS.floor(x);
        let top = FixedScale::MICROS.floor(y);
        Self {
            x: narrow(left),
            y: narrow(top),
            width: narrow(FixedScale::MICROS.ceil(x + width).saturating_sub(left)),
            height: narrow(FixedScale::MICROS.ceil(y + height).saturating_sub(top)),
        }
    }

    /// Left edge, as a fraction of the medium width (top-left origin).
    #[must_use]
    pub const fn x(&self) -> f64 {
        FixedScale::MICROS.value(self.x as i64)
    }

    /// Top edge, as a fraction of the medium height (`y` increases downward).
    #[must_use]
    pub const fn y(&self) -> f64 {
        FixedScale::MICROS.value(self.y as i64)
    }

    /// Width, as a fraction of the medium width.
    #[must_use]
    pub const fn width(&self) -> f64 {
        FixedScale::MICROS.value(self.width as i64)
    }

    /// Height, as a fraction of the medium height.
    #[must_use]
    pub const fn height(&self) -> f64 {
        FixedScale::MICROS.value(self.height as i64)
    }

    /// The smallest box covering both `self` and `other` (their union), the
    /// operation that merges per-glyph boxes into one box per line.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self {
            x,
            y,
            width: narrow(right - i64::from(x)),
            height: narrow(bottom - i64::from(y)),
        }
    }

    /// Whether `other` lies wholly inside this box, edges included.
    #[must_use]
    pub fn contains(&self, other: &Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// The right edge, in millionths.
    fn right(&self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    /// The bottom edge, in millionths.
    fn bottom(&self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }
}

/// `micros` saturated into the `i32` range.
const fn narrow(micros: i64) -> i32 {
    if micros > i32::MAX as i64 {
        i32::MAX
    } else if micros < i32::MIN as i64 {
        i32::MIN
    } else {
        micros as i32
    }
}

/// The serialized form of a [`UnitBoundingBox`]: its fractions as numbers.
#[cfg(feature = "serde")]
#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct Repr {
    /// Left edge, as a fraction of the medium width (top-left origin).
    x: f64,
    /// Top edge, as a fraction of the medium height (`y` increases downward).
    y: f64,
    /// Width, as a fraction of the medium width.
    width: f64,
    /// Height, as a fraction of the medium height.
    height: f64,
}

#[cfg(feature = "serde")]
impl From<Repr> for UnitBoundingBox {
    fn from(repr: Repr) -> Self {
        Self::new(repr.x, repr.y, repr.width, repr.height)
    }
}

#[cfg(feature = "serde")]
impl From<UnitBoundingBox> for Repr {
    fn from(unit: UnitBoundingBox) -> Self {
        Self {
            x: unit.x(),
            y: unit.y(),
            width: unit.width(),
            height: unit.height(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditHash;

    #[test]
    fn union_covers_both_boxes() {
        let a = UnitBoundingBox::new(0.1, 0.2, 0.2, 0.1);
        let b = UnitBoundingBox::new(0.4, 0.2, 0.2, 0.1);
        let u = a.union(b);
        let close = |x: f64, y: f64| (x - y).abs() < 1e-9;
        assert!(close(u.x(), 0.1) && close(u.y(), 0.2), "origin: {u:?}");
        assert!(
            close(u.width(), 0.5) && close(u.height(), 0.1),
            "size: {u:?}"
        );
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serializes_as_flat_origin_size() {
        let unit = UnitBoundingBox::new(0.1, 0.2, 0.5, 0.25);
        let json = serde_json::to_value(unit).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({ "x": 0.1, "y": 0.2, "width": 0.5, "height": 0.25 })
        );
        let back: UnitBoundingBox = serde_json::from_value(json).expect("deserialize");
        assert_eq!(back, unit);
    }

    /// A box made from fractions between steps grows to the steps around it,
    /// so it covers all of the original.
    #[test]
    fn a_box_rounds_outward() {
        let unit = UnitBoundingBox::new(0.100_000_4, 0.2, 0.299_999_2, 0.1);
        assert_eq!((unit.x(), unit.y()), (0.1, 0.2));
        assert_eq!((unit.width(), unit.height()), (0.3, 0.1));
    }

    /// A box made from fractions of a page, as a PDF's text boxes are, reads
    /// back as itself, and so keeps its digest, even when each edge is read
    /// one unit in the last place off.
    #[test]
    fn a_box_read_back_one_unit_off_is_itself() {
        for (x, y, width, height) in [
            (72.0 / 612.0, 100.5 / 792.0, 133.37 / 612.0, 11.9 / 792.0),
            (0.1 + 0.2, 1.0 / 3.0, 2.0 / 7.0, 0.999_999_9 - 0.5),
        ] {
            let unit = UnitBoundingBox::new(x, y, width, height);
            for nudge in [f64::next_down, f64::next_up] {
                let back = UnitBoundingBox::new(
                    nudge(unit.x()),
                    nudge(unit.y()),
                    nudge(unit.width()),
                    nudge(unit.height()),
                );
                assert_eq!(back, unit);
                assert_eq!(back.digest(), unit.digest());
            }
        }
    }

    #[test]
    fn a_box_outside_the_medium_keeps_its_place() {
        let unit = UnitBoundingBox::new(-0.25, 0.9, 0.5, 0.2);
        assert_eq!((unit.x(), unit.y()), (-0.25, 0.9));
        assert_eq!((unit.width(), unit.height()), (0.5, 0.2));
    }

    #[test]
    fn containment_includes_shared_edges() {
        let outer = UnitBoundingBox::new(0.1, 0.1, 0.5, 0.5);
        assert!(outer.contains(&outer));
        assert!(outer.contains(&UnitBoundingBox::new(0.3, 0.3, 0.3, 0.3)));
        assert!(!outer.contains(&UnitBoundingBox::new(0.3, 0.3, 0.3, 0.31)));
    }
}

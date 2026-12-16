//! [`Edit`]: one rewrite of a message's raw bytes, and [`apply`], which writes
//! a set of them in one pass; and [`Traced`] bytes, which know where each
//! stretch copied into them came from, so a range of a rewritten message maps
//! back onto the message as it was.

use std::ops::Range;

use elide_core::{Error, Result};

/// One rewrite of a message: the raw range replaced, and its new bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Edit {
    /// The range replaced.
    pub(crate) range: Range<usize>,
    /// The bytes written there.
    pub(crate) bytes: Vec<u8>,
    /// Where the stretches of `bytes` copied from the message came from,
    /// each at its offset in `bytes`.
    origins: Vec<Origin>,
}

/// A stretch copied from the message as it was: `len` bytes at `at` read
/// from `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Origin {
    at: usize,
    from: usize,
    len: usize,
}

/// Bytes rewritten from a message, and where each stretch of them copied
/// from it came from, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Traced {
    /// The bytes.
    pub(crate) bytes: Vec<u8>,
    origins: Vec<Origin>,
}

impl Traced {
    /// The bytes, and the map from them onto the message they were
    /// rewritten from.
    pub(crate) fn into_parts(self) -> (Vec<u8>, SourceMap) {
        (self.bytes, SourceMap(self.origins))
    }

    fn push(&mut self, bytes: &[u8], from: Option<usize>) {
        let at = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        if let Some(from) = from {
            self.copied(Origin {
                at,
                from,
                len: bytes.len(),
            });
        }
    }

    /// Record `origin`, joined to the stretch before it when it runs on from
    /// it on both sides.
    fn copied(&mut self, origin: Origin) {
        if origin.len == 0 {
            return;
        }
        match self.origins.last_mut() {
            Some(last)
                if last.at + last.len == origin.at && last.from + last.len == origin.from =>
            {
                last.len += origin.len;
            }
            _ => self.origins.push(origin),
        }
    }
}

/// The map from a rewritten message's bytes onto the message as it was, and
/// back: a range maps when it lies in one stretch copied whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SourceMap(Vec<Origin>);

impl SourceMap {
    /// The bytes of the message as it was that `range` of the rewritten one
    /// was copied from, if it was copied whole from one stretch.
    pub(crate) fn source(&self, range: &Range<usize>) -> Option<Range<usize>> {
        self.translate(range, |origin| origin.at, |origin| origin.from)
    }

    /// The bytes of the rewritten message that `range` of the message as it
    /// was was copied to, if it was copied whole into one stretch.
    pub(crate) fn rewritten(&self, range: &Range<usize>) -> Option<Range<usize>> {
        self.translate(range, |origin| origin.from, |origin| origin.at)
    }

    fn translate(
        &self,
        range: &Range<usize>,
        from: fn(&Origin) -> usize,
        to: fn(&Origin) -> usize,
    ) -> Option<Range<usize>> {
        // A reversed range (a malformed mark) maps nowhere.
        if range.start > range.end {
            return None;
        }
        let origin = self.0.iter().find(|origin| {
            let start = from(origin);
            start <= range.start && range.end <= start + origin.len
        })?;
        let shift = |at: usize| at - from(origin) + to(origin);
        Some(shift(range.start)..shift(range.end))
    }
}

impl Edit {
    /// `bytes` written over `range`.
    pub(crate) fn new(range: Range<usize>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            range,
            bytes: bytes.into(),
            origins: Vec::new(),
        }
    }

    /// `traced`, bytes rewritten from the message itself, written over
    /// `range`, knowing where they came from.
    pub(crate) fn traced(range: Range<usize>, traced: Traced) -> Self {
        Self {
            range,
            bytes: traced.bytes,
            origins: traced.origins,
        }
    }

    /// `range` removed.
    pub(crate) fn remove(range: Range<usize>) -> Self {
        Self::new(range, Vec::new())
    }

    /// `bytes` inserted at `at`.
    pub(crate) fn insert(at: usize, bytes: impl Into<Vec<u8>>) -> Self {
        Self::new(at..at, bytes)
    }
}

/// `raw` with each of `edits` written over its range.
///
/// # Errors
///
/// [`Processing`](elide_core::ErrorKind::Processing) if a range runs past
/// `raw` or overlaps another: the edits were not disjoint spans of it.
pub(crate) fn apply(raw: &[u8], edits: Vec<Edit>) -> Result<Vec<u8>> {
    apply_traced(raw, edits).map(|traced| traced.bytes)
}

/// `raw` with each of `edits` written over its range, as [`apply`] writes
/// it, knowing where each stretch of it came from.
///
/// # Errors
///
/// As [`apply`].
pub(crate) fn apply_traced(raw: &[u8], edits: Vec<Edit>) -> Result<Traced> {
    rewrite_from(raw, 0, edits)
}

/// `raw`, which starts at `base` of the message, with `edits` written over
/// it, and where each stretch of it came from.
fn rewrite_from(raw: &[u8], base: usize, mut edits: Vec<Edit>) -> Result<Traced> {
    // An insertion sorts before a rewrite starting where it does.
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let mut out = Traced {
        bytes: Vec::with_capacity(raw.len()),
        origins: Vec::new(),
    };
    let mut copied = 0;
    for Edit {
        range,
        bytes,
        origins,
    } in edits
    {
        if range.start < copied || range.end > raw.len() || range.start > range.end {
            return Err(Error::processing(format!(
                "edit {}..{} is outside the message or overlaps another ({} bytes)",
                range.start,
                range.end,
                raw.len()
            )));
        }
        out.push(&raw[copied..range.start], Some(base + copied));
        let at = out.bytes.len();
        out.push(&bytes, None);
        for origin in origins {
            out.copied(Origin {
                at: at + origin.at,
                ..origin
            });
        }
        copied = range.end;
    }
    out.push(&raw[copied..], Some(base + copied));
    Ok(out)
}

/// The stretch `range` of `raw` with each of `edits`, all within it, written
/// over its range, knowing where each stretch of it came from in `raw`.
///
/// # Errors
///
/// As [`apply`], and [`Processing`](elide_core::ErrorKind::Processing) if an
/// edit lies outside `range`.
pub(crate) fn apply_within(
    raw: &[u8],
    range: Range<usize>,
    edits: impl IntoIterator<Item = Edit>,
) -> Result<Traced> {
    let edits = edits
        .into_iter()
        .map(|edit| {
            if !covers(&range, &edit.range) {
                return Err(Error::processing(format!(
                    "edit {}..{} lies outside {}..{}",
                    edit.range.start, edit.range.end, range.start, range.end
                )));
            }
            let shift = |at: usize| at - range.start;
            Ok(Edit {
                range: shift(edit.range.start)..shift(edit.range.end),
                ..edit
            })
        })
        .collect::<Result<_>>()?;
    let base = range.start;
    rewrite_from(&raw[range], base, edits)
}

/// Whether `outer` holds all of `inner`.
pub(crate) fn covers(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_apply_in_order() {
        let out = apply(
            b"hello world",
            vec![
                Edit::new(6..11, "there"),
                Edit::remove(0..1),
                Edit::insert(1, "J"),
            ],
        )
        .unwrap();
        assert_eq!(out, b"Jello there");
    }

    #[test]
    fn traced_bytes_map_back_onto_where_they_came_from() {
        let raw = b"aaXXbbYYcc";
        // `cc` moved before `bb`, and `XX` and `YY` taken out.
        let moved = apply_within(raw, 8..10, Vec::new()).unwrap();
        let out = apply_traced(
            raw,
            vec![
                Edit::remove(2..4),
                Edit::traced(4..4, moved),
                Edit::remove(6..10),
            ],
        )
        .unwrap();
        let (bytes, map) = out.into_parts();
        assert_eq!(bytes, b"aaccbb");
        assert_eq!(map.source(&(0..2)), Some(0..2));
        assert_eq!(map.source(&(2..4)), Some(8..10));
        assert_eq!(map.source(&(4..6)), Some(4..6));
        // A range across two stretches maps nowhere.
        assert_eq!(map.source(&(1..3)), None);
        assert_eq!(map.rewritten(&(8..10)), Some(2..4));
        assert_eq!(map.rewritten(&(2..4)), None);
        // A reversed range maps nowhere.
        #[allow(clippy::reversed_empty_ranges)]
        let reversed = 9..8;
        assert_eq!(map.rewritten(&reversed), None);
    }

    #[test]
    fn overlapping_edits_fail() {
        assert!(apply(b"abcdef", vec![Edit::remove(0..3), Edit::remove(2..4)]).is_err());
        assert!(apply(b"abc", vec![Edit::remove(2..9)]).is_err());
    }
}

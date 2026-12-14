//! [`splice`]: writing redacted items back into the source they were read from.

use std::ops::Range;

use elide_core::{Error, Result};

use super::{OffsetMap, OffsetRun};

/// One rewrite of a source: the raw range replaced, and its new raw text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Splice {
    /// The source range replaced.
    pub raw: Range<usize>,
    /// The raw text written there.
    pub text: String,
}

impl Splice {
    /// `text` written over `raw`.
    pub fn new(raw: Range<usize>, text: impl Into<String>) -> Self {
        Self {
            raw,
            text: text.into(),
        }
    }
}

/// `source` with each of `splices` written over its range, in one pass.
///
/// # Errors
///
/// [`Processing`] if a range runs past the source, splits a character, or
/// overlaps another: the items it came from were not disjoint spans of this
/// source.
///
/// [`Processing`]: elide_core::ErrorKind::Processing
pub fn splice(source: &str, splices: Vec<Splice>) -> Result<String> {
    splice_mapped(source, splices).map(|(out, _)| out)
}

/// [`splice`], and the map from the spliced text back onto `source`.
///
/// The map takes each stretch copied one-for-one onto where it was, and what
/// each splice wrote atomically onto all it replaced.
///
/// # Errors
///
/// As [`splice`].
pub fn splice_mapped(source: &str, mut splices: Vec<Splice>) -> Result<(String, OffsetMap)> {
    splices.sort_by_key(|splice| splice.raw.start);
    let mut spliced = Spliced {
        out: String::with_capacity(source.len()),
        runs: Vec::with_capacity(2 * splices.len() + 1),
    };
    // The source offset copied up to.
    let mut copied = 0;
    for Splice { raw, text } in splices {
        if source.get(copied..raw.start).is_none() || source.get(raw.clone()).is_none() {
            return Err(Error::processing(format!(
                "splice {}..{} is outside the source, splits a character, or overlaps \
                 another (source {} bytes)",
                raw.start,
                raw.end,
                source.len()
            )));
        }
        spliced.copy(source, copied..raw.start);
        copied = raw.end;
        spliced.write(&text, raw);
    }
    spliced.copy(source, copied..source.len());
    Ok((spliced.out, OffsetMap::new(spliced.runs)))
}

/// A spliced text being written, and where each stretch of it came from.
struct Spliced {
    out: String,
    runs: Vec<OffsetRun>,
}

impl Spliced {
    /// Copy the stretch `raw` of `source`, one-for-one.
    fn copy(&mut self, source: &str, raw: Range<usize>) {
        if !raw.is_empty() {
            let at = self.out.len();
            self.out.push_str(&source[raw.clone()]);
            self.runs.push(OffsetRun::identity(at..self.out.len(), raw));
        }
    }

    /// Write `text` in place of the stretch `raw`, atomically onto all of it.
    fn write(&mut self, text: &str, raw: Range<usize>) {
        let at = self.out.len();
        self.out.push_str(text);
        self.runs.push(OffsetRun::entity(at..self.out.len(), raw));
    }
}

#[cfg(test)]
mod tests {
    use elide_core::ErrorKind;

    use super::*;

    #[test]
    fn splices_apply_in_any_order() {
        let splices = vec![Splice::new(8..11, "[B]"), Splice::new(0..5, "[A]")];
        assert_eq!(splice("Alice & Bob!", splices).unwrap(), "[A] & [B]!");
        assert_eq!(splice("as is", Vec::new()).unwrap(), "as is");
    }

    #[test]
    fn an_insertion_and_a_removal_splice() {
        let splices = vec![Splice::new(0..0, ">"), Splice::new(3..5, "")];
        assert_eq!(splice("abcde", splices).unwrap(), ">abc");
    }

    #[test]
    fn a_bad_range_is_refused() {
        for splices in [
            vec![Splice::new(3..9, "x")],
            vec![Splice::new(1..2, "x")],
            vec![Splice::new(0..3, "x"), Splice::new(2..4, "y")],
        ] {
            let err = splice("éabc", splices).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Processing);
        }
    }

    #[test]
    fn a_spliced_text_maps_back_onto_its_source() {
        let splices = vec![Splice::new(8..11, "[B]"), Splice::new(0..5, "")];
        let (out, map) = splice_mapped("Alice & Bob!", splices).unwrap();
        assert_eq!(out, " & [B]!");
        assert_eq!(map.raw_ranges(0..3), vec![5..8]);
        assert_eq!(map.raw_ranges(3..6), vec![8..11]);
        assert_eq!(map.decoded_ranges(11..12), vec![6..7]);
    }

    /// Many splices build the output in one pass.
    #[test]
    fn many_splices_are_linear() {
        let source = r#""Alice","#.repeat(100_000);
        let splices = (0..100_000)
            .map(|i| Splice::new(8 * i + 1..8 * i + 6, "X"))
            .collect();
        assert_eq!(splice(&source, splices).unwrap(), r#""X","#.repeat(100_000));
    }
}

//! The header stream: the fields a reader shows, read as items.
//!
//! Each header field a reader shows (and each metadata field the policy keeps)
//! surfaces its display names, addresses, comments, text, and filenames as
//! items, each mapped onto its raw bytes; a changed one is written back over
//! only what changed.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::iter;
use std::ops::Range;

use elide_codec::extract::{ExtractedItem, ItemEdit, OffsetMap, Rewrite, SourceAddresser};
use elide_core::modality::text::SourceRef;
use elide_core::{Error, Result};

use crate::edit::{self, Edit, SourceMap};
use crate::encoding::{self, LineEnding};
use crate::header::{self, Item, Params, Slot, is_token};
use crate::message::{FieldRole, Outline, Shape};

pub(super) type HeaderItem = ExtractedItem<HeaderSpan>;

/// Where a header item was read from, and how a new value is written back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeaderSpan {
    /// The item as read: what it is, its text's pieces, its raw bytes.
    item: Item,
    /// The map from its text back onto the raw bytes.
    offsets: OffsetMap,
    /// Its text as read.
    read: String,
}

impl HeaderSpan {
    /// The edits that write `value` back over this item, none while it is as
    /// read.
    ///
    /// Only the stretch that changed is rewritten when it can be written as
    /// it is where it lands (a name's words, a quoted string's inside, a
    /// subject's text), lies within one stretch of the item, stands beside
    /// no encoded word, and forms no encoded word, nor a percent escape, with
    /// the bytes around it; else, or when `whole_at` gives the column it
    /// starts at, the item is written again whole, a name as a quoted string
    /// or encoded words. An address a redaction left unreadable is written as
    /// the stand-in its value derives.
    ///
    /// # Errors
    ///
    /// [`Redaction`](elide_core::ErrorKind::Redaction) if it is a parameter
    /// no form left to it fits `value` in.
    fn edits(
        &self,
        bytes: &[u8],
        value: &str,
        whole_at: Option<usize>,
        le: LineEnding,
    ) -> Result<Vec<Edit>> {
        if value == self.read {
            return Ok(Vec::new());
        }
        // An address, or an identifier written as one, stays one: a value no
        // longer one is written as the stand-in it derives.
        let valid = match self.item.slot {
            Slot::Address => encoding::is_address(value),
            Slot::Identifier => encoding::is_message_id(value),
            _ => true,
        };
        if !valid {
            let stand_in = encoding::stand_in(value);
            return Ok(vec![Edit::new(self.item.extent.clone(), stand_in)]);
        }
        if whole_at.is_none()
            && !encoding::holds_encoded_word(value)
            && let Some(Rewrite { raw, text }) = self.offsets.rewrite(&self.read, value)
            && self.item.holds(&raw)
            && !self.item.decoded.escapes_across(&raw)
            && !self.item.decoded.borders_word(&raw)
            && let Some(text) = self.item.fit(&raw, text)
            && fits_line(bytes, &raw, &text)
        {
            return Ok(vec![Edit::new(raw, text)]);
        }
        let column = whole_at.unwrap_or_else(|| header::column(bytes, self.item.extent.start));
        self.item.rewritten(column, value, le)
    }
}

/// Whether `text` written over the bytes `range` of the message `raw` leaves
/// their line within the [`HEADER_LINE`](encoding::HEADER_LINE) characters
/// a header line may hold.
fn fits_line(raw: &[u8], range: &Range<usize>, text: &str) -> bool {
    line_of(raw, range).len() - range.len() + text.len() <= encoding::HEADER_LINE
}

/// The line(s) of the message `raw` the bytes `range` are on, without the
/// line break ending them.
fn line_of(raw: &[u8], range: &Range<usize>) -> Range<usize> {
    let start = range.start - header::column(raw, range.start);
    let end = raw[range.end..]
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .map_or(raw.len(), |at| range.end + at);
    start..end
}

/// Maps a header item's text to and from the raw bytes of the message as it
/// was given, which the items address as sanitized.
#[derive(Debug, Default)]
pub(super) struct HeaderAddresser {
    /// The map from the sanitized message onto the one given; `None` when
    /// they are the same bytes.
    source: Option<SourceMap>,
}

impl HeaderAddresser {
    /// The addresser of a message sanitized as `source` maps back.
    pub(super) fn new(source: SourceMap) -> Self {
        Self {
            source: Some(source),
        }
    }

    /// The bytes of the message given that the sanitized `range` came from.
    fn given(&self, range: Range<usize>) -> Option<Range<usize>> {
        match &self.source {
            Some(source) => source.source(&range),
            None => Some(range),
        }
    }

    /// The bytes of the sanitized message that `range` of the one given
    /// became.
    fn sanitized(&self, range: Range<usize>) -> Option<Range<usize>> {
        match &self.source {
            Some(source) => source.rewritten(&range),
            None => Some(range),
        }
    }
}

impl SourceAddresser<HeaderSpan> for HeaderAddresser {
    /// In the message as given; none when a range of it was moved there
    /// from apart.
    fn source_span(&self, item: &HeaderItem, local: Range<usize>) -> Vec<SourceRef> {
        item.address
            .offsets
            .raw_ranges(local)
            .into_iter()
            .map(|range| self.given(range).map(SourceRef::new))
            .collect::<Option<_>>()
            .unwrap_or_default()
    }

    /// Every reference, to the message as given, must address one item, or
    /// none resolves.
    fn locate_source(&self, items: &[HeaderItem], source: &[SourceRef]) -> Vec<ItemEdit> {
        let Some(source) = source
            .iter()
            .map(|reference| {
                let range = self.sanitized(reference.range.clone())?;
                Some(SourceRef {
                    range,
                    ..reference.clone()
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Vec::new();
        };
        source
            .iter()
            .map(|reference| locate(items, reference, &source))
            .collect::<Option<_>>()
            .unwrap_or_default()
    }
}

/// The edit `reference`, one of `source`, addresses: the part of the
/// innermost item holding it that its raw bytes read as, when they read as
/// exactly that. A character split between a parameter's sections maps onto
/// the bytes of each: a reference to those of one is read with it when
/// `source` holds the others too, and is no part of the text alone.
fn locate(items: &[HeaderItem], reference: &SourceRef, source: &[SourceRef]) -> Option<ItemEdit> {
    let raw = &reference.range;
    if reference.part.is_some() || raw.is_empty() {
        return None;
    }
    let item = items
        .iter()
        .rposition(|item| item.address.item.reaches(raw))?;
    let offsets = &items[item].address.offsets;
    let local = hull(&offsets.decoded_ranges(raw.clone()))?;
    let mapped = offsets.raw_ranges(local.clone());
    let exact = hull(&mapped)? == *raw;
    let covered = || {
        mapped.contains(raw)
            && mapped.iter().all(|fragment| {
                source.iter().any(|other| {
                    other.part.is_none()
                        && other.range.start <= fragment.start
                        && fragment.end <= other.range.end
                })
            })
    };
    (exact || covered()).then_some(ItemEdit { item, local })
}

/// The range from the least start of `ranges` to the greatest end, in
/// whatever order they come.
fn hull(ranges: &[Range<usize>]) -> Option<Range<usize>> {
    let start = ranges.iter().map(|range| range.start).min()?;
    let end = ranges.iter().map(|range| range.end).max()?;
    Some(start..end)
}

/// The comment items of a set of header items, by where they start in the
/// raw bytes.
struct Comments<'a>(Vec<&'a HeaderItem>);

impl<'a> Comments<'a> {
    /// The comments of `items`.
    fn of(items: &'a [HeaderItem]) -> Self {
        let mut comments: Vec<&HeaderItem> = items
            .iter()
            .filter(|item| item.address.item.slot == Slot::Comment)
            .collect();
        comments.sort_by_key(|comment| comment.address.item.extent.start);
        Self(comments)
    }

    /// Those within the raw bytes `range`, in source order.
    fn within(&self, range: &Range<usize>) -> impl Iterator<Item = &'a HeaderItem> {
        let first = self
            .0
            .partition_point(|comment| comment.address.item.extent.start < range.start);
        let end = range.end;
        self.0[first..]
            .iter()
            .copied()
            .take_while(move |comment| comment.address.item.extent.start < end)
            .filter(move |comment| comment.address.item.extent.end <= end)
    }
}

/// One field read for detection.
#[derive(Debug)]
pub(super) struct HeaderField {
    /// Its whole line(s).
    pub(super) range: Range<usize>,
    /// Where its value's parameters are written.
    pub(super) params: Params,
}

/// The fields of a message read for detection.
#[derive(Debug)]
pub(super) struct Headers {
    /// The fields, in message order.
    fields: Vec<HeaderField>,
}

impl Headers {
    /// The fields of every part of `outline`, a message `raw`, that a reader
    /// shows, the policy kept as metadata, or a reader needs as structure
    /// (whose comments are read), the sanitizer having taken out the rest,
    /// and their items in source order.
    pub(super) fn read(raw: &[u8], outline: &Outline) -> (Self, Vec<HeaderItem>) {
        let mut fields = Vec::new();
        let mut items = Vec::new();
        for field in outline.nodes().flat_map(|node| &node.fields) {
            let (metadata, shape) = match field.role {
                FieldRole::Content(shape) => (None, Some(shape)),
                FieldRole::Structure => (None, None),
                FieldRole::Metadata { kind, label, shape } => {
                    (Some((kind, label.to_ref())), Some(shape))
                }
                FieldRole::Hidden(_) => continue,
            };
            let value = field.value.clone();
            let (read, params) = match shape {
                Some(Shape::Mime) => {
                    let mime = header::mime(raw, value);
                    (mime.items, mime.params)
                }
                shape => {
                    let read = match shape {
                        Some(Shape::Addresses) => header::addresses(raw, value.clone()),
                        Some(Shape::Identifier) => header::identifiers(raw, value.clone()),
                        Some(Shape::Text) => header::unstructured(raw, value.clone())
                            .into_iter()
                            .collect(),
                        _ => header::structural(raw, value.clone()),
                    };
                    (read, Params::none(value.end))
                }
            };
            items.extend(read.into_iter().map(|item| {
                let value = item.decoded.text.clone();
                let address = HeaderSpan {
                    offsets: item.decoded.offsets(),
                    read: value.clone(),
                    item,
                };
                let mut item = HeaderItem::new(address, value);
                if let Some((kind, label)) = &metadata {
                    item.kind = Some(*kind);
                    item.label = Some(label.clone());
                }
                item
            }));
            fields.push(HeaderField {
                range: field.range.clone(),
                params,
            });
        }
        (Self { fields }, items)
    }

    /// Each field's line(s) and its index, to find many by.
    pub(super) fn positions(&self) -> HashMap<Range<usize>, usize> {
        self.fields
            .iter()
            .enumerate()
            .map(|(index, field)| (field.range.clone(), index))
            .collect()
    }

    pub(super) fn at(&self, index: usize) -> &HeaderField {
        &self.fields[index]
    }

    /// The edit that sets the `charset` of the MIME field `index` to
    /// `charset`: its value written over, or the parameter added.
    pub(super) fn with_charset(&self, index: usize, charset: &str) -> Edit {
        let field = &self.fields[index];
        let value = charset_value(charset);
        match &field.params.charset {
            Some(range) => Edit::new(range.clone(), value),
            None => Edit::insert(field.params.end, format!("; charset={value}")),
        }
    }
}

/// `charset` as a parameter value: a token as it is, else quoted, with no
/// quote, backslash, or control character (a line break would end the
/// field) left in it.
pub(super) fn charset_value(charset: &str) -> String {
    if charset.chars().all(is_token) {
        charset.to_owned()
    } else {
        let quoted: String = charset
            .chars()
            .filter(|&c| c != '"' && c != '\\' && !c.is_control())
            .collect();
        format!("\"{quoted}\"")
    }
}

/// The edits that write each of `items` of the message `raw` a redaction
/// changed back, each as [`item_edits`] writes it.
///
/// A line the edits leave longer than a header line may be is folded. One
/// with nowhere to fold, edited in place, has its items written again whole,
/// each from the column those before it leave the line at, a name, a comment,
/// or text in encoded words folded to fit.
///
/// # Errors
///
/// [`Redaction`](elide_core::ErrorKind::Redaction) if a line still cannot be
/// folded within a header line.
pub(super) fn edits(raw: &[u8], items: &[HeaderItem], le: LineEnding) -> Result<Vec<Edit>> {
    // Indexed once, and only when a name or an address changed.
    let mut comments: Option<Comments<'_>> = None;
    let mut written: Vec<Vec<Edit>> = items
        .iter()
        .map(|item| item_edits(raw, items, &mut comments, item, None, le))
        .collect::<Result<_>>()?;
    let edits = drop_nested(written.concat());
    let crowded: Vec<Range<usize>> = lines(raw, &edits)
        .filter(|(line, at)| folds_within(raw, line.clone(), &edits[at.clone()]).is_none())
        .map(|(line, _)| line)
        .collect();
    if crowded.is_empty() {
        return folded(raw, edits, le);
    }
    let mut order: Vec<usize> = (0..items.len())
        .filter(|&i| {
            written[i]
                .iter()
                .any(|edit| crowded.iter().any(|line| edit::covers(line, &edit.range)))
        })
        .collect();
    order.sort_by_key(|&i| items[i].address.item.extent.start);
    let mut whole: Vec<Edit> = Vec::new();
    for i in order {
        let extent = &items[i].address.item.extent;
        // One inside an item written again whole goes with it.
        if whole.iter().any(|edit| edit::covers(&edit.range, extent)) {
            written[i].clear();
            continue;
        }
        let line = crowded
            .iter()
            .find(|line| line.contains(&extent.start))
            .map_or(extent.start, |line| line.start);
        let column = column_at(raw, line, extent.start, &whole);
        written[i] = item_edits(raw, items, &mut comments, &items[i], Some(column), le)?;
        whole.extend(written[i].iter().cloned());
    }
    folded(raw, drop_nested(written.concat()), le)
}

/// The edits that write `item`, one of `items` of the message `raw`, back
/// as a redaction changed it, written again whole from `whole_at` if given.
///
/// A name, an address, or a parameter written again whole is followed by
/// the comments within it its text does not hold, blank ones too, each as
/// written unless a redaction changed it, and one whose change in place
/// would cover a comment is written again whole.
///
/// # Errors
///
/// [`Redaction`](elide_core::ErrorKind::Redaction) if it is a parameter no
/// form left to it fits its value in.
fn item_edits<'a>(
    raw: &[u8],
    items: &'a [HeaderItem],
    comments: &mut Option<Comments<'a>>,
    item: &HeaderItem,
    whole_at: Option<usize>,
    le: LineEnding,
) -> Result<Vec<Edit>> {
    let read = &item.address.item;
    let mut written = item.address.edits(raw, &item.value, whole_at, le)?;
    if written.is_empty()
        || !(matches!(read.slot, Slot::Name | Slot::Param) || read.slot.is_address())
    {
        return Ok(written);
    }
    let comments = comments.get_or_insert_with(|| Comments::of(items));
    let apart = comments_apart(raw, read);
    let start = whole_at.unwrap_or_else(|| header::column(raw, read.extent.start));
    let whole = written
        .first()
        .is_some_and(|edit| edit.range == read.extent);
    let covers_comment = |edit: &Edit| {
        apart
            .iter()
            .any(|(comment, _)| comment.start < edit.range.end && edit.range.start < comment.end)
    };
    if !whole && written.iter().any(covers_comment) {
        written = read.rewritten(start, &item.value, le)?;
    }
    if let Some(edit) = written.first_mut()
        && edit.range == read.extent
    {
        for (comment, inside) in apart {
            let changed = comments
                .within(&comment)
                .find(|comment| comment.address.item.extent == inside)
                .filter(|comment| comment.value != comment.address.read);
            edit.bytes.extend_from_slice(b" (");
            match changed {
                Some(comment) => {
                    let column = advanced(start, &edit.bytes);
                    let text = encoding::comment(&comment.value, column, le);
                    edit.bytes.extend_from_slice(text.as_bytes());
                }
                None => edit.bytes.extend_from_slice(&raw[inside]),
            }
            edit.bytes.push(b')');
        }
    }
    Ok(written)
}

/// The column a line at `column` reaches once `bytes` are written on.
fn advanced(column: usize, bytes: &[u8]) -> usize {
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(newline) => bytes.len() - newline - 1,
        None => column + bytes.len(),
    }
}

/// The column the byte `at` of the message `raw` lands at, the line from
/// `line` written with those of `edits` before it.
fn column_at(raw: &[u8], line: usize, at: usize, edits: &[Edit]) -> usize {
    let mut before: Vec<&Edit> = edits
        .iter()
        .filter(|edit| line <= edit.range.start && edit.range.end <= at)
        .collect();
    before.sort_by_key(|edit| edit.range.start);
    let (mut column, mut from) = (0, line);
    for edit in before {
        column = advanced(column, &raw[from..edit.range.start]);
        column = advanced(column, &edit.bytes);
        from = edit.range.end;
    }
    advanced(column, &raw[from..at])
}

/// The comments within the stretches of `read`, an item of the message
/// `raw`, it does not hold, blank ones too: all of each and its inside. One
/// it holds is read as part of it, as the header's reader reads it.
fn comments_apart(raw: &[u8], read: &Item) -> Vec<(Range<usize>, Range<usize>)> {
    let held = read.holds_comments();
    read.stretches()
        .flat_map(|stretch| header::comments_within(raw, stretch.clone(), read.slot))
        .filter(|(_, inside)| !held(inside))
        .collect()
}

/// `edits` to the header lines of the message `raw`, apart, with a fold
/// added on each line they would leave longer than a header line may be,
/// though each fits it alone: a line break before a space or tab they leave
/// as written, which a reader unfolds away.
///
/// # Errors
///
/// [`Redaction`](elide_core::ErrorKind::Redaction) if no fold keeps a line
/// within a header line.
pub(super) fn folded(raw: &[u8], mut edits: Vec<Edit>, le: LineEnding) -> Result<Vec<Edit>> {
    // Fields inserted at one place keep their order.
    edits.sort_by_key(|edit| (edit.range.start, Reverse(edit.range.end)));
    let mut folds = Vec::new();
    for (line, at) in lines(raw, &edits) {
        let Some(within) = folds_within(raw, line, &edits[at]) else {
            return Err(Error::redaction(
                "a redaction would write a header line longer than a line may be, with nowhere \
                 to fold it",
            ));
        };
        folds.extend(within.into_iter().map(|at| Edit::insert(at, le.as_str())));
    }
    edits.extend(folds);
    Ok(edits)
}

/// The line(s) of the message `raw` each run of the sorted `edits` is on,
/// with the run's indices: the edits on one line, or on lines one of them
/// joins.
fn lines<'e>(
    raw: &'e [u8],
    edits: &'e [Edit],
) -> impl Iterator<Item = (Range<usize>, Range<usize>)> + 'e {
    let mut first = 0;
    iter::from_fn(move || {
        let edit = edits.get(first)?;
        let mut line = line_of(raw, &edit.range);
        let mut end = first + 1;
        while let Some(edit) = edits.get(end).filter(|edit| edit.range.start <= line.end) {
            line.end = line.end.max(line_of(raw, &edit.range).end);
            end += 1;
        }
        let run = first..end;
        first = end;
        Some((line, run))
    })
}

/// Where the line(s) `line` of the message `raw`, with `edits` written
/// over them, are folded to keep each within a header line: before the
/// first space or tab of a run they leave as written, as late as each line
/// allows, and none before the field's colon; `None` if a line cannot be
/// kept within one.
fn folds_within(raw: &[u8], line: Range<usize>, edits: &[Edit]) -> Option<Vec<usize>> {
    let space = |b: u8| matches!(b, b' ' | b'\t');
    let open = if space(raw[line.start]) {
        line.start + 1
    } else {
        raw[line.clone()]
            .iter()
            .position(|&b| b == b':')
            .map_or(line.end, |colon| line.start + colon + 1)
    };
    // The line as written, each byte with where it is in `raw` when it is
    // left as it was. A fold goes nowhere an edit starts or ends, where the
    // two would land in no order.
    let mut written: Vec<(u8, Option<usize>)> = Vec::new();
    let mut at = line.start;
    for edit in edits.iter().map(Some).chain([None]) {
        let until = edit.map_or(line.end, |edit| edit.range.start);
        let first = at;
        written.extend((at..until).map(|i| {
            let foldable = i != first || first == line.start;
            (raw[i], foldable.then_some(i))
        }));
        if let Some(edit) = edit {
            written.extend(edit.bytes.iter().map(|&byte| (byte, None)));
            at = at.max(edit.range.end);
        }
    }
    let mut folds = Vec::new();
    // The column the line has reached, and the last place it may fold since
    // its last line break, with the column there.
    let mut column = 0;
    let mut fold: Option<(usize, usize)> = None;
    for (byte, at) in written {
        if byte == b'\n' || byte == b'\r' {
            column = 0;
            fold = None;
            continue;
        }
        // Before a space that ends neither a run of them nor a quoted pair.
        if let Some(at) = at
            .filter(|&at| at >= open && space(byte) && !space(raw[at - 1]) && raw[at - 1] != b'\\')
        {
            fold = Some((at, column));
        }
        column += 1;
        if column > encoding::HEADER_LINE {
            let (at, before) = fold.take()?;
            folds.push(at);
            column -= before;
        }
    }
    Some(folds)
}

/// `edits` without those inside another's range, which the outer one writes
/// again whole.
fn drop_nested(mut edits: Vec<Edit>) -> Vec<Edit> {
    edits.sort_by_key(|edit| (edit.range.start, Reverse(edit.range.end)));
    let mut kept: Vec<Edit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if !kept
            .last()
            .is_some_and(|outer| edit::covers(&outer.range, &edit.range))
        {
            kept.push(edit);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use elide_core::ErrorKind;
    use elide_core::content::ContentKind;

    use super::*;

    /// The header items of `raw`, and `raw` with `values` written over them
    /// in order (`None` leaves one as read).
    fn written(raw: &str, values: &[Option<&str>]) -> (Vec<String>, String) {
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, mut items) = Headers::read(raw.as_bytes(), &outline);
        let read = items.iter().map(|item| item.value.clone()).collect();
        for (item, value) in items.iter_mut().zip(values) {
            if let Some(value) = value {
                item.value = (*value).to_owned();
            }
        }
        let edits = edits(raw.as_bytes(), &items, LineEnding::Crlf).unwrap();
        let out = edit::apply(raw.as_bytes(), edits).unwrap();
        (read, String::from_utf8(out).unwrap())
    }

    #[test]
    fn names_addresses_text_and_filenames_are_items() {
        let (read, _) = written(
            "From: \"Jane Doe\" <jane@example.com>\r\n\
To: Team: bob@example.com;\r\n\
Subject: Hello\r\n\
Content-Type: application/pdf; name=\"cv.pdf\"\r\n\
\r\n\
x",
            &[],
        );
        assert_eq!(
            read,
            [
                "Jane Doe",
                "jane@example.com",
                "Team",
                "bob@example.com",
                "Hello",
                "cv.pdf"
            ]
        );
    }

    #[test]
    fn an_unchanged_message_is_written_as_read() {
        let raw = "Subject: Hello\r\nTo: =?UTF-8?B?Sm9zw6k=?= <j@x.org>\r\n\r\nx";
        assert_eq!(written(raw, &[]).1, raw);
    }

    #[test]
    fn only_what_changed_is_written() {
        let (_, out) = written(
            "Subject: Call Jane Doe today\r\n\r\nx",
            &[Some("Call [PERSON_NAME] today")],
        );
        assert_eq!(out, "Subject: Call [PERSON_NAME] today\r\n\r\nx");
        let (_, out) = written(
            "To: \"Jane Doe\" <jane@example.com>,\r\n bob@example.com\r\n\r\nx",
            &[Some("[PERSON_NAME]")],
        );
        assert_eq!(
            out,
            "To: \"[PERSON_NAME]\" <jane@example.com>,\r\n bob@example.com\r\n\r\nx"
        );
    }

    #[test]
    fn a_change_over_a_fold_keeps_the_line_folded() {
        let raw = "Subject: Hello\r\n Jane\r\nTo: a@b.org\r\n\r\nx";
        let (_, out) = written(raw, &[Some("Hello [NAME]")]);
        assert_eq!(out, "Subject: Hello\r\n [NAME]\r\nTo: a@b.org\r\n\r\nx");
        let (_, out) = written(raw, &[Some("Hello")]);
        assert_eq!(out, "Subject: Hello\r\nTo: a@b.org\r\n\r\nx");
        let (_, out) = written(raw, &[Some("HelloJane")]);
        assert_eq!(out, "Subject: HelloJane\r\nTo: a@b.org\r\n\r\nx");
    }

    #[test]
    fn a_change_beside_an_encoded_word_writes_the_value_again() {
        for (raw, value) in [
            ("Subject: =?UTF-8?Q?Jane?= Doe\r\n\r\nx", "JaneDoe"),
            (
                "Subject: =?UTF-8?Q?Jane?= x =?UTF-8?Q?Doe?=\r\n\r\nx",
                "Jane Doe",
            ),
        ] {
            let (_, out) = written(raw, &[Some(value)]);
            assert_eq!(written(&out, &[]).0, [value], "{out}");
        }
        // Apart from one, the change stays where it is.
        let (_, out) = written(
            "Subject: =?UTF-8?Q?Hi?= Jane Doe\r\n\r\nx",
            &[Some("Hi Jane [NAME]")],
        );
        assert_eq!(out, "Subject: =?UTF-8?Q?Hi?= Jane [NAME]\r\n\r\nx");
    }

    #[test]
    fn a_change_over_a_nested_comment_writes_the_comment_again() {
        let raw = "To: a@b.org (a(b)c)\r\n\r\nx";
        let (read, out) = written(raw, &[None, Some("x)c")]);
        assert_eq!(read, ["a@b.org", "a(b)c"]);
        assert_eq!(written(&out, &[]).0, ["a@b.org", "x)c"], "{out}");
        // Within the nested one, it stays where it is.
        let (_, out) = written(raw, &[None, Some("a(X)c")]);
        assert_eq!(out, "To: a@b.org (a(X)c)\r\n\r\nx");
    }

    #[test]
    fn a_quoted_filename_reads_an_encoded_word_holding_a_parenthesis() {
        let (read, _) = written(
            "Content-Type: application/pdf; name=\"=?ISO-2022-JP?Q?=1B$B;3=1B(B?=\"\r\n\r\nx",
            &[],
        );
        assert_eq!(read, ["山"]);
    }

    #[test]
    fn a_backslash_ending_an_open_quote_keeps_the_line_break() {
        let raw = "Content-Disposition: attachment; filename=\"a\\\nSubject: x\n\nb";
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, mut items) = Headers::read(raw.as_bytes(), &outline);
        let item = items
            .iter_mut()
            .find(|item| item.value.starts_with('a'))
            .unwrap();
        item.value = "Zoë.pdf".to_owned();
        let out = edit::apply(
            raw.as_bytes(),
            edits(raw.as_bytes(), &items, LineEnding::Lf).unwrap(),
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("\nSubject: x\n"), "{out}");
    }

    #[test]
    fn a_change_completing_an_encoded_word_writes_the_value_again() {
        let (read, out) = written(
            "Subject: =xUTF-8?B?SmFuZQ==?=\r\n\r\nx",
            &[Some("=?UTF-8?B?SmFuZQ==?=")],
        );
        assert_eq!(read, ["=xUTF-8?B?SmFuZQ==?="]);
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, ["=?UTF-8?B?SmFuZQ==?="]);
    }

    #[test]
    fn a_name_its_words_cannot_hold_is_quoted() {
        let (_, out) = written(
            "From: Jane Doe <jane@example.com>\r\n\r\nx",
            &[Some("[PERSON_NAME]")],
        );
        assert_eq!(out, "From: \"[PERSON_NAME]\" <jane@example.com>\r\n\r\nx");
        let (_, out) = written(
            "From: =?UTF-8?B?Sm9zw6k=?= <j@x.org>\r\n\r\nx",
            &[Some("Zoë")],
        );
        assert_eq!(out, "From: =?UTF-8?B?Wm/Dqw==?= <j@x.org>\r\n\r\nx");
    }

    #[test]
    fn an_unreadable_address_takes_the_stand_in_its_value_derives() {
        let (_, out) = written(
            "To: jane@example.com, bob@example.com\r\nCc: Jane@Example.com\r\n\r\nx",
            &[Some("tok_1"), Some("tok_2"), Some("tok_1")],
        );
        assert_eq!(
            out,
            "To: tok_1@redacted.invalid, tok_2@redacted.invalid\r\n\
Cc: tok_1@redacted.invalid\r\n\r\nx"
        );
    }

    #[test]
    fn a_readable_replacement_address_is_written_as_is() {
        let (_, out) = written(
            "To: jane@example.com\r\n\r\nx",
            &[Some("user1@example.org")],
        );
        assert_eq!(out, "To: user1@example.org\r\n\r\nx");
    }

    #[test]
    fn a_filename_is_written_back_in_its_parameter() {
        let (_, out) = written(
            "Content-Disposition: attachment; filename=\"Jane Doe CV.pdf\"; size=10\r\n\r\nx",
            &[Some("[PERSON_NAME] CV.pdf")],
        );
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename=\"[PERSON_NAME] CV.pdf\"; size=10\r\n\r\nx"
        );
        let (_, out) = written(
            "Content-Disposition: attachment; filename*=utf-8''Jos%C3%A9.pdf\r\n\r\nx",
            &[Some("Zoë.pdf")],
        );
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename*=utf-8''Zo%C3%AB.pdf\r\n\r\nx"
        );
    }

    #[test]
    fn a_redacted_content_id_stays_an_identifier() {
        let raw = "Content-ID: <jane@example.com>\r\n\r\nx";
        let (read, out) = written(raw, &[Some("[EMAIL_ADDRESS]")]);
        assert_eq!(read, ["jane@example.com"]);
        assert_eq!(out, "Content-ID: <EMAIL_ADDRESS@redacted.invalid>\r\n\r\nx");
        let (_, out) = written(raw, &[Some("ab12@example.org")]);
        assert_eq!(out, "Content-ID: <ab12@example.org>\r\n\r\nx");
        // A quoted local part makes a mailbox, but no identifier.
        let (_, out) = written(raw, &[Some("\"Jane Doe\"@example.org")]);
        assert_eq!(out, "Content-ID: <Jane.Doe@example.org>\r\n\r\nx");
        let (_, out) = written(raw, &[Some("part@[192.0.2.1]")]);
        assert_eq!(out, "Content-ID: <part@[192.0.2.1]>\r\n\r\nx");
        // In an address list, it stays as written.
        let (_, out) = written(
            "To: <jane@example.com>\r\n\r\nx",
            &[Some("\"Jane Doe\"@example.org")],
        );
        assert_eq!(out, "To: <\"Jane Doe\"@example.org>\r\n\r\nx");
    }

    #[test]
    fn an_emptied_token_filename_is_quoted() {
        let (_, out) = written(
            "Content-Disposition: attachment; filename=Jane.pdf\r\n\r\nx",
            &[Some("")],
        );
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename=\"\"\r\n\r\nx"
        );
    }

    #[test]
    fn a_long_filename_is_continued_and_reads_back_whole() {
        let raw = "Content-Disposition: attachment; filename=\"Jane.pdf\"; size=10\r\n\r\nx";
        for long in ["\u{e9}".repeat(170) + ".pdf", "\u{e9}\"".repeat(60)] {
            let (_, out) = written(raw, &[Some(&long)]);
            // Each section a line of its own, far short of the 998 a line
            // may hold.
            assert!(out.lines().all(|line| line.len() <= 120), "{out}");
            assert!(out.contains("filename*1"), "{out}");
            let (read, _) = written(&out, &[]);
            assert_eq!(read, [long], "{out}");
        }
    }

    /// A long ASCII value whose split would open a section with a literal
    /// encoded word is written extended, so it reads back as written.
    #[test]
    fn a_split_never_opens_an_encoded_word() {
        let value = "x".repeat(64) + "=?UTF-8?Q?Jane?=";
        let parameter = encoding::parameter(
            &encoding::Naming {
                name: "filename",
                taken: &[],
            },
            &value,
            1,
            LineEnding::Crlf,
        )
        .unwrap();
        assert!(parameter.starts_with("filename*0*="), "{parameter}");
        let raw = format!("Content-Disposition: attachment; {parameter}\r\n\r\nx");
        let (read, _) = written(&raw, &[]);
        assert_eq!(read, [value]);
    }

    #[test]
    fn an_unclosed_filename_written_again_keeps_its_line_break() {
        let (read, out) = written(
            "Content-Disposition: attachment; filename=\"Jane.pdf\r\nSubject: Hello\r\n\r\nx",
            &[Some("Zoë.pdf")],
        );
        assert_eq!(read, ["Jane.pdf", "Hello"]);
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename*=utf-8''Zo%C3%AB.pdf\r\n\
Subject: Hello\r\n\r\nx"
        );
    }

    #[test]
    fn comments_in_structured_fields_are_items() {
        let (read, out) = written(
            "MIME-Version: 1.0 (jane@example.com)\r\n\
Date: Tue, 1 Jul 2003 10:52:37 +0200 (CEST)\r\n\
Content-Type: text/plain (made by Jane); charset=utf-8\r\n\r\nx",
            &[Some("[EMAIL]"), None, Some("made by [NAME]")],
        );
        assert_eq!(read, ["jane@example.com", "CEST", "made by Jane"]);
        assert_eq!(
            out,
            "MIME-Version: 1.0 ([EMAIL])\r\n\
Date: Tue, 1 Jul 2003 10:52:37 +0200 (CEST)\r\n\
Content-Type: text/plain (made by [NAME]); charset=utf-8\r\n\r\nx"
        );
    }

    #[test]
    fn a_legacy_charset_parameter_takes_only_ascii_in_place() {
        let raw = "Content-Disposition: attachment; filename*=iso-8859-1''Jane.txt\r\n\r\nx";
        let (_, out) = written(raw, &[Some("[NAME].txt")]);
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename*=iso-8859-1''%5BNAME%5D.txt\r\n\r\nx"
        );
        let (_, out) = written(raw, &[Some("José.txt")]);
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename*=utf-8''Jos%C3%A9.txt\r\n\r\nx"
        );
    }

    #[test]
    fn a_name_written_again_keeps_its_comments() {
        let (read, out) = written(
            "From: Jane (on call) Doe <j@x.org>\r\n\r\nx",
            &[Some("[NAME]")],
        );
        assert_eq!(read, ["Jane Doe", "on call", "j@x.org"]);
        assert_eq!(out, "From: \"[NAME]\" (on call) <j@x.org>\r\n\r\nx");
        let (_, out) = written(
            "From: Jane (Doe) Roe <j@x.org>\r\n\r\nx",
            &[Some("[NAME]"), Some("[NAME]")],
        );
        assert_eq!(out, "From: \"[NAME]\" ([NAME]) <j@x.org>\r\n\r\nx");
        // A change in place that would cover a comment writes the name again.
        let (_, out) = written(
            "From: Jane (x) Doe Smith <j@x.org>\r\n\r\nx",
            &[Some("Zed Roe Smith")],
        );
        assert_eq!(out, "From: \"Zed Roe Smith\" (x) <j@x.org>\r\n\r\nx");
    }

    #[test]
    fn a_parameter_written_again_keeps_its_comments() {
        let raw = "Content-Type: application/pdf; name (on call)=\"Jane.pdf\"\r\n\r\nx";
        let (read, out) = written(raw, &[Some("Zo\u{eb}.pdf")]);
        assert_eq!(read, ["Jane.pdf", "on call"]);
        assert_eq!(
            out,
            "Content-Type: application/pdf; name*=utf-8''Zo%C3%AB.pdf (on call)\r\n\r\nx"
        );
        let (_, out) = written(raw, &[Some("Zo\u{eb}.pdf"), Some("[X]")]);
        assert_eq!(
            out,
            "Content-Type: application/pdf; name*=utf-8''Zo%C3%AB.pdf ([X])\r\n\r\nx"
        );
    }

    #[test]
    fn a_name_written_again_keeps_its_comments_as_written() {
        // One unchanged keeps its bytes, a blank one too.
        let raw = "From: Jane (on\\ call) () Doe <j@x.org>\r\n\r\nx";
        let (read, out) = written(raw, &[Some("[NAME]")]);
        assert_eq!(read, ["Jane Doe", "on call", "j@x.org"]);
        assert_eq!(out, "From: \"[NAME]\" (on\\ call) () <j@x.org>\r\n\r\nx");
    }

    #[test]
    fn a_rewritten_value_keeps_its_line_short() {
        // Encoded words count the field's name on their first line.
        let (_, out) = written("Subject: Hi\r\n\r\nx", &[Some(&"\u{e9}".repeat(40))]);
        assert!(out.lines().all(|line| line.len() <= 76), "{out}");
        // ASCII past a header line's 998 characters is folded as words.
        let long = "x".repeat(999);
        for raw in ["Subject: Hi\r\n\r\nx", "Subject: Hi there\r\n\r\nx"] {
            let values = [Some(long.as_str())];
            let (_, out) = written(raw, &values);
            assert!(out.lines().all(|line| line.len() <= 998), "{out}");
            let (reread, _) = written(&out, &[]);
            assert_eq!(reread, [long.as_str()]);
        }
        let (_, out) = written("Subject: Hi there\r\n\r\nx", &[Some(&format!("Hi {long}"))]);
        assert!(out.lines().all(|line| line.len() <= 998), "{out}");
    }

    #[test]
    fn a_filename_written_again_takes_no_form_another_is_in() {
        let raw = "Content-Disposition: attachment; filename=\"Jane.pdf\"; \
filename*0=\"old\"; filename*1=\".pdf\"\r\n\r\nx";
        let long = "\u{e9}".repeat(40) + ".pdf";
        let (read, out) = written(raw, &[Some(&long)]);
        assert_eq!(read, ["Jane.pdf", "old.pdf"]);
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, [long.as_str(), "old.pdf"], "{out}");
    }

    /// A sectioned filename repeating another's sections, written again
    /// long, takes another form: its added sections would join the other.
    #[test]
    fn a_repeated_sectioned_filename_written_again_keeps_apart() {
        let raw = "Content-Disposition: attachment; filename*0=\"keep.pdf\"; \
filename*0=\"old.pdf\"\r\n\r\nx";
        let long = "\u{e9}".repeat(40) + ".pdf";
        let (read, out) = written(raw, &[None, Some(&long)]);
        assert_eq!(read, ["keep.pdf", "old.pdf"]);
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread[0], "keep.pdf", "{out}");
        assert!(reread.contains(&long), "{out}");
    }

    /// A filename too long for a line, with sections taken by another, is
    /// refused rather than written past a line's limit.
    #[test]
    fn a_filename_fitting_no_form_left_is_refused() {
        let raw = "Content-Disposition: attachment; filename=\"Jane.pdf\"; \
filename*0=\"old\"; filename*1=\".pdf\"\r\n\r\nx";
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, mut items) = Headers::read(raw.as_bytes(), &outline);
        items[0].value = "\u{e9}".repeat(170);
        let error = edits(raw.as_bytes(), &items, LineEnding::Crlf).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Redaction);
    }

    #[test]
    fn filenames_of_one_name_written_again_take_no_form_of_each_other() {
        let raw = "Content-Disposition: attachment; filename=\"a\"; filename=\"b\"\r\n\r\nx";
        let first = "\u{e9}".repeat(40) + "1.pdf";
        let second = "\u{e9}".repeat(40) + "2.pdf";
        let (_, out) = written(raw, &[Some(&first), Some(&second)]);
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, [first.as_str(), second.as_str()], "{out}");
    }

    #[test]
    fn a_comment_a_value_holds_goes_with_it() {
        let raw = "Content-Disposition: attachment; filename=Jane (secret) Doe.pdf\r\n\r\nx";
        let (read, out) = written(raw, &[Some("[FILE]")]);
        assert_eq!(read, ["Jane (secret) Doe.pdf"]);
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename=\"[FILE]\"\r\n\r\nx"
        );
    }

    #[test]
    fn a_comment_a_value_holds_goes_with_it_whatever_its_bytes() {
        let raw = b"Content-Disposition: attachment; filename=Jane(Jane \xe9 Doe).pdf\r\n\r\nx";
        let outline = Outline::read(raw).unwrap();
        let (_, mut items) = Headers::read(raw, &outline);
        assert_eq!(items.len(), 1);
        items[0].value = "[FILE]".to_owned();
        let out = edit::apply(raw, edits(raw, &items, LineEnding::Crlf).unwrap()).unwrap();
        assert_eq!(
            out,
            b"Content-Disposition: attachment; filename=\"[FILE]\"\r\n\r\nx"
        );
    }

    #[test]
    fn a_domain_literal_written_over_keeps_nothing_of_itself() {
        let (read, out) = written(
            "To: <jane@[desk(note)]>\r\n\r\nx",
            &[Some("[EMAIL_ADDRESS]")],
        );
        assert_eq!(read, ["jane@[desk(note)]"]);
        assert_eq!(out, "To: <EMAIL_ADDRESS@redacted.invalid>\r\n\r\nx");
    }

    #[test]
    fn an_address_written_again_keeps_its_comments() {
        let (read, out) = written(
            "To: <jane(note)@example.org>\r\n\r\nx",
            &[Some("[EMAIL_ADDRESS]")],
        );
        assert_eq!(read, ["jane@example.org", "note"]);
        assert_eq!(out, "To: <EMAIL_ADDRESS@redacted.invalid (note)>\r\n\r\nx");
        // A comment redacted too is written as it now reads.
        let (_, out) = written(
            "To: jane(Jane Doe)@example.org\r\n\r\nx",
            &[Some("bob@example.net"), Some("[NAME]")],
        );
        assert_eq!(out, "To: bob@example.net ([NAME])\r\n\r\nx");
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, ["bob@example.net", "[NAME]"]);
        // A change clear of the comment stays in place.
        let (_, out) = written(
            "To: jane(note)@example.org\r\n\r\nx",
            &[Some("jane@example.net"), None],
        );
        assert_eq!(out, "To: jane(note)@example.net\r\n\r\nx");
    }

    #[test]
    fn a_kept_return_path_is_an_address() {
        let raw = "Return-Path: <jane@example.org>\r\nDelivered-To: <>\r\n\r\nx";
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, mut items) = Headers::read(raw.as_bytes(), &outline);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].address.item.slot, Slot::Address);
        assert_eq!(items[0].kind, Some(ContentKind::Transport));
        items[0].value = "[EMAIL_ADDRESS]".to_owned();
        let out = edit::apply(
            raw.as_bytes(),
            edits(raw.as_bytes(), &items, LineEnding::Crlf).unwrap(),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Return-Path: <EMAIL_ADDRESS@redacted.invalid>\r\nDelivered-To: <>\r\n\r\nx"
        );
    }

    #[test]
    fn a_change_forming_a_percent_escape_writes_the_value_again() {
        let raw = "Content-Disposition: attachment; filename*=utf-8''%G1.pdf\r\n\r\nx";
        let (read, out) = written(raw, &[Some("%41.pdf")]);
        assert_eq!(read, ["%G1.pdf"]);
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, ["%41.pdf"]);
        // A change clear of a literal percent stays in place.
        let (_, out) = written(raw, &[Some("%G1.txt")]);
        assert_eq!(
            out,
            "Content-Disposition: attachment; filename*=utf-8''%G1.txt\r\n\r\nx"
        );
    }

    #[test]
    fn a_filename_spelling_an_encoded_word_reads_back_as_written() {
        let (_, out) = written(
            "Content-Disposition: attachment; filename=\"Jane.pdf\"\r\n\r\nx",
            &[Some("=?UTF-8?B?SmFuZQ==?=")],
        );
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, ["=?UTF-8?B?SmFuZQ==?="]);
    }

    #[test]
    fn a_source_span_across_parameter_sections_maps_back() {
        let raw = "Content-Disposition: attachment;\r\n filename*0*=utf-8''Jos%C3;\r\n \
filename*1*=%A9.pdf\r\n\r\nx";
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, items) = Headers::read(raw.as_bytes(), &outline);
        assert_eq!(items[0].value, "José.pdf");
        let local = 3..5;
        // The split character maps onto each of its sections' bytes.
        let source = HeaderAddresser::default().source_span(&items[0], local.clone());
        assert_eq!(source.len(), 2);
        let edits = HeaderAddresser::default().locate_source(&items, &source);
        assert_eq!(edits.len(), 2);
        assert!(edits.iter().all(|edit| edit.local == local));
        // So does the stretch from one to the other.
        let whole = source[0].range.start..source[1].range.end;
        let edits = HeaderAddresser::default().locate_source(&items, &[SourceRef::new(whole)]);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].local, local);
        // Half the split character reads as no part of the text alone.
        let half = raw.find("%C3").unwrap();
        assert!(
            HeaderAddresser::default()
                .locate_source(&items, &[SourceRef::new(half..half + 3)])
                .is_empty()
        );
    }

    #[test]
    fn a_split_character_keeps_clear_of_the_bytes_between_its_sections() {
        let raw = "Content-Disposition: attachment; filename*1*=%A9x; \
filename*0*=utf-8''%C3\r\n\r\nx";
        let (read, out) = written(raw, &[Some("éy")]);
        assert_eq!(read, ["éx"]);
        assert_eq!(out, raw.replace("%A9x", "%A9y"));
        let (reread, _) = written(&out, &[]);
        assert_eq!(reread, ["éy"]);
        let (_, out) = written(raw, &[Some("ex")]);
        assert_eq!(written(&out, &[]).0, ["ex"]);
        // A change to the whole value leaves no half of the split character.
        let (_, out) = written(raw, &[Some("zz")]);
        assert_eq!(written(&out, &[]).0, ["zz"]);
        // A mark on `x` alone lands on it alone.
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, items) = Headers::read(raw.as_bytes(), &outline);
        let x = raw.find("%A9x").unwrap() + 3;
        let edits = HeaderAddresser::default().locate_source(&items, &[SourceRef::new(x..x + 1)]);
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].local, 2..3);
    }

    #[test]
    fn a_source_span_maps_back_onto_its_item() {
        let raw = "Subject: Hi =?UTF-8?B?Sm9zw6k=?= and Jane\r\n\r\nx";
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, items) = Headers::read(raw.as_bytes(), &outline);
        let jane = raw.find("Jane").unwrap();
        let edits =
            HeaderAddresser::default().locate_source(&items, &[SourceRef::new(jane..jane + 4)]);
        let local = edits[0].local.clone();
        assert_eq!(&items[0].value[local.clone()], "Jane");
        assert_eq!(
            HeaderAddresser::default().source_span(&items[0], local),
            [SourceRef::new(jane..jane + 4)]
        );
        // Half an encoded word reads as no part of the text alone.
        let word = raw.find("=?").unwrap();
        assert!(
            HeaderAddresser::default()
                .locate_source(&items, &[SourceRef::new(word..word + 3)])
                .is_empty()
        );
    }

    #[test]
    fn a_line_changed_in_several_places_is_folded_to_its_limit() {
        let long = "A".repeat(500);
        let (_, out) = written(
            "To: A <a@x>, B <b@x>\r\n\r\nx",
            &[Some(&long), None, Some(&long)],
        );
        assert!(
            out.split("\r\n")
                .all(|line| line.len() <= encoding::HEADER_LINE),
            "{out}"
        );
        assert_eq!(written(&out, &[]).0, [&long, "a@x", &long, "b@x"]);
    }

    #[test]
    fn a_line_with_nowhere_to_fold_is_written_again_whole() {
        for long in ["A".repeat(500), ["A"; 250].join(" ")] {
            let raw = "To: A<a@x>,B<b@x>\r\n\r\nx";
            let (_, out) = written(raw, &[Some(&long), None, Some(&long)]);
            assert!(
                out.split("\r\n")
                    .all(|line| line.len() <= encoding::HEADER_LINE),
                "{out}"
            );
            assert_eq!(written(&out, &[]).0, [&long, "a@x", &long, "b@x"]);
        }
        // Edited in place where the line still fits.
        let (_, out) = written("To: A<a@x>,B<b@x>\r\n\r\nx", &[Some("C"), None, Some("D")]);
        assert_eq!(out, "To: C<a@x>,D<b@x>\r\n\r\nx");
    }

    #[test]
    fn a_line_no_fold_can_keep_within_a_header_line_is_refused() {
        let long = "a".repeat(990);
        let raw = format!("To: A<{long}@x>\r\n\r\nx");
        let outline = Outline::read(raw.as_bytes()).unwrap();
        let (_, mut items) = Headers::read(raw.as_bytes(), &outline);
        items[0].value = "B".repeat(20);
        assert!(edits(raw.as_bytes(), &items, LineEnding::Crlf).is_err());
    }

    #[test]
    fn a_change_across_a_blank_comment_keeps_it() {
        let (_, out) = written(
            "From: Jane () Doe Smith <j@x.org>\r\n\r\nx",
            &[Some("Zed Roe Smith")],
        );
        assert_eq!(out, "From: \"Zed Roe Smith\" () <j@x.org>\r\n\r\nx");
    }

    #[test]
    fn a_comment_parting_a_names_words_is_kept() {
        let raw = "From: Jane(note)Doe <j@x.org>\r\n\r\nx";
        let (read, out) = written(raw, &[Some("[NAME]")]);
        assert_eq!(read, ["Jane Doe", "note", "j@x.org"]);
        assert_eq!(out, "From: \"[NAME]\" (note) <j@x.org>\r\n\r\nx");
        // Redacted too, it is written as it now reads.
        let (_, out) = written(raw, &[Some("[NAME]"), Some("[NOTE]")]);
        assert_eq!(out, "From: \"[NAME]\" ([NOTE]) <j@x.org>\r\n\r\nx");
    }

    #[test]
    fn a_fold_in_an_unquoted_filename_stays_a_fold() {
        let raw = "Content-Type: application/pdf; name=Jane\r\n Doe.pdf\r\n\r\nx";
        let (read, out) = written(raw, &[Some("JaneX.pdf")]);
        assert_eq!(read, ["Jane Doe.pdf"]);
        assert_eq!(
            out,
            "Content-Type: application/pdf; name=\"JaneX.pdf\"\r\n\r\nx"
        );
        // A change clear of it stays in place.
        let (_, out) = written(raw, &[Some("Jane Roe.pdf")]);
        assert_eq!(
            out,
            "Content-Type: application/pdf; name=Jane\r\n Roe.pdf\r\n\r\nx"
        );
    }

    #[test]
    fn a_folded_comment_a_filename_holds_goes_with_it() {
        let (read, out) = written(
            "Content-Type: application/pdf; name=Jane(Jane\r\n Doe)Doe.pdf\r\n\r\nx",
            &[Some("X Y")],
        );
        assert_eq!(read, ["Jane(Jane Doe)Doe.pdf"]);
        assert_eq!(out, "Content-Type: application/pdf; name=\"X Y\"\r\n\r\nx");
    }
}

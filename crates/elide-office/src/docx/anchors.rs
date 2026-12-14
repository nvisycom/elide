//! [`CommentAnchors`]: where a story's text points at its comments.

use std::collections::HashSet;
use std::ops::Range;

use elide_core::Result;
use elide_core::content::ContentClass;
use quick_xml::events::{BytesStart, Event};

use crate::opc::xml::edit::{Edit, Edited, SpannedReader, refuse_doctype};
use crate::opc::xml::ns::{W, transitional};
use crate::opc::{attribute_value, malformed_xml};

/// The anchors in a story of every Word comment or of those with some ids:
/// their range marks, and their reference with the run holding it when the run
/// holds nothing else.
pub(crate) struct CommentAnchors<'a>(Option<&'a HashSet<String>>);

impl CommentAnchors<'static> {
    /// The anchors of every comment.
    pub(crate) const ALL: Self = Self(None);
}

impl<'a> CommentAnchors<'a> {
    /// The anchors of the comments with `ids`.
    pub(crate) fn of(ids: &'a HashSet<String>) -> Self {
        Self(Some(ids))
    }

    /// Whether `e`, in `namespace`, is an anchor of one of the comments.
    fn anchors(&self, namespace: Option<&str>, e: &BytesStart<'_>) -> Result<bool> {
        let anchor = namespace == Some(W)
            && matches!(
                e.local_name().into_inner(),
                "commentRangeStart" | "commentRangeEnd" | "commentReference"
            );
        let Some(ids) = self.0.filter(|_| anchor) else {
            return Ok(anchor);
        };
        for attr in e.attributes() {
            let attr = attr.map_err(malformed_xml)?;
            if attr.key.local_name().into_inner() == "id" {
                return Ok(ids.contains(attribute_value(&attr.value)?.as_ref()));
            }
        }
        Ok(false)
    }
}

/// An element open while [`CommentAnchors`] reads a part.
struct Opened {
    start: usize,
    /// Whether it is a Word run.
    run: bool,
    /// Whether it goes, with everything in it.
    cut: bool,
    /// For a run: the anchors in it, to cut.
    anchors: Vec<Range<usize>>,
    /// For a run: whether it holds anything but its properties, references to
    /// the comments, and empty text, so it stays when its anchors go.
    holds: bool,
}

/// Cut `range`: into the run open around it, which decides at its end whether
/// it goes whole, or else on its own.
fn cut(open: &mut [Opened], cuts: &mut Vec<Range<usize>>, range: Range<usize>) {
    match open.last_mut().filter(|parent| parent.run) {
        Some(run) => run.anchors.push(range),
        None => cuts.push(range),
    }
}

impl Edit for CommentAnchors<'_> {
    fn content(&self) -> Option<ContentClass> {
        Some(ContentClass::Comment)
    }

    fn apply(&self, raw: &str) -> Result<Option<Edited>> {
        if !raw.contains("comment") {
            return Ok(None);
        }
        let mut reader = SpannedReader::new_ns(raw);
        let mut open: Vec<Opened> = Vec::new();
        // How many open elements go whole.
        let mut cutting = 0;
        let mut cuts: Vec<Range<usize>> = Vec::new();
        loop {
            let resolved = reader.read_resolved_event().map_err(malformed_xml)?;
            refuse_doctype(&resolved.event)?;
            match resolved.event {
                Event::Eof => break,
                Event::Start(ref e) | Event::Empty(ref e) => {
                    let namespace = resolved.namespace.as_deref().map(transitional);
                    // An anchor inside one already going goes with it.
                    let anchor = self.anchors(namespace, e)? && cutting == 0;
                    let local = e.local_name();
                    let local = local.into_inner();
                    let empty = matches!(resolved.event, Event::Empty(_));
                    // What a reference run may hold besides its reference.
                    let spare = namespace == Some(W)
                        && (local == "rPr"
                            || (empty && local == "t")
                            || (anchor && local == "commentReference"));
                    if let Some(run) = open.last_mut().filter(|parent| parent.run) {
                        run.holds |= !spare;
                    }
                    if !empty {
                        cutting += usize::from(anchor);
                        open.push(Opened {
                            start: resolved.span.start,
                            run: namespace == Some(W) && local == "r",
                            cut: anchor,
                            anchors: Vec::new(),
                            holds: false,
                        });
                    } else if anchor {
                        cut(&mut open, &mut cuts, resolved.span);
                    }
                }
                Event::End(_) => {
                    let Some(opened) = open.pop() else {
                        continue;
                    };
                    cutting -= usize::from(opened.cut);
                    let range = opened.start..resolved.span.end;
                    if opened.cut || (opened.run && !opened.anchors.is_empty() && !opened.holds) {
                        cut(&mut open, &mut cuts, range);
                    } else {
                        cuts.extend(opened.anchors);
                    }
                }
                _ => {}
            }
        }
        Ok(Edited::removing(raw, cuts))
    }
}

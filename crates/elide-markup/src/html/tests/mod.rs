//! The HTML tests: the rebuild, and the format over it.

mod format;
mod rebuild;

use elide_core::content::{ContentKind, EffectiveContentPolicy};

use super::Html;
use crate::engine::markup::Markup;
use crate::engine::output::Output;
use crate::engine::test_util::{keeping, rebuilt as rebuilt_under, strip};

/// What `rebuilt` records of each text and attribute value, in order: the
/// value, its kind, and whether it is text.
fn walk(rebuilt: &Output) -> impl Iterator<Item = (&str, Option<ContentKind>, bool)> {
    rebuilt.markup.iter().filter_map(|record| match record {
        Markup::Text { range, kind } => Some((&rebuilt.text[range.clone()], *kind, true)),
        Markup::Attribute { value, kind, .. } => Some((&rebuilt.text[value.clone()], *kind, false)),
        _ => None,
    })
}

/// The text and attribute values `rebuilt` records, each with its kind, in
/// order.
fn recorded(rebuilt: &Output) -> Vec<(&str, Option<ContentKind>)> {
    walk(rebuilt)
        .map(|(value, kind, _)| (value, kind))
        .collect()
}

/// The text and attribute values `rebuilt` records as never displayed.
fn undisplayed(rebuilt: &Output) -> Vec<&str> {
    walk(rebuilt)
        .filter(|(_, kind, _)| *kind == Some(ContentKind::Undisplayed))
        .map(|(value, ..)| value)
        .collect()
}

/// The text `rebuilt` records, each run of one kind read on as one, with its
/// kind.
fn texts(rebuilt: &Output) -> Vec<(String, Option<ContentKind>)> {
    let mut texts: Vec<(String, Option<ContentKind>)> = Vec::new();
    for (text, kind, _) in walk(rebuilt).filter(|(.., text)| *text) {
        match texts.last_mut() {
            Some((last, last_kind)) if *last_kind == kind => last.push_str(text),
            _ => texts.push((text.to_owned(), kind)),
        }
    }
    texts
}

/// The default policy, but keeping comments.
fn keep_comments() -> EffectiveContentPolicy {
    keeping([ContentKind::Comment])
}

/// The default policy, but keeping content never displayed.
fn keep_undisplayed() -> EffectiveContentPolicy {
    keeping([ContentKind::Undisplayed])
}

/// `raw` rebuilt under the default policy, checked to be a fixed point.
fn rebuilt(raw: &str) -> String {
    rebuilt_under::<Html>(raw, &strip())
}

/// Assert that `raw` rebuilds to the paragraph `Visible` alone.
#[track_caller]
fn only_visible(raw: &str) {
    assert_eq!(rebuilt(raw), "<p>Visible</p>", "{raw}");
}

//! The HTML tests: the rebuild, and the format over it.

mod format;
mod rebuild;

use elide_core::content::{ContentClass, EffectiveContentPolicy};

use super::Html;
use crate::engine::markup::Markup;
use crate::engine::output::Output;
use crate::engine::test_util::{keeping, rebuilt as rebuilt_under, strip};

/// What `rebuilt` records of each text and attribute value, in order: the
/// value, its class, and whether it is text.
fn walk(rebuilt: &Output) -> impl Iterator<Item = (&str, Option<ContentClass>, bool)> {
    rebuilt.markup.iter().filter_map(|record| match record {
        Markup::Text { range, class } => Some((&rebuilt.text[range.clone()], *class, true)),
        Markup::Attribute { value, class, .. } => {
            Some((&rebuilt.text[value.clone()], *class, false))
        }
        _ => None,
    })
}

/// The text and attribute values `rebuilt` records, each with its class, in
/// order.
fn recorded(rebuilt: &Output) -> Vec<(&str, Option<ContentClass>)> {
    walk(rebuilt)
        .map(|(value, class, _)| (value, class))
        .collect()
}

/// The text and attribute values `rebuilt` records as never displayed.
fn undisplayed(rebuilt: &Output) -> Vec<&str> {
    walk(rebuilt)
        .filter(|(_, class, _)| *class == Some(ContentClass::Undisplayed))
        .map(|(value, ..)| value)
        .collect()
}

/// The text `rebuilt` records, each run of one class read on as one, with its
/// class.
fn texts(rebuilt: &Output) -> Vec<(String, Option<ContentClass>)> {
    let mut texts: Vec<(String, Option<ContentClass>)> = Vec::new();
    for (text, class, _) in walk(rebuilt).filter(|(.., text)| *text) {
        match texts.last_mut() {
            Some((last, last_class)) if *last_class == class => last.push_str(text),
            _ => texts.push((text.to_owned(), class)),
        }
    }
    texts
}

/// The default policy, but keeping comments.
fn keep_comments() -> EffectiveContentPolicy {
    keeping([ContentClass::Comment])
}

/// The default policy, but keeping content never displayed.
fn keep_undisplayed() -> EffectiveContentPolicy {
    keeping([ContentClass::Undisplayed])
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

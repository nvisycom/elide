//! The HTML tokenizer's tag states over the source bytes.
//!
//! They (WHATWG HTML §13.2.5.8–§13.2.5.40) say where a tag's attributes are,
//! and how many a tag can hold.
//!
//! A tag's states depend on nothing but its own bytes, so they are run from
//! where a tag may start without knowing whether one does.

use std::ops::Range;

/// The most attributes a tag may hold: the tokenizer compares each one with
/// those before it, so a tag holding more is refused rather than read in
/// quadratic time.
pub(super) const MAX_ATTRIBUTES: usize = 1024;

/// The tag states, from the tag name on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    TagName,
    BeforeName,
    Name,
    AfterName,
    BeforeValue,
    DoubleQuoted,
    SingleQuoted,
    Unquoted,
    AfterQuoted,
    SelfClosing,
}

impl State {
    const ALL: [Self; 10] = [
        Self::TagName,
        Self::BeforeName,
        Self::Name,
        Self::AfterName,
        Self::BeforeValue,
        Self::DoubleQuoted,
        Self::SingleQuoted,
        Self::Unquoted,
        Self::AfterQuoted,
        Self::SelfClosing,
    ];

    fn index(self) -> usize {
        self as usize
    }
}

/// What a byte does to a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The tag goes on, in a state.
    To(State),
    /// The byte starts an attribute's name.
    Attribute,
    /// The byte starts a value, read in a state.
    Value(State),
    /// The tag ends.
    End,
}

/// What `byte` does to a tag in `state`.
fn step(state: State, byte: u8) -> Step {
    use State::*;
    match state {
        TagName => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(BeforeName),
            b'/' => Step::To(SelfClosing),
            b'>' => Step::End,
            _ => Step::To(TagName),
        },
        // A `/` or `>` there reads in the state after a name; a `=` starts a
        // name.
        BeforeName => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(BeforeName),
            b'/' => Step::To(SelfClosing),
            b'>' => Step::End,
            _ => Step::Attribute,
        },
        Name => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(AfterName),
            b'/' => Step::To(SelfClosing),
            b'>' => Step::End,
            b'=' => Step::To(BeforeValue),
            _ => Step::To(Name),
        },
        AfterName => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(AfterName),
            b'/' => Step::To(SelfClosing),
            b'=' => Step::To(BeforeValue),
            b'>' => Step::End,
            _ => Step::Attribute,
        },
        BeforeValue => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(BeforeValue),
            b'"' => Step::Value(DoubleQuoted),
            b'\'' => Step::Value(SingleQuoted),
            b'>' => Step::End,
            _ => Step::Value(Unquoted),
        },
        DoubleQuoted => match byte {
            b'"' => Step::To(AfterQuoted),
            _ => Step::To(DoubleQuoted),
        },
        SingleQuoted => match byte {
            b'\'' => Step::To(AfterQuoted),
            _ => Step::To(SingleQuoted),
        },
        Unquoted => match byte {
            _ if byte.is_ascii_whitespace() => Step::To(BeforeName),
            b'>' => Step::End,
            _ => Step::To(Unquoted),
        },
        // Anything else reads in the state before a name.
        AfterQuoted | SelfClosing => match byte {
            _ if byte.is_ascii_whitespace() && state == AfterQuoted => Step::To(BeforeName),
            b'/' if state == AfterQuoted => Step::To(SelfClosing),
            b'>' => Step::End,
            _ => step(BeforeName, byte),
        },
    }
}

/// The state a step leaves a tag in, `None` once it ended.
fn next(step: Step) -> Option<State> {
    match step {
        Step::To(state) | Step::Value(state) => Some(state),
        Step::Attribute => Some(State::Name),
        Step::End => None,
    }
}

/// Where a tag's name starts, if one starts at `at` of `bytes`: past `<` or
/// `</` and before an ASCII letter.
pub(super) fn tag_start(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = bytes.get(at..)?.strip_prefix(b"<")?;
    let name = usize::from(rest.first() == Some(&b'/'));
    rest.get(name)
        .is_some_and(u8::is_ascii_alphabetic)
        .then_some(at + 1 + name)
}

/// The most attributes any tag of `source` can hold, or `None` once one can
/// hold more than `limit`.
///
/// A tag is read from every `<` (or `</`) before a letter, whatever the
/// tokenizer's state there, so every tag a browser reads is among them. The
/// readings in one state from then on go alike, so only the one holding the
/// most attributes is kept per state: the scan is linear.
pub(super) fn most_attributes(source: &str, limit: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    // Per state, the most attributes a reading in it holds.
    let mut readings: [Option<usize>; State::ALL.len()] = [None; State::ALL.len()];
    let mut most = 0;
    let mut starts = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        let mut after = [None; State::ALL.len()];
        for state in State::ALL {
            let Some(count) = readings[state.index()] else {
                continue;
            };
            let step = step(state, byte);
            let count = count + usize::from(step == Step::Attribute);
            most = most.max(count);
            if let Some(state) = next(step) {
                let slot = &mut after[state.index()];
                *slot = (*slot).max(Some(count));
            }
        }
        if most > limit {
            return None;
        }
        readings = after;
        if let Some(name) = tag_start(bytes, at) {
            starts = name;
        }
        // A tag read from here starts at its name's first letter.
        if starts == at + 1 {
            readings[State::TagName.index()].get_or_insert(0);
        }
    }
    Some(most)
}

/// A start tag found in the source: where its name is, and where each of its
/// attributes' names and values are, in order.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Located {
    pub(super) name: Range<usize>,
    pub(super) attributes: Vec<LocatedAttribute>,
}

/// Where an attribute of a located tag is in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LocatedAttribute {
    /// Its name.
    pub(super) name: Range<usize>,
    /// Its value, `None` for a bare attribute.
    pub(super) value: Option<Range<usize>>,
}

/// The start tag `name` at the first `<` of `source` in `within`, read to its
/// end, which must lie in `within` too.
pub(super) fn locate(source: &str, within: Range<usize>, name: &str) -> Option<Located> {
    let bytes = source.as_bytes().get(..within.end)?;
    let open = within.start + bytes.get(within.start..)?.iter().position(|&b| b == b'<')?;
    let start = open + 1;
    let end = start + name.len();
    let ends = bytes
        .get(end)
        .is_none_or(|&b| b.is_ascii_whitespace() || b == b'/' || b == b'>');
    if !ends || !bytes.get(start..end)?.eq_ignore_ascii_case(name.as_bytes()) {
        return None;
    }
    let mut located = Located {
        name: start..end,
        attributes: Vec::new(),
    };
    let mut state = State::TagName;
    for (at, &byte) in bytes.iter().enumerate().skip(end) {
        let step = step(state, byte);
        let last = located.attributes.last_mut();
        match (step, last) {
            (Step::Attribute, _) => located.attributes.push(LocatedAttribute {
                name: at..at + 1,
                value: None,
            }),
            (Step::To(State::Name), Some(attribute)) if state == State::Name => {
                attribute.name.end = at + 1;
            }
            (Step::Value(read), Some(attribute)) => {
                attribute.value = Some(if read == State::Unquoted {
                    at..at + 1
                } else {
                    at + 1..at + 1
                });
            }
            (
                Step::To(read),
                Some(LocatedAttribute {
                    value: Some(value), ..
                }),
            ) if read == state
                && matches!(
                    read,
                    State::DoubleQuoted | State::SingleQuoted | State::Unquoted
                ) =>
            {
                value.end = at + 1;
            }
            (Step::End, _) => return Some(located),
            _ => {}
        }
        state = next(step)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_counted_as_the_tokenizer_reads_them() {
        assert_eq!(most_attributes("<p a b=1 c='>' d=\"x\"e/f>", 100), Some(6));
        assert_eq!(most_attributes("<p>a b c d</p>", 100), Some(0));
        // A `>` in a quoted value does not end the tag.
        assert_eq!(most_attributes("<p title='>' x y>", 100), Some(3));
        // A tag read from inside another's value is counted too.
        assert_eq!(most_attributes("<p title='<b x y z'>", 100), Some(3));
        let many = format!("<div{}>", " a".repeat(50));
        assert_eq!(most_attributes(&many, 10), None);
    }

    #[test]
    fn a_tag_is_located_with_its_attributes() {
        let source = r#"x<A title="Jane" b c=d/e=f>t"#;
        let located = locate(source, 0..source.len(), "a").unwrap();
        assert_eq!(&source[located.name.clone()], "A");
        let read: Vec<_> = located
            .attributes
            .iter()
            .map(|attribute| {
                let value = attribute.value.clone().map(|v| &source[v]);
                (&source[attribute.name.clone()], value)
            })
            .collect();
        assert_eq!(
            read,
            [("title", Some("Jane")), ("b", None), ("c", Some("d/e=f")),]
        );
        assert_eq!(locate(source, 0..source.len(), "p"), None);
        assert_eq!(locate(source, 0..10, "a"), None);
    }
}

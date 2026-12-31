//! Real documents, values picked from their text each removed and covered as a
//! detection asks: a removal leaves no gap that measures it, and nothing moves
//! that the removal doesn't close up.
//!
//! On each of the first [`PAGES`] pages, up to [`PER_PAGE`] values are picked,
//! of each shape in turn: a word between words, two words between words, and a
//! word punctuation follows. Removed, the text after each on its line lands
//! where the value started, as the text before it moved, unless it starts a
//! line the reader judges a layout placed, a table cell, column or tab stop,
//! at least [`CELL_EM`] on, which keeps its place, or its line's spaces
//! stretch to end it where it ended: then its ink ends where it did, and the
//! text after the value lands on from where it closes up to, along its line.
//! A line ending level with the lines near it, as justified text does, ends
//! where it did whenever a space is left between its words to stretch. Text off the
//! removals' lines doesn't move. Covered, no text moves at all. The documents
//! are those [`corpus`] gives; one the codec can't open or read is passed
//! over.
//!
//! [`corpus`]: crate::test_util::corpus

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::ops::Range;
use std::path::PathBuf;

use elide_core::primitive::Color;

use super::redact::{LEADER_GLYPHS, LEADERS};
use super::{Detection, LineStart, Mover, Text, TextBlock, TextRedaction};
use crate::pdf::Pdf;
use crate::pdf::reader::{DeviceRect, GlyphRect, Point, Vector};
use crate::sanitize::Rebuild;
use crate::test_util::corpus;

/// The pages of a document values are picked on.
const PAGES: usize = 30;

/// The most values picked on a page.
const PER_PAGE: usize = 8;

/// How far, in points, text may land from where it belongs and be there: the
/// numbers a deletion writes are rounded.
const TOLERANCE: f64 = 0.05;

/// How far, in points, text may move and not have moved.
const STILL: f64 = 0.01;

/// How far, as a fraction of the font size, text must start past the text
/// before it to be a cell that keeps its place: further than spacing
/// stretches a word space, as words placed one by one aren't.
const CELL_EM: f64 = 0.5;

/// The most failures reported of one document.
const MAX_REPORTED: usize = 5;

/// The shapes of value picked, in the order they are picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shape {
    /// A word, a word space either side of it.
    Word,
    /// Two words, a word space between them and either side.
    Pair,
    /// A word punctuation follows.
    Punctuated,
}

/// What checking one document came to.
#[derive(Default)]
struct Outcome {
    /// Values removed.
    removed: usize,
    /// Removals the text after closed up to.
    closed: usize,
    /// Removals a line a layout placed follows, which kept its place.
    placed: usize,
    /// Removals whose line's spaces stretched to end it where it ended.
    stretched: usize,
    /// Removals no text follows on their line.
    ended: usize,
    /// Removals on a line ending level with the lines near it, left with no
    /// space between words to stretch, which end it short.
    unstretched: usize,
    /// What went wrong, each on its page.
    failures: Vec<(u32, String)>,
}

/// The values of `block` to pick, of each shape in turn, spread over the page,
/// none touching another.
fn picked(block: &TextBlock) -> Vec<Range<usize>> {
    let text: Vec<char> = block.text.chars().collect();
    let mut words: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if !text[at].is_alphanumeric() {
            at += 1;
            continue;
        }
        let start = at;
        while at < text.len() && text[at].is_alphanumeric() {
            at += 1;
        }
        if at - start >= 3 {
            words.push(start..at);
        }
    }
    let spaced = |at: usize| text.get(at) == Some(&' ');
    let word_at = |at: usize| text.get(at).is_some_and(|c| c.is_alphanumeric());
    let mut shapes: HashMap<Shape, Vec<Range<usize>>> = HashMap::new();
    for (index, word) in words.iter().enumerate() {
        let after_space = word.start > 0 && spaced(word.start - 1);
        if !after_space {
            continue;
        }
        if spaced(word.end) && word_at(word.end + 1) {
            shapes.entry(Shape::Word).or_default().push(word.clone());
            if let Some(next) = words.get(index + 1)
                && next.start == word.end + 1
                && spaced(next.end)
                && word_at(next.end + 1)
            {
                shapes
                    .entry(Shape::Pair)
                    .or_default()
                    .push(word.start..next.end);
            }
        }
        if text.get(word.end).is_some_and(|c| ",.;:)".contains(*c)) {
            shapes
                .entry(Shape::Punctuated)
                .or_default()
                .push(word.clone());
        }
    }
    let mut picked: Vec<Range<usize>> = Vec::new();
    for shape in [Shape::Word, Shape::Pair, Shape::Punctuated] {
        let Some(found) = shapes.get(&shape) else {
            continue;
        };
        let step = (found.len() / 3).max(1);
        for value in found.iter().skip(step / 2).step_by(step).take(PER_PAGE / 3) {
            if picked
                .iter()
                .all(|other| other.end + 1 < value.start || value.end + 1 < other.start)
            {
                picked.push(value.clone());
            }
        }
    }
    picked.sort_by_key(|value| value.start);
    picked.truncate(PER_PAGE);
    picked
}

/// The characters `range` of `block`.
fn chars(block: &TextBlock, range: &Range<usize>) -> String {
    block
        .text
        .chars()
        .skip(range.start)
        .take(range.len())
        .collect()
}

/// What each glyph of `block` reads as, by its index, and whether it draws
/// only spaces, or nothing.
fn read_as(block: &TextBlock) -> Vec<(String, bool)> {
    let text: Vec<char> = block.text.chars().collect();
    block
        .rects
        .iter()
        .map(|glyph| {
            let read: String = text
                .get(glyph.chars.clone())
                .unwrap_or_default()
                .iter()
                .collect();
            let blank = read.trim().is_empty();
            (read, blank)
        })
        .collect()
}

/// The glyph of `after` each glyph of `before` is, but those `gone`: the
/// glyphs that draw more than a space, matched in reading order by what they
/// read as, past any `after` lacks.
fn matched(
    before: &TextBlock,
    after: &TextBlock,
    gone: impl Fn(&GlyphRect) -> bool,
) -> Vec<Option<usize>> {
    let reading = |block: &TextBlock, kept: &dyn Fn(&GlyphRect) -> bool| {
        let read_as = read_as(block);
        let mut glyphs: Vec<usize> = (0..block.rects.len())
            .filter(|&index| kept(&block.rects[index]) && !read_as[index].1)
            .collect();
        glyphs.sort_by_key(|&index| block.rects[index].chars.start);
        let read: Vec<String> = glyphs
            .iter()
            .map(|&index| read_as[index].0.clone())
            .collect();
        (glyphs, read)
    };
    let (ours, ours_read) = reading(before, &|glyph| !gone(glyph));
    let (theirs, theirs_read) = reading(after, &|_| true);
    let mut matched = vec![None; before.rects.len()];
    let (mut i, mut j) = (0, 0);
    while i < ours.len() && j < theirs.len() {
        if ours_read[i] == theirs_read[j] {
            matched[ours[i]] = Some(theirs[j]);
            i += 1;
            j += 1;
            continue;
        }
        let skip_theirs = (1..64).find(|&k| theirs_read.get(j + k) == Some(&ours_read[i]));
        let skip_ours = (1..64).find(|&k| ours_read.get(i + k) == Some(&theirs_read[j]));
        match (skip_theirs, skip_ours) {
            (Some(theirs), Some(ours)) if theirs <= ours => j += theirs,
            (Some(theirs), None) => j += theirs,
            (_, Some(ours)) => i += ours,
            (None, None) => {
                i += 1;
                j += 1;
            }
        }
    }
    matched
}

/// `blocks` redacted as `detections` ask, read again.
fn redacted(
    pdf: &Pdf,
    blocks: &[TextBlock],
    detections: &[Detection],
) -> Result<Vec<TextBlock>, String> {
    let mut edit = pdf.edit();
    edit.redact(TextRedaction {
        source: pdf,
        blocks,
        detections,
    })
    .map_err(|e| format!("the redaction is refused: {e}"))?;
    edit.finish()
        .and_then(|pdf| pdf.read(Text))
        .map_err(|e| format!("the redacted document can't be read: {e}"))
}

/// One page of a document, before and after its values are removed.
struct Page<'a> {
    before: &'a TextBlock,
    after: &'a TextBlock,
    values: Vec<Range<usize>>,
}

impl Page<'_> {
    /// Whether `glyph` draws part of a value.
    fn gone(&self, glyph: &GlyphRect) -> bool {
        self.values
            .iter()
            .any(|value| value.contains(&glyph.chars.start))
    }

    /// The line each glyph of the page starts or draws on, by its first
    /// character.
    fn lines(&self) -> HashMap<usize, u64> {
        self.before
            .steps
            .iter()
            .filter_map(|step| match &step.mover {
                Mover::Glyph { chars, .. } => Some((chars.start, step.line)),
                Mover::Kern(_) => None,
            })
            .collect()
    }

    /// The line `line` starts, and those it continues, in turn.
    fn run(&self, mut line: u64) -> Vec<u64> {
        let mut run = vec![line];
        while let Some(&LineStart {
            continues: true,
            after: Some(after),
            ..
        }) = self.before.starts.get(&line)
        {
            if run.contains(&after) {
                break;
            }
            run.push(after);
            line = after;
        }
        run
    }

    /// Check the page, into `outcome`.
    fn check(&self, outcome: &mut Outcome) {
        let (before, after) = (self.before, self.after);
        let page = before.page;
        let matched = matched(before, after, |glyph| self.gone(glyph));
        let unmatched = unread(before, &matched, |glyph| self.gone(glyph));
        if unmatched > 0 {
            outcome
                .failures
                .push((page, format!("{unmatched} glyphs kept are not read after")));
        }
        let lines = self.lines();
        let line_of = |glyph: &GlyphRect| lines.get(&glyph.chars.start).copied();
        let origin = |index: usize| before.rects[index].transform.origin();
        let moved_to = |index: usize| matched[index].map(|k| after.rects[k].transform.origin());
        // The lines the values are on, and their runs.
        let mut removal_lines: BTreeSet<u64> = BTreeSet::new();
        for glyph in before.rects.iter().filter(|glyph| self.gone(glyph)) {
            if let Some(line) = line_of(glyph) {
                for line in self.run(line) {
                    removal_lines.insert(line);
                }
            }
        }
        let continued: Vec<u64> = before
            .starts
            .iter()
            .filter(|(_, start)| start.continues)
            .filter(|(_, start)| {
                start
                    .after
                    .is_some_and(|after| removal_lines.contains(&after))
            })
            .map(|(&line, _)| line)
            .collect();
        let on_removal_line = |glyph: &GlyphRect| {
            line_of(glyph).is_some_and(|line| {
                removal_lines.contains(&line)
                    || self
                        .run(line)
                        .iter()
                        .any(|line| removal_lines.contains(line))
                    || continued.contains(&line)
            })
        };
        let strays = (0..before.rects.len())
            .filter(|&i| !on_removal_line(&before.rects[i]))
            .filter(|&i| moved_to(i).is_some_and(|to| (to - origin(i)).length() > STILL))
            .count();
        if strays > 0 {
            outcome.failures.push((
                page,
                format!("{strays} glyphs off the removals' lines moved"),
            ));
        }
        let text: Vec<char> = before.text.chars().collect();
        let blank: Vec<bool> = read_as(before)
            .into_iter()
            .map(|(_, blank)| blank)
            .collect();
        let mut reading: Vec<usize> = (0..before.rects.len()).filter(|&i| !blank[i]).collect();
        reading.sort_by_key(|&i| before.rects[i].chars.start);
        for value in &self.values {
            outcome.removed += 1;
            let word = chars(before, value);
            let Some(first) = before
                .rects
                .iter()
                .position(|glyph| glyph.chars.start == value.start)
            else {
                outcome
                    .failures
                    .push((page, format!("{word:?} draws no first glyph")));
                continue;
            };
            let Some(line) = line_of(&before.rects[first]) else {
                continue;
            };
            let run = self.run(line);
            let in_run = |index: usize| {
                line_of(&before.rects[index])
                    .is_some_and(|line| run.contains(&line) || self.run(line).contains(&run[0]))
            };
            // Text after it on its line: running on from it, or judged
            // against it and placed apart.
            let judged_after = |index: usize| {
                line_of(&before.rects[index])
                    .and_then(|line| before.starts.get(&line)?.after)
                    .is_some_and(|after| run.contains(&after) || self.run(after).contains(&run[0]))
            };
            let transform = before.rects[first].transform;
            let along = transform.vector(Vector::new(1.0, 0.0));
            let along = along * (1.0 / along.length().max(f64::MIN_POSITIVE));
            // Stretched, the run's ink ends where it did.
            let end = |rect: &GlyphRect| {
                let DeviceRect {
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                } = rect.extent;
                [
                    (min_x, min_y),
                    (min_x, max_y),
                    (max_x, min_y),
                    (max_x, max_y),
                ]
                .into_iter()
                .map(|(x, y)| Vector::new(x, y).dot(along))
                .fold(f64::MIN, f64::max)
            };
            let ink_end = reading.iter().rev().copied().find(|&i| in_run(i));
            let kept_end = reading
                .iter()
                .rev()
                .copied()
                .find(|&i| in_run(i) && !self.gone(&before.rects[i]));
            let ends_put = ink_end
                .zip(kept_end.and_then(|i| matched[i]))
                .is_some_and(|(i, k)| {
                    (end(&after.rects[k]) - end(&before.rects[i])).abs() <= TOLERANCE
                });
            // A run ending level with the runs near it ends where it did, if
            // it has a space left between words to stretch.
            let root = *run.last().expect("a run has its line");
            let level = before.level.contains(&root);
            // A run holding a leader stretches it to its tab stop.
            let leader = reading
                .iter()
                .copied()
                .filter(|&i| in_run(i) && !self.gone(&before.rects[i]))
                .map(|i| {
                    let chars = &before.rects[i].chars;
                    match text.get(chars.clone()) {
                        Some(&[c]) if LEADERS.contains(&c) => Some(c),
                        _ => None,
                    }
                })
                .scan((None, 0), |(repeated, count), c| {
                    *count = if c.is_some() && c == *repeated {
                        *count + 1
                    } else {
                        1
                    };
                    *repeated = c;
                    Some(c.is_some() && *count >= LEADER_GLYPHS)
                })
                .any(|long| long);
            if level && !ends_put {
                let spaced = reading
                    .iter()
                    .copied()
                    .filter(|&i| in_run(i) && !self.gone(&before.rects[i]))
                    .skip(1)
                    .any(|i| {
                        let at = before.rects[i].chars.start;
                        at.checked_sub(1)
                            .and_then(|at| text.get(at))
                            .is_some_and(|c| c.is_whitespace())
                    });
                if spaced {
                    outcome
                        .failures
                        .push((page, format!("the line {word:?} was on ends short")));
                } else {
                    outcome.unstretched += 1;
                }
            }
            // The text after it on its line, unless that is removed too.
            let Some(next) = reading
                .iter()
                .copied()
                .find(|&i| {
                    before.rects[i].chars.start >= value.end && (in_run(i) || judged_after(i))
                })
                .filter(|&i| !self.gone(&before.rects[i]))
            else {
                outcome.ended += 1;
                continue;
            };
            let Some(landed) = moved_to(next) else {
                outcome
                    .failures
                    .push((page, format!("the text after {word:?} is not read after")));
                continue;
            };
            let start = origin(first);
            let previous = reading
                .iter()
                .rev()
                .copied()
                .filter(|&i| before.rects[i].chars.start < value.start)
                .find(|&i| in_run(i))
                .filter(|&i| !self.gone(&before.rects[i]));
            // A value reaching into a cell closes up to where that cell
            // starts, which keeps its place.
            let cell = (0..before.rects.len())
                .filter(|&i| value.contains(&before.rects[i].chars.start) && i != first)
                .filter(|&i| {
                    line_of(&before.rects[i]).is_some_and(|line| {
                        before
                            .starts
                            .get(&line)
                            .is_some_and(|start| !start.continues)
                            && lines
                                .iter()
                                .filter(|&(_, &other)| other == line)
                                .all(|(&chars, _)| chars >= before.rects[i].chars.start)
                    })
                })
                .max_by_key(|&i| before.rects[i].chars.start);
            let (start, shifted) = match cell {
                Some(cell) => (origin(cell), origin(cell)),
                None => (
                    start,
                    previous
                        .and_then(|i| Some(start + (moved_to(i)? - origin(i))))
                        .unwrap_or(start),
                ),
            };
            // The text after keeps how far off the value's baseline it was.
            let off = origin(next) - start;
            let across = off - along * off.dot(along);
            let belongs: Point = shifted + across;
            let next_line = line_of(&before.rects[next]);
            let starts_placed_line = next_line
                .and_then(|line| before.starts.get(&line))
                .is_some_and(|start| !start.continues && start.gap >= CELL_EM * start.scale.abs())
                && next_line != Some(line);
            let on = (landed - belongs).dot(along);
            let stretched = ends_put
                && (level || leader)
                && on >= -TOLERANCE
                && (landed - belongs - along * on).length() <= TOLERANCE;
            if (landed - belongs).length() <= TOLERANCE {
                outcome.closed += 1;
            } else if stretched {
                outcome.stretched += 1;
            } else if starts_placed_line && (landed - origin(next)).length() <= STILL {
                outcome.placed += 1;
            } else {
                outcome.failures.push((
                    page,
                    format!(
                        "the text after {word:?} lands at {landed:?}, not where it started, at {belongs:?}"
                    ),
                ));
            }
        }
    }
}

/// How many glyphs of `before` that draw ink, but those `gone`, are not
/// [`matched`] to one read after.
fn unread(
    before: &TextBlock,
    matched: &[Option<usize>],
    gone: impl Fn(&GlyphRect) -> bool,
) -> usize {
    read_as(before)
        .into_iter()
        .enumerate()
        .filter(|&(i, (_, blank))| matched[i].is_none() && !gone(&before.rects[i]) && !blank)
        .count()
}

/// Check the document `bytes`, or `None` where the codec can't read it.
fn document(bytes: &[u8]) -> Option<Outcome> {
    let pdf = Pdf::open(bytes).ok()?.read(Rebuild::default()).ok()?.pdf;
    let before = pdf.read(Text).ok()?;
    let values: Vec<(u32, Range<usize>)> = before
        .iter()
        .take(PAGES)
        .flat_map(|block| picked(block).into_iter().map(|value| (block.page, value)))
        .collect();
    let mut outcome = Outcome::default();
    if values.is_empty() {
        return Some(outcome);
    }
    let removing: Vec<Detection> = values
        .iter()
        .map(|(page, value)| Detection::new(*page, value.clone()))
        .collect();
    let covering: Vec<Detection> = removing
        .iter()
        .cloned()
        .map(|detection| detection.covering(Color::rgb(0, 0, 0)))
        .collect();
    let (removed, covered) = match (
        redacted(&pdf, &before, &removing),
        redacted(&pdf, &before, &covering),
    ) {
        (Ok(removed), Ok(covered)) => (removed, covered),
        (Err(why), _) | (_, Err(why)) => {
            outcome.failures.push((0, why));
            return Some(outcome);
        }
    };
    for block in before.iter().take(PAGES) {
        let values: Vec<Range<usize>> = values
            .iter()
            .filter(|(page, _)| *page == block.page)
            .map(|(_, value)| value.clone())
            .collect();
        if values.is_empty() {
            continue;
        }
        let (Some(after), Some(covered)) = (
            removed.iter().find(|after| after.page == block.page),
            covered.iter().find(|after| after.page == block.page),
        ) else {
            outcome
                .failures
                .push((block.page, "the page is not read after".into()));
            continue;
        };
        let page = Page {
            before: block,
            after,
            values,
        };
        page.check(&mut outcome);
        let matched = matched(block, covered, |glyph| page.gone(glyph));
        let unmatched = unread(block, &matched, |glyph| page.gone(glyph));
        if unmatched > 0 {
            outcome.failures.push((
                block.page,
                format!("covered, {unmatched} glyphs kept are not read after"),
            ));
        }
        let moved = (0..block.rects.len())
            .filter(|&i| {
                matched[i].is_some_and(|k| {
                    (covered.rects[k].transform.origin() - block.rects[i].transform.origin())
                        .length()
                        > STILL
                })
            })
            .count();
        if moved > 0 {
            outcome
                .failures
                .push((block.page, format!("covered, {moved} glyphs moved")));
        }
    }
    Some(outcome)
}

/// Check every document of `documents`, and fail with what went wrong.
fn check(documents: Vec<PathBuf>) {
    let (mut removed, mut closed, mut placed, mut stretched, mut ended) = (0, 0, 0, 0, 0);
    let (mut unstretched, mut passed_over) = (0, 0);
    let mut failures = Vec::new();
    for path in documents {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(outcome) = document(&fs::read(&path).unwrap()) else {
            passed_over += 1;
            continue;
        };
        removed += outcome.removed;
        closed += outcome.closed;
        placed += outcome.placed;
        stretched += outcome.stretched;
        ended += outcome.ended;
        unstretched += outcome.unstretched;
        let more = outcome.failures.len().saturating_sub(MAX_REPORTED);
        failures.extend(
            outcome
                .failures
                .into_iter()
                .take(MAX_REPORTED)
                .map(|(page, failure)| format!("{name} p{page}: {failure}")),
        );
        if more > 0 {
            failures.push(format!("{name}: and {more} more"));
        }
    }
    println!(
        "{removed} values removed: {closed} closed up, {stretched} on a line stretched to end \
         where it did, {placed} before a cell that kept its place, {ended} ending their line; \
         {unstretched} on a level line left no space to stretch; {passed_over} documents passed \
         over"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(removed > 0, "no value was removed");
}

/// The documents generated into `testdata/corpus` close up every removal.
#[test]
fn generated_documents_close_up_every_removal() {
    check(corpus::generated());
}

/// The documents the corpus fetches close up every removal.
#[test]
#[ignore = "requires the corpus scripts/pdf/fetch-corpus.py fetches"]
fn fetched_documents_close_up_every_removal() {
    check(corpus::fetched());
}

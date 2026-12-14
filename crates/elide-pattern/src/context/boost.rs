//! The context pass: lift each match that has context near it.
//!
//! A match is lifted when its rule's keywords are found near it, or when its
//! anchor sits beside it.

use std::ops::Range;

use elide_core::modality::text::Token;
use elide_core::primitive::{Confidence, LanguageTag};
use hipstr::HipStr;
use unicode_segmentation::UnicodeSegmentation;

use super::compiled::CompiledContext;
use super::matching::{KeywordMatcher, KeywordSet, is_whole_word};
use super::window::{slice_tokens_around, token_span, word_window};
use crate::recognizer::RawMatch;

/// What context reads around the matches of one subject.
pub(crate) struct Surroundings<'a> {
    /// The recognized text the matches' ranges index into.
    pub(crate) text: &'a str,
    /// The tokens a tokenizing enricher produced for `text`, if any.
    pub(crate) tokens: Option<&'a [Token]>,
    /// The call's asserted languages; empty activates every language's list.
    pub(crate) languages: &'a [&'a LanguageTag],
    /// Out-of-band hint texts, each with its index into the subject's hints.
    pub(crate) hints: &'a [(usize, &'a str)],
}

/// One lift applied to a match, for the recognizer to record on its entity.
pub(crate) struct Boost {
    /// Index of the lifted match.
    pub(crate) target: usize,
    /// The match's confidence after the lift.
    pub(crate) confidence: Confidence,
    /// The text that fired: a keyword occurrence, or the anchor's label.
    pub(crate) keyword: HipStr<'static>,
    /// The subject hint the keyword was found in.
    pub(crate) hint: Option<usize>,
    /// Where in the recognized text the keyword was found.
    pub(crate) keyword_range: Option<Range<usize>>,
}

/// The text searched for a match's keywords: the words around it in the
/// recognized text, or a hint.
struct Window<'a> {
    /// The searched text.
    text: &'a str,
    /// The tokens in it; empty when it was segmented by words.
    tokens: &'a [Token],
    /// Its start in the recognized text.
    offset: usize,
}

impl<'a> Window<'a> {
    /// `text`, with the `tokens` in it, starting at `offset` in the recognized
    /// text.
    fn new(text: &'a str, tokens: &'a [Token], offset: usize) -> Self {
        Self {
            text,
            tokens,
            offset,
        }
    }
}

/// One context pass over the matches of one subject.
pub(crate) struct Booster<'a> {
    /// Each rule's compiled context, indexed by a match's `context`.
    pub(crate) contexts: &'a [CompiledContext],
    /// How keywords are found in text.
    pub(crate) matcher: &'a dyn KeywordMatcher,
    /// What the pass reads around the matches.
    pub(crate) around: &'a Surroundings<'a>,
}

/// Where a keyword fired for one match.
struct Found {
    keyword: HipStr<'static>,
    hint: Option<usize>,
    keyword_range: Option<Range<usize>>,
}

/// Lift every match in `matches` its rule's context supports, and return each
/// lift in the order applied.
///
/// Keywords run first, so a match's confidence reflects its own context before
/// it serves as another match's anchor. Anchors then run to a fixpoint, since
/// they can chain: a number lifts a currency beside it, which then clears the
/// floor to lift that number. Each match is lifted at most once by each.
impl Booster<'_> {
    pub(crate) fn boost(&self, matches: &mut [RawMatch]) -> Vec<Boost> {
        let mut boosts = Vec::new();

        for (target, m) in matches.iter_mut().enumerate() {
            let Some(context) = m.context.map(|i| &self.contexts[i]) else {
                continue;
            };
            let Some(found) = self.find_keyword(context, &m.range) else {
                continue;
            };
            let lifted = m.confidence.saturating_add(context.boost.get());
            if lifted == m.confidence {
                continue;
            }
            m.confidence = lifted;
            boosts.push(Boost {
                target,
                confidence: lifted,
                keyword: found.keyword,
                hint: found.hint,
                keyword_range: found.keyword_range,
            });
        }

        let mut anchored = vec![false; matches.len()];
        loop {
            let neighbours: Vec<_> = matches
                .iter()
                .map(|m| (m.label.clone(), m.range.clone(), m.confidence))
                .collect();
            let mut changed = false;
            for (target, m) in matches.iter_mut().enumerate() {
                let Some(context) = m.context.map(|i| &self.contexts[i]) else {
                    continue;
                };
                let Some(anchor) = &context.anchor else {
                    continue;
                };
                if anchored[target] {
                    continue;
                }
                let found =
                    neighbours
                        .iter()
                        .enumerate()
                        .any(|(other, (label, span, confidence))| {
                            other != target
                                && *label == anchor.label
                                && *confidence >= anchor.min_confidence
                                && beside(self.around.text, &m.range, span)
                        });
                if !found {
                    continue;
                }
                anchored[target] = true;
                let lifted = m.confidence.saturating_add(context.boost.get());
                if lifted == m.confidence {
                    continue;
                }
                m.confidence = lifted;
                changed = true;
                boosts.push(Boost {
                    target,
                    confidence: lifted,
                    keyword: anchor.label.as_str().into(),
                    hint: None,
                    keyword_range: None,
                });
            }
            if !changed {
                break;
            }
        }

        boosts
    }

    /// The first of `context`'s active keywords found in the words around
    /// `range`, or failing that in a hint.
    fn find_keyword(&self, context: &CompiledContext, range: &Range<usize>) -> Option<Found> {
        let window = self.window(range);
        let in_text = context
            .active_keywords(self.around.languages)
            .filter_map(|keywords| self.first_hit(context, &window, keywords))
            .min_by_key(|hit| hit.start);
        if let Some(hit) = in_text {
            return Some(Found {
                keyword: HipStr::from(&window.text[hit.clone()]),
                hint: None,
                keyword_range: Some(window.offset + hit.start..window.offset + hit.end),
            });
        }

        self.around.hints.iter().find_map(|&(hint, text)| {
            let window = Window::new(text, &[], 0);
            let hit = context
                .active_keywords(self.around.languages)
                .find_map(|keywords| self.first_hit(context, &window, keywords))?;
            Some(Found {
                keyword: HipStr::from(&text[hit]),
                hint: Some(hint),
                keyword_range: None,
            })
        })
    }

    /// The first occurrence of `keywords` in `window` that satisfies the rule's
    /// word-boundary policy.
    fn first_hit(
        &self,
        context: &CompiledContext,
        window: &Window<'_>,
        keywords: &KeywordSet,
    ) -> Option<Range<usize>> {
        self.matcher
            .matches(window.text, window.tokens, keywords)
            .into_iter()
            .find(|hit| !context.word_boundary || is_whole_word(window.text, hit))
    }

    /// The text around `range` searched for keywords. Uses the token stream
    /// when tokens reach the match, and Unicode word segmentation of the text
    /// otherwise.
    fn window(&self, range: &Range<usize>) -> Window<'_> {
        let tokens = self
            .around
            .tokens
            .map(|tokens| slice_tokens_around(tokens, range.clone()))
            .unwrap_or_default();
        if tokens.is_empty() {
            let (text, offset) = word_window(self.around.text, range.clone());
            Window::new(text, &[], offset)
        } else {
            let (text, offset) = token_span(self.around.text, tokens, range.clone());
            Window::new(text, tokens, offset)
        }
    }
}

/// Whether `a` and `b` sit beside each other in `text`: they overlap or touch,
/// or only spaces and punctuation lie between them.
///
/// An anchor is adjacency evidence (`$ 1,635`, `5000 USD`), so a neighbour a
/// word or more away does not count: in a table read row by row, the `$` of
/// one row's amount is not evidence for the bare number below it.
fn beside(text: &str, a: &Range<usize>, b: &Range<usize>) -> bool {
    let gap = a.end.min(b.end)..a.start.max(b.start);
    text.get(gap)
        .is_none_or(|gap| gap.unicode_words().next().is_none())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use elide_core::audit::recognition::PatternRule;
    use elide_core::entity::LabelRef;

    use super::*;
    use crate::context::matching::SubstringMatcher;
    use crate::context::{Anchor, RuleContext};

    fn keywords(terms: &[&str]) -> RuleContext {
        RuleContext::from(terms.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>())
    }

    fn anchored(label: &str, min_confidence: f32) -> RuleContext {
        RuleContext {
            anchor: Some(Anchor {
                label: label.to_owned(),
                min_confidence: Some(min_confidence),
            }),
            ..RuleContext::default()
        }
    }

    fn compile(declared: &RuleContext) -> CompiledContext {
        CompiledContext::compile(declared, &[])
            .unwrap()
            .expect("context declares something")
    }

    fn raw(label: &str, range: Range<usize>, score: f32, context: Option<usize>) -> RawMatch {
        let score = Confidence::new(score).unwrap();
        RawMatch {
            label: LabelRef::new(label),
            score,
            confidence: score,
            range,
            rule: PatternRule::default(),
            context,
        }
    }

    /// `text` with no tokens, asserted languages, or hints.
    fn around(text: &str) -> Surroundings<'_> {
        Surroundings {
            text,
            tokens: None,
            languages: &[],
            hints: &[],
        }
    }

    fn run(
        around: &Surroundings<'_>,
        matches: &mut [RawMatch],
        contexts: &[CompiledContext],
    ) -> Vec<Boost> {
        let booster = Booster {
            contexts,
            matcher: &SubstringMatcher,
            around,
        };
        booster.boost(matches)
    }

    #[test]
    fn a_keyword_in_the_window_lifts_the_match() {
        let contexts = [compile(&keywords(&["social security"]))];
        //          0         1         2
        //          012345678901234567890123456
        let text = "Social Security 123-45-6789";
        let mut matches = [raw("ssn", 16..27, 0.5, Some(0))];
        let boosts = run(&around(text), &mut matches, &contexts);

        assert_eq!(matches[0].confidence, Confidence::new(0.85).unwrap());
        assert_eq!(boosts.len(), 1);
        // The text that fired, as written, and where it sits.
        assert_eq!(boosts[0].keyword, "Social Security");
        assert_eq!(boosts[0].keyword_range, Some(0..15));
    }

    #[test]
    fn no_keyword_leaves_the_match_alone() {
        let contexts = [compile(&keywords(&["social security"]))];
        let mut matches = [raw("ssn", 14..25, 0.5, Some(0))];
        let boosts = run(
            &around("the number is 123-45-6789"),
            &mut matches,
            &contexts,
        );

        assert_eq!(matches[0].confidence, Confidence::new(0.5).unwrap());
        assert!(boosts.is_empty());
    }

    #[test]
    fn a_rules_keywords_lift_only_its_own_matches() {
        // Two rules emit the same label; only the first declares "ssn".
        let contexts = [compile(&keywords(&["ssn"]))];
        let text = "SSN 123-45-6789 or 987-65-4329";
        let mut matches = [
            raw("government_id", 4..15, 0.5, Some(0)),
            raw("government_id", 19..30, 0.5, None),
        ];
        run(&around(text), &mut matches, &contexts);

        assert!(matches[0].confidence.get() > 0.5);
        assert_eq!(matches[1].confidence, Confidence::new(0.5).unwrap());
    }

    #[test]
    fn a_match_is_lifted_once_however_many_keywords_fire() {
        let mut lists = HashMap::new();
        lists.insert("en".parse().unwrap(), vec!["card".to_owned()]);
        lists.insert("es".parse().unwrap(), vec!["tarjeta".to_owned()]);
        let contexts = [compile(&RuleContext {
            languages: lists,
            ..RuleContext::default()
        })];
        let mut matches = [raw("payment_card", 13..17, 0.3, Some(0))];
        let boosts = run(&around("card tarjeta 4111"), &mut matches, &contexts);

        assert_eq!(boosts.len(), 1);
        assert_eq!(matches[0].confidence, Confidence::new(0.65).unwrap());
    }

    #[test]
    fn a_keyword_in_a_hint_lifts_the_match() {
        let contexts = [compile(&keywords(&["ssn"]))];
        let mut matches = [raw("ssn", 0..11, 0.5, Some(0))];
        // The subject's first hint had no text; the index still points at the
        // second.
        let boosts = run(
            &Surroundings {
                hints: &[(1, "ssn")],
                ..around("123-45-6789")
            },
            &mut matches,
            &contexts,
        );

        assert_eq!(matches[0].confidence, Confidence::new(0.85).unwrap());
        assert_eq!(boosts[0].hint, Some(1));
        assert!(boosts[0].keyword_range.is_none());
    }

    #[test]
    fn an_anchor_beside_the_match_lifts_it() {
        let contexts = [compile(&anchored("currency", 0.35))];
        let mut matches = [
            raw("monetary_amount", 0..4, 0.1, Some(0)),
            raw("currency", 5..8, 0.5, None),
        ];
        let boosts = run(&around("5000 USD ok"), &mut matches, &contexts);

        assert!(matches[0].confidence.get() > 0.1);
        assert_eq!(matches[1].confidence, Confidence::new(0.5).unwrap());
        assert_eq!(boosts[0].keyword, "currency");
        assert!(boosts[0].hint.is_none() && boosts[0].keyword_range.is_none());
    }

    #[test]
    fn an_anchor_across_punctuation_lifts_the_match() {
        let contexts = [compile(&anchored("currency", 0.35))];
        let mut matches = [
            raw("monetary_amount", 3..8, 0.1, Some(0)),
            raw("currency", 0..1, 0.5, None),
        ];
        run(&around("$ (1,635)"), &mut matches, &contexts);

        assert!(matches[0].confidence.get() > 0.1);
    }

    #[test]
    fn an_anchor_a_word_away_does_not_lift() {
        // A table read row by row: the `$` of the row above is a few words
        // before the per-share figure, but not beside it.
        let contexts = [compile(&anchored("currency", 0.35))];
        //          0         1         2
        //          0123456789012345678901234
        let text = "$ 1,380 Per share 2.36";
        let mut matches = [
            raw("monetary_amount", 2..7, 0.3, Some(0)),
            raw("currency", 0..1, 0.5, None),
            raw("monetary_amount", 18..22, 0.2, Some(0)),
        ];
        run(&around(text), &mut matches, &contexts);

        assert!(matches[0].confidence.get() > 0.3);
        assert_eq!(matches[2].confidence, Confidence::new(0.2).unwrap());
    }

    #[test]
    fn an_anchor_below_its_floor_does_not_lift() {
        let contexts = [compile(&anchored("currency", 0.35))];
        let mut matches = [
            raw("monetary_amount", 0..4, 0.1, Some(0)),
            raw("currency", 5..8, 0.3, None),
        ];
        run(&around("2010 ADA xx"), &mut matches, &contexts);

        assert_eq!(matches[0].confidence, Confidence::new(0.1).unwrap());
    }

    #[test]
    fn anchors_chain_to_a_fixpoint() {
        // A weak number lifts the currency (low floor), which then clears the
        // number's floor and lifts it in turn.
        let contexts = [
            compile(&anchored("currency", 0.35)),
            compile(&anchored("monetary_amount", 0.1)),
        ];
        let mut matches = [
            raw("monetary_amount", 0..4, 0.1, Some(0)),
            raw("currency", 5..8, 0.3, Some(1)),
        ];
        run(&around("5000 USD ok"), &mut matches, &contexts);

        assert!(matches[1].confidence.get() > 0.3);
        assert!(matches[0].confidence.get() > 0.1);
    }
}

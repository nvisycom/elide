//! The text prompt [`DefaultPrompt`]'s [`Prompt<Text>`] impl renders.
//!
//! [`DefaultPrompt`]: super::DefaultPrompt
//! [`Prompt<Text>`]: super::Prompt

use elide_core::modality::text::Text;
use elide_core::recognition::{Context, Subject};

use super::target_labels_block;

/// The user prompt for the text detect pass over `subject`: its text, the
/// labels `ctx` targets in the subject's language, and the caller's tags.
pub(super) fn text_prompt(subject: &Subject<Text>, ctx: &Context<'_>) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "Detect every sensitive entity in the following text. \
         Return a JSON object with an \"entities\" key whose value is an array of \
         candidates. Each candidate has keys: value, description, label, \
         confidence, context, coreference.",
    );
    prompt.push_str("\n\n---\n");
    prompt.push_str(subject.data().text.as_str());
    prompt.push_str("\n---");

    let labels = ctx.target_label_defs();
    prompt.push_str(&target_labels_block(
        &labels,
        ctx.languages(subject).primary(),
    ));

    let tags = ctx.tags();
    if !tags.is_empty() {
        let tags = tags.join(", ");
        prompt.push_str(&format!(
            "\n\nDocument context tags (adjust sensitivity to \
             domain-specific terms accordingly): {tags}."
        ));
    }

    prompt
}

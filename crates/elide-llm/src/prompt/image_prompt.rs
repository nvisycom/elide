//! The image prompt [`DefaultPrompt`]'s [`Prompt<Image>`] impl renders.
//!
//! [`DefaultPrompt`]: super::DefaultPrompt
//! [`Prompt<Image>`]: super::Prompt

use elide_core::recognition::{Context, Subject};
use elide_image::modality::Image;

use super::target_labels_block;

/// The user prompt for the image detect pass over `subject`: the labels `ctx`
/// targets in the subject's language, and the caller's tags. The image itself
/// travels beside the prompt.
pub(super) fn image_prompt(subject: &Subject<Image>, ctx: &Context<'_>) -> String {
    let mut prompt = String::from(
        "Find every sensitive entity visible in the attached image. \
         Draw a tight bounding box around each. Return a JSON object \
         with an \"entities\" key whose value is an array of detections.",
    );

    let labels = ctx.target_label_defs();
    prompt.push_str(&target_labels_block(
        &labels,
        ctx.languages(subject).primary(),
    ));

    let tags = ctx.tags();
    if !tags.is_empty() {
        let tags = tags.join(", ");
        prompt.push_str(&format!(
            "\n\nDocument context tags (adjust sensitivity to domain-specific \
             visual content accordingly): {tags}."
        ));
    }

    prompt
}

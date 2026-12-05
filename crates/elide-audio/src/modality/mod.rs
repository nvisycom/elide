//! [`Audio`] modality: audio content addressed by time ranges.

mod data;
mod format;
mod location;
mod replacement;
mod transcription;

use std::ops::Range;

use elide_core::modality::{Modality, TextRecognizable};

pub use self::data::AudioData;
pub use self::format::AudioFormat;
pub use self::location::AudioLocation;
pub use self::replacement::{AudioReplacement, Waveform};
pub use self::transcription::{TranscriptSegment, TranscriptWord, Transcription};

/// The audio modality: clips located by time span, redacted acoustically.
///
/// Data is [`AudioData`], locations are [`AudioLocation`] time ranges, and
/// replacements are [`AudioReplacement`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "The audio modality: clips located by time span, redacted acoustically."
    )
)]
pub struct Audio;

impl Modality for Audio {
    type Artifact = Transcription;
    type Data = AudioData;
    type Location = AudioLocation;
    type Replacement = AudioReplacement;

    const NAME: &'static str = "audio";
}

impl TextRecognizable for Audio {
    /// The transcript text a recognizer inspects: the [`Transcription`] an
    /// enricher stamped onto the call, or [`None`] when the clip was never
    /// transcribed (no artifact), so a recognizer skips it rather than scanning
    /// an empty string.
    fn as_text<'a>(_data: &'a AudioData, artifact: Option<&'a Transcription>) -> Option<&'a str> {
        artifact.map(Transcription::text)
    }

    /// Resolve a transcript byte `range` to the audio time it was spoken in.
    ///
    /// Unlike the byte-based text modalities, audio's location is a time
    /// span, so `locate` resolves `range` immediately against the
    /// [`Transcription`]'s word timings rather than deferring to a lift.
    /// Returns `None` when the range resolves to nothing (an empty transcript,
    /// or out of bounds), there is no time span to address, so the caller
    /// drops the match.
    fn locate(
        range: Range<usize>,
        _data: &AudioData,
        artifact: Option<&Transcription>,
    ) -> Option<AudioLocation> {
        // No transcript, an empty one, or a range no segment covers: nothing to
        // address. `resolve` yields the time span *and* the speaker (when
        // diarized).
        artifact?.resolve(range)
    }
}

// These tests build a real [`AudioData`] via the `fixtures` module (with `wav`
// for the fixture encoder).
#[cfg(all(test, feature = "fixtures", feature = "wav"))]
mod tests {
    use elide_core::recognition::Subject;

    use super::{TranscriptSegment, TranscriptWord, *};
    use crate::fixtures;
    use crate::primitive::TimeSpan;

    #[test]
    fn as_text_is_none_without_a_transcript() {
        let subject = Subject::<Audio>::new(fixtures::blank_audio_data());
        assert_eq!(Audio::as_text(subject.data(), subject.artifact()), None);
    }

    /// A subject whose artifact carries the phone-number transcript.
    fn phone_subject() -> Subject<Audio> {
        let segment =
            TranscriptSegment::new(TimeSpan::from_millis(0, 1_800), "Call Alice at 555-1234")
                .with_words(vec![TranscriptWord::new(
                    TimeSpan::from_millis(1_100, 1_800),
                    "555-1234",
                )]);
        Subject::new(fixtures::blank_audio_data()).with_artifact(Transcription::new(vec![segment]))
    }

    #[test]
    fn as_text_reads_the_transcript_artifact() {
        let subject = phone_subject();
        assert_eq!(
            Audio::as_text(subject.data(), subject.artifact()),
            Some("Call Alice at 555-1234")
        );
    }

    #[test]
    fn locate_resolves_a_transcript_range_to_audio_time() {
        let subject = phone_subject();
        // "555-1234" is at bytes 14..22.
        let loc =
            Audio::locate(14..22, subject.data(), subject.artifact()).expect("range resolves");
        assert_eq!(loc.span.start_millis(), 1_100);
        assert_eq!(loc.span.end_millis(), 1_800);
    }

    #[test]
    fn locate_without_transcript_is_none() {
        let subject = Subject::<Audio>::new(fixtures::blank_audio_data());
        // No transcript: the range can't be placed, so no location.
        assert!(Audio::locate(0..5, subject.data(), subject.artifact()).is_none());
    }
}

//! A DOCX detection's source references index its parts as given: slicing the
//! upload at one reads the value detected, whatever decode sanitized away
//! before it.

use elide::codec::FormatRegistry;
use elide::content::HiddenContentPolicy;
use elide::entity::builtins;
use elide::modality::text::Text;
use elide::{PartId, Result};
use elide_office::test_util::read_text_part;

use super::{BODY_PART, FIXTURE};
use crate::support::orchestrator::{TestOrchestrator, build_anonymizer, default_text_analyzer};

const PHONE: &str = "+1 (415) 555-0142";

#[tokio::test]
async fn a_detected_reference_slices_the_part_as_given() -> Result<()> {
    let registry = FormatRegistry::with_builtin();
    let orchestrator = TestOrchestrator::bare()
        .with_registry(registry.clone())
        .with_text(default_text_analyzer()?, build_anonymizer::<Text>())
        .build();
    let mut document = registry
        .decode(FIXTURE.source, "docx", &HiddenContentPolicy::default())
        .await?;
    let report = orchestrator.analyze(&mut document).await?.report;
    let given = read_text_part(FIXTURE.source, BODY_PART);
    let entities = report.parts().get::<Text>(&PartId::root())?.entities();

    let phone = entities
        .iter()
        .find(|entity| *entity.label() == builtins::PHONE_NUMBER.to_ref())
        .expect("the phone number is detected");
    let [reference] = phone.location().source_refs() else {
        panic!("the phone number is one run of text");
    };
    assert_eq!(&given[reference.range.clone()], PHONE);

    // Every reference into the body reads text, never markup.
    let body = entities
        .iter()
        .flat_map(|entity| entity.location().source_refs())
        .filter(|reference| reference.part.as_deref() == Some(BODY_PART));
    for reference in body {
        let read = &given[reference.range.clone()];
        assert!(
            !read.contains(['<', '>']),
            "{:?} reads {read:?}",
            reference.range
        );
    }
    Ok(())
}

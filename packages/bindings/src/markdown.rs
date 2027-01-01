#[derive(uniffi::Record)]
pub struct TranscriptMarkdownPreparation {
    pub source: String,
    pub marker: String,
}

#[uniffi::export]
pub fn prepare_transcript_markdown(source: String) -> Option<TranscriptMarkdownPreparation> {
    let prepared = velune_markdown::prepare(&source)?;
    Some(TranscriptMarkdownPreparation {
        source: prepared.source,
        marker: prepared.marker.to_string(),
    })
}

//! CSV loader: decode bytes to text, auto-detect the delimiter, parse rows
//! into a [`CsvHandler`], and strip the terminal control sequences in each
//! cell ([`control`]).
//!
//! [`control`]: crate::control

use csv::{ReaderBuilder, StringRecord};
use elide_codec::content::{Charset, ContentData};
use elide_codec::{Decoded, DocumentLoader};
use elide_core::redaction::HiddenContentPolicy;
use elide_core::{Error, Result};

use super::handler::{CsvData, CsvHandler};
use crate::loaded::Loaded;

/// Loader for delimited text. Parses with the [`csv`] crate, treating the
/// first row as headers and auto-detecting the field delimiter unless one
/// is set. Produces one leaf document per input.
#[derive(Debug)]
pub(crate) struct CsvLoader {
    /// Whether the first row is a header row. Defaults to `true`.
    has_headers: bool,
    /// Field delimiter; `None` auto-detects.
    delimiter: Option<u8>,
}

impl CsvLoader {
    /// A loader with explicit options: `has_headers` chooses whether the first
    /// row is the header, `delimiter` sets the field separator (`None`
    /// auto-detects).
    pub(crate) fn new(has_headers: bool, delimiter: Option<u8>) -> Self {
        Self {
            has_headers,
            delimiter,
        }
    }

    /// The handler over `content`'s rows, each cell without its terminal
    /// control sequences ([`control`]).
    ///
    /// [`control`]: crate::control
    pub(crate) fn load(&self, content: ContentData) -> Result<Loaded<CsvHandler>> {
        let (text, charset) = Charset::read(&content, None)?;
        let trailing_newline = text.ends_with('\n');
        let delimiter = self.delimiter.unwrap_or_else(|| detect_delimiter(&text));

        let mut reader = ReaderBuilder::new()
            .has_headers(false)
            .delimiter(delimiter)
            .flexible(true)
            .from_reader(text.as_bytes());
        let mut record = StringRecord::new();
        let mut records: Vec<Vec<String>> = Vec::new();
        let mut crlf = false;
        while reader
            .read_record(&mut record)
            .map_err(|e| Error::malformed(format!("CSV record: {e}")))?
        {
            if records.is_empty() {
                // The line ending is the one closing the first record, not a
                // line break inside a quoted field. The reader stops inside
                // that ending or just past it.
                let bytes = text.as_bytes();
                let end = usize::try_from(reader.position().byte()).unwrap_or(bytes.len());
                let around =
                    &bytes[end.saturating_sub(2).min(bytes.len())..(end + 1).min(bytes.len())];
                crlf = around.windows(2).any(|pair| pair == b"\r\n");
            }
            records.push(record.iter().map(String::from).collect());
        }
        let mut records = records.into_iter();
        let headers = self.has_headers.then(|| records.next().unwrap_or_default());
        let rows = records.collect();

        let mut data = CsvData {
            headers,
            rows,
            delimiter,
            trailing_newline,
            crlf,
        };
        let removed = data.strip_controls();
        Ok(Loaded::new(CsvHandler::new(data), removed, charset))
    }
}

impl Default for CsvLoader {
    /// A header row and an auto-detected delimiter.
    fn default() -> Self {
        Self::new(true, None)
    }
}

impl DocumentLoader for CsvLoader {
    /// Terminal control sequences are always stripped: they are undisplayed
    /// content, which no policy chooses for.
    async fn decode(&self, content: ContentData, _policy: HiddenContentPolicy) -> Result<Decoded> {
        Ok(self.load(content)?.into_decoded())
    }
}

/// Guess the field delimiter from the first few lines.
///
/// Scores each candidate by how consistently it appears across lines
/// (every row of a real delimited file has the same field count), then by
/// total occurrences. Defaults to a comma when nothing stands out.
fn detect_delimiter(text: &str) -> u8 {
    const CANDIDATES: [u8; 4] = *b",\t;|";
    let lines: Vec<&str> = text.lines().take(5).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return b',';
    }
    CANDIDATES
        .into_iter()
        .map(|delim| {
            let counts: Vec<usize> = lines
                .iter()
                .map(|l| l.bytes().filter(|&b| b == delim).count())
                .collect();
            let min = counts.iter().copied().min().unwrap_or(0);
            let total: usize = counts.iter().sum();
            // Prefer a delimiter that appears in every line (min > 0),
            // ranking by that floor then by total volume.
            (delim, min, total)
        })
        .filter(|&(_, min, _)| min > 0)
        .max_by(|a, b| a.1.cmp(&b.1).then(a.2.cmp(&b.2)))
        .map(|(delim, _, _)| delim)
        .unwrap_or(b',')
}

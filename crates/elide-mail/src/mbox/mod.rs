//! mbox: a mailbox of messages, each opened by a `From ` separator line and
//! read as an [EML](crate::eml_format) blob of its own.
//!
//! A line of a message that would read as a separator is quoted with a `>`
//! (mboxrd); the quoting is taken off for the message and put back on encode,
//! so a mailbox written back unchanged is the same bytes. The separator's
//! envelope sender and delivery date are routing metadata: under
//! [`KeepOnlyEssential`] each separator is written as a neutral one, and
//! otherwise each envelope sender is read as a labelled field.
//!
//! [`KeepOnlyEssential`]: elide_core::redaction::Disposition::KeepOnlyEssential

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bytes::Bytes;
use elide_codec::content::ContentData;
use elide_codec::extract::{ExtractStream, ExtractedItem, ItemFlag, Passage, SourceAddresser};
use elide_codec::{
    Blob, Decoded, DocumentLoader, EncodeContext, Format, FormatId, LocalId, Native, StreamMut,
    StrippedContent,
};
use elide_core::entity::builtins;
use elide_core::modality::text::Text;
use elide_core::redaction::{HiddenContent, HiddenContentKind, HiddenContentPolicy};
use elide_core::{Error, Result};

use crate::encoding::{self, LineEnding};

/// Stable [`FormatId`] for the mbox codec.
pub const FORMAT_ID: FormatId = FormatId::new("elide.mail.mbox");

/// The mbox [`Format`], resolved by `.mbox` and `application/mbox`.
pub fn format() -> Format {
    Format::with_document_loader(FORMAT_ID, MboxLoader)
        .with_extensions(["mbox"])
        .with_content_types(["application/mbox"])
}

/// What opens a message.
const SEPARATOR: &[u8] = b"From ";

/// The separator a message is written under when its envelope is stripped.
const NEUTRAL: &str = "From MAILER-DAEMON Thu Jan  1 00:00:00 1970";

/// The id of a mailbox's envelope stream.
const ENVELOPES_ID: &str = "envelopes";

/// An envelope [`ExtractedItem`].
type EnvelopeItem = ExtractedItem<EnvelopeSender>;

/// Where an envelope sender is: the message whose separator it is in, and
/// what it read as there.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EnvelopeSender {
    /// The message's index.
    message: usize,
    /// The sender as read.
    read: String,
}

/// The envelope senders address nothing in the source: a changed one is
/// written into its separator again.
#[derive(Debug, Default)]
struct EnvelopeAddresser;

impl SourceAddresser<EnvelopeSender> for EnvelopeAddresser {}

/// One message of a mailbox.
#[derive(Debug)]
struct Message {
    /// Its blob's id.
    id: LocalId,
    /// Its separator line, without the line break.
    separator: String,
    /// The line break after the separator.
    le: LineEnding,
    /// The message, its quoting taken off.
    content: Bytes,
    /// The blank line mbox puts between messages, if one follows it.
    trailer: Option<LineEnding>,
}

/// A decoded mailbox.
struct MboxDocument {
    /// The space before its first separator.
    prefix: Vec<u8>,
    /// Its messages, in order.
    messages: Vec<Message>,
    /// Their envelope senders, when the policy keeps them.
    envelopes: ExtractStream<EnvelopeSender>,
    /// Whether the policy keeps the envelopes; else each is written neutral.
    keep_envelopes: bool,
}

impl MboxDocument {
    /// The mailbox `raw`, its envelopes kept when `keep` says so.
    ///
    /// A mailbox of space alone, as one whose every message was removed is
    /// written, holds no message.
    fn read(raw: &[u8], keep: bool) -> Result<(Self, Vec<Blob>)> {
        let starts = separators(raw);
        let first = match starts.first() {
            Some(&first) => first,
            None if raw.iter().all(u8::is_ascii_whitespace) => raw.len(),
            None => {
                return Err(Error::malformed(
                    "the content is not an mbox: it has no `From ` line",
                ));
            }
        };
        let prefix = &raw[..first];
        if !prefix.iter().all(u8::is_ascii_whitespace) {
            return Err(Error::malformed(
                "the mbox has content before its first `From ` line",
            ));
        }
        let mut messages = Vec::with_capacity(starts.len());
        for (i, &start) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(raw.len());
            messages.push(message(raw, start..end, i)?);
        }
        let items = if keep {
            messages
                .iter()
                .enumerate()
                .filter_map(|(i, message)| {
                    let sender = sender(&message.separator)?.to_owned();
                    Some(ExtractedItem {
                        address: EnvelopeSender {
                            message: i,
                            read: sender.clone(),
                        },
                        value: sender,
                        hints: Vec::new(),
                        passage: Passage::Start,
                        flag: Some(ItemFlag::new(
                            builtins::EMAIL_ADDRESS.to_ref(),
                            HiddenContentKind::Metadata,
                        )),
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        let blobs = messages
            .iter()
            .map(|message| Blob::new(message.id.clone(), message.content.clone(), "eml"))
            .collect();
        let doc = Self {
            prefix: prefix.to_vec(),
            messages,
            envelopes: ExtractStream::new(FORMAT_ID, items, EnvelopeAddresser),
            keep_envelopes: keep,
        };
        Ok((doc, blobs))
    }

    /// The separator `message` is written under, its envelope sender read
    /// as `envelope` if the policy kept it.
    fn separator<'m>(&self, message: &'m Message, envelope: Option<&EnvelopeItem>) -> Cow<'m, str> {
        if !self.keep_envelopes {
            return Cow::Borrowed(NEUTRAL);
        }
        let Some(item) = envelope.filter(|item| item.value != item.address.read) else {
            return Cow::Borrowed(&message.separator);
        };
        let Some(span) = sender_span(&message.separator) else {
            return Cow::Borrowed(&message.separator);
        };
        // The sender is one word of the line: an address holding space (a
        // quoted local part may) would spill into the date after it.
        let sender = match encoding::as_address(&item.value) {
            sender if sender.contains(char::is_whitespace) => {
                Cow::Owned(encoding::stand_in(&item.value))
            }
            sender => sender,
        };
        let mut separator = message.separator.clone();
        separator.replace_range(span, &sender);
        Cow::Owned(separator)
    }
}

/// Where each separator line of `raw` starts.
fn separators(raw: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if raw.starts_with(SEPARATOR) {
        out.push(0);
    }
    let mut at = 0;
    while let Some(found) = raw[at..]
        .windows(SEPARATOR.len() + 1)
        .position(|w| w[0] == b'\n' && &w[1..] == SEPARATOR)
    {
        out.push(at + found + 1);
        at += found + 1;
    }
    out
}

/// The message `index` of the mailbox, at `range` of `raw`.
fn message(raw: &[u8], range: Range<usize>, index: usize) -> Result<Message> {
    let bytes = &raw[range];
    let line_end = bytes
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| Error::malformed("an mbox separator line does not end"))?;
    let le = LineEnding::of(bytes);
    let separator = &bytes[..line_end + 1 - le.as_bytes().len()];
    let separator = String::from_utf8(separator.to_vec())
        .map_err(|_| Error::malformed("an mbox separator line is not UTF-8"))?;
    let rest = &bytes[line_end + 1..];
    // The blank line mbox puts between messages; one closing a message of
    // headers alone is the message's own.
    let trailer = [LineEnding::Crlf, LineEnding::Lf]
        .into_iter()
        .find(|le| rest.ends_with(&le.as_bytes().repeat(2)))
        .filter(|le| rest.strip_suffix(le.as_bytes()).is_some_and(has_blank_line));
    let content = trailer
        .and_then(|le| rest.strip_suffix(le.as_bytes()))
        .unwrap_or(rest);
    Ok(Message {
        id: LocalId::new(format!("message-{}.eml", index + 1)),
        separator,
        le,
        content: Bytes::from(unquote(content)),
        trailer,
    })
}

/// The blank line to write after the changed message `body` so it reads
/// back as written: the line ending it ends in, when a reader would take
/// one off it ([`message`]), as it does a blank line written between
/// messages (`spaced`, as the message was read).
fn closing(body: &[u8], spaced: bool) -> Option<LineEnding> {
    let le = if body.ends_with(b"\r\n") {
        LineEnding::Crlf
    } else {
        LineEnding::Lf
    };
    let taken = spaced || body.ends_with(&le.as_bytes().repeat(2));
    (body.ends_with(b"\n") && taken && has_blank_line(body)).then_some(le)
}

/// Whether `content` holds a blank line, which ends a message's header block.
fn has_blank_line(content: &[u8]) -> bool {
    content.windows(2).any(|pair| pair == b"\n\n")
        || content.windows(3).any(|triple| triple == b"\n\r\n")
}

/// Where the envelope sender of `separator` is: the word after `From `.
fn sender_span(separator: &str) -> Option<Range<usize>> {
    let rest = separator.strip_prefix("From ")?;
    let start = separator.len() - rest.trim_start().len();
    let len = separator[start..]
        .find(char::is_whitespace)
        .unwrap_or(separator.len() - start);
    (len > 0).then_some(start..start + len)
}

/// The envelope sender of `separator`.
fn sender(separator: &str) -> Option<&str> {
    sender_span(separator).map(|span| &separator[span])
}

/// Whether `line` is quoted or would read as a separator: `>`s, then `From `.
fn is_from_line(line: &[u8]) -> bool {
    let quotes = line.iter().take_while(|&&b| b == b'>').count();
    line[quotes..].starts_with(SEPARATOR)
}

/// `content` with one `>` taken off each quoted `From ` line.
fn unquote(content: &[u8]) -> Vec<u8> {
    each_line(content, |line, out| {
        let quoted = line.first() == Some(&b'>') && is_from_line(line);
        out.extend_from_slice(if quoted { &line[1..] } else { line });
    })
}

/// `content` with a `>` put on each line that would read as a separator or is
/// quoted.
fn quote(content: &[u8]) -> Vec<u8> {
    each_line(content, |line, out| {
        if is_from_line(line) {
            out.push(b'>');
        }
        out.extend_from_slice(line);
    })
}

/// `content` with each of its lines (its line break included) written by
/// `write`.
fn each_line(content: &[u8], mut write: impl FnMut(&[u8], &mut Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len());
    for line in content.split_inclusive(|&b| b == b'\n') {
        write(line, &mut out);
    }
    out
}

impl Native for MboxDocument {
    fn streams(&mut self) -> Vec<(LocalId, StreamMut<'_>)> {
        vec![(
            LocalId::new(ENVELOPES_ID),
            StreamMut::new::<Text, _>(&mut self.envelopes),
        )]
    }

    fn encode(&self, context: EncodeContext<'_>) -> Result<ContentData> {
        let blobs: HashMap<&LocalId, &[u8]> = context
            .blobs
            .iter()
            .map(|blob| (&blob.id, blob.content.as_bytes()))
            .collect();
        let removed: HashSet<&LocalId> = context.removed.iter().collect();
        let envelopes: HashMap<usize, &EnvelopeItem> = self
            .envelopes
            .items()
            .iter()
            .map(|item| (item.address.message, item))
            .collect();
        let mut kept = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| !removed.contains(&message.id))
            .peekable();
        let mut out = self.prefix.clone();
        while let Some((i, message)) = kept.next() {
            let content = blobs.get(&message.id).copied().unwrap_or(&message.content);
            let separator = self.separator(message, envelopes.get(&i).copied());
            out.extend_from_slice(separator.as_bytes());
            out.extend_from_slice(message.le.as_bytes());
            let mut body = quote(content);
            // A separator must open a line of its own; a last message ends as
            // it was read.
            let follows = kept.peek().is_some();
            if !content.is_empty()
                && !content.ends_with(b"\n")
                && (follows || message.content.ends_with(b"\n"))
            {
                body.extend_from_slice(message.le.as_bytes());
            }
            let trailer = if content == message.content {
                message.trailer
            } else {
                closing(&body, message.trailer.is_some())
            };
            out.extend_from_slice(&body);
            if let Some(trailer) = trailer {
                out.extend_from_slice(trailer.as_bytes());
            }
        }
        Ok(ContentData::new(out.into()))
    }

    /// Every message is checked as its own document; the mailbox itself
    /// carries nothing hidden besides its envelopes, which encode writes as
    /// the policy says.
    fn validate(&self, _output: &ContentData) -> Result<()> {
        Ok(())
    }
}

/// Loader for mailboxes. Produces one document per mailbox, each message a
/// blob read as EML.
#[derive(Debug, Clone, Copy, Default)]
struct MboxLoader;

impl DocumentLoader for MboxLoader {
    async fn decode(&self, content: ContentData, policy: HiddenContentPolicy) -> Result<Decoded> {
        let keep = policy.metadata.treats_as_content();
        let (native, blobs) = MboxDocument::read(content.as_bytes(), keep)?;
        let mut stripped = StrippedContent::new();
        if !keep {
            stripped.record(HiddenContent::Routing, None, native.messages.len());
        }
        Ok(Decoded::new(native, blobs).with_stripped(stripped))
    }
}

#[cfg(test)]
mod tests;

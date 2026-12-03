//! Content containers: the raw bytes a codec decodes and re-encodes.
//!
//! - [`ContentData`]: raw bytes plus the helpers a stream needs (byte access,
//!   text decoding).
//! - [`Charset`]: the charset a text format's bytes are in, read and written
//!   back.

mod charset;
mod content_data;

pub use self::charset::{Charset, CharsetSource, charset_param};
pub use self::content_data::ContentData;

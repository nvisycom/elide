//! Byte-level helpers for checking output that is not UTF-8.

/// Where `needle` first starts in `haystack`.
pub fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Whether `haystack` holds `needle`.
pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    find(haystack, needle).is_some()
}

/// `text` in UTF-16LE, as a little-endian UTF-16 document writes it.
pub fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The UTF-16LE `bytes`, after their byte-order mark, as text.
pub fn from_utf16le(bytes: &[u8]) -> String {
    let body = bytes
        .strip_prefix(b"\xFF\xFE")
        .expect("a UTF-16LE byte-order mark");
    let (pairs, odd) = body.as_chunks::<2>();
    assert!(odd.is_empty(), "UTF-16 ending in half a code unit");
    let units: Vec<u16> = pairs.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    String::from_utf16(&units).expect("UTF-16")
}

//! End-to-end email codec suite. Scenarios live under `format_eml/`; add one by
//! dropping a file there and a `mod` line in `format_eml/mod.rs`.

#[path = "support/mod.rs"]
mod support;

#[path = "format_eml/mod.rs"]
mod format_eml;

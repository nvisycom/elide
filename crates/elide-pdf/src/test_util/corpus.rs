//! The real documents the corpus tests read: those `testdata/corpus/fetched.tsv`
//! lists, which `scripts/pdf/fetch-corpus.py` fetches into the directory
//! [`CORPUS`] names, and those generated into `testdata/corpus`.

use std::path::{Path, PathBuf};
use std::{env, fs};

/// The variable naming the directory the fetched corpus is in.
pub(crate) const CORPUS: &str = "ELIDE_PDF_CORPUS";

/// The fetched corpus's manifest: a line per document, its name first, and `#`
/// lines of comment.
const FETCHED: &str = include_str!("../../testdata/corpus/fetched.tsv");

/// The documents generated into `testdata/corpus`, by path.
pub(crate) fn generated() -> Vec<PathBuf> {
    files(&Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/corpus"))
}

/// The documents [`FETCHED`] lists, in the directory [`CORPUS`] names; a
/// relative one is the workspace's, where the fetch script writes.
///
/// # Panics
///
/// If [`CORPUS`] names no directory, or one isn't there: the fetch script
/// fetches them.
pub(crate) fn fetched() -> Vec<PathBuf> {
    let Some(dir) = env::var_os(CORPUS) else {
        panic!("{CORPUS} names no directory: run scripts/pdf/fetch-corpus.py");
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(dir);
    let listed: Vec<PathBuf> = FETCHED
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split('\t').next())
        .map(|name| dir.join(name))
        .collect();
    let missing: Vec<String> = listed
        .iter()
        .filter(|path| !path.is_file())
        .map(|path| path.display().to_string())
        .collect();
    assert!(
        missing.is_empty(),
        "run scripts/pdf/fetch-corpus.py: {CORPUS} lacks {} of the {} documents, {} among them",
        missing.len(),
        listed.len(),
        missing[..missing.len().min(3)].join(", ")
    );
    listed
}

/// The PDF files under `dir`, by path.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

//! `CITATION.cff` and the newest section of `CHANGELOG.md` name one release.
use std::path::Path;

fn root(name: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(name);
    std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

/// The value of a top-level `key: "value"` line.
fn quoted<'a>(cff: &'a str, key: &str) -> &'a str {
    let mut lines = cff
        .lines()
        .filter_map(|l| l.strip_prefix(key)?.strip_prefix(": \""));
    lines
        .find_map(|v| v.strip_suffix('"'))
        .unwrap_or_else(|| panic!("no {key}"))
}

#[test]
fn the_citation_file_names_the_newest_release() {
    let (cff, log) = (root("CITATION.cff"), root("CHANGELOG.md"));
    // A section with no date, such as `## Unreleased`, is no release.
    let newest = log
        .lines()
        .find_map(|l| l.strip_prefix("## ")?.split_once(" - "));
    assert_eq!(
        newest,
        Some((quoted(&cff, "version"), quoted(&cff, "date-released")))
    );
}

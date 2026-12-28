//! No file in this repository may contain mojibake.
//!
//! WHAT HAPPENED. Commit `502ff04` -- a change to a mining test that had
//! nothing to do with any of this -- turned the em-dash in
//! `src/econ_node/tests.rs` into the three characters U+00E2 U+20AC U+201D by
//! writing the file back through a tool that read UTF-8 as cp1252. One of those
//! dashes sat inside an *expected* string, and the failure read as two strings
//! that look identical not being equal: one side held U+2014 and the other held
//! that three-character run.
//!
//! The mis-encoded sequences are NOT written out literally anywhere in this
//! file's prose. They appear only as `\u{...}` escapes in the control below --
//! which is deliberate, because this file is scanned by its own check and
//! quoting them here would make it fail.
//!
//! So `testnet_facing_messages_are_unchanged_by_profiles` failed for three
//! commits, and the failure told the reader only that two strings that look
//! identical were not. A survey then found 77 mojibake sequences across seven
//! files -- most of them older than this cycle, in comments, in assertion
//! failure text, and in what `attack-sim` prints to a participant.
//!
//! WHY NOTHING CAUGHT IT. The focused acceptance workflow runs four node tests
//! BY NAME. This test is only reached by a full suite, and no full suite had
//! run since the commit that broke it. That is a coverage fact worth keeping:
//! a named-test workflow cannot stand in for a whole-suite run.
//!
//! WHAT THIS FILE ASSERTS. Not the three sequences that were found -- those
//! are repaired, and a check for exactly them would pass forever while the next
//! mis-encoding slipped by. It asserts the SHAPE: one of U+00C2, U+00C3 or
//! U+00E2 followed by another non-ASCII character. Those are the cp1252
//! readings of the UTF-8 lead bytes 0xC2, 0xC3 and 0xE2, so that pair is what
//! UTF-8 read as cp1252 always produces, and it does not occur in correctly
//! encoded text.
//!
//! The pattern is also known to be narrow enough to mean something: at the
//! commit that added this file, 623 of the scanned files contain legitimate
//! non-ASCII characters and NONE of them matches.

use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Extensions worth scanning: source, scripts, configuration and prose. A
/// binary is not text and a mis-encoding in one is not this check's business.
const TEXT: &[&str] = &[
    "rs", "toml", "md", "yml", "yaml", "sh", "ps1", "psm1", "mjs", "js", "json", "txt",
];

/// Directories that are not source: build output, VCS metadata, vendored
/// third-party trees.
const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", "vendor"];

/// The mojibake shape, over CHARACTERS rather than bytes.
///
/// When a UTF-8 file is read as cp1252 and written back as UTF-8, every
/// original non-ASCII character becomes two or three characters, and the FIRST
/// is always the cp1252 reading of a UTF-8 lead byte: U+00C2 for 0xC2, U+00C3
/// for 0xC3, U+00E2 for 0xE2, and so on. A correctly encoded file never puts
/// one of those immediately before another non-ASCII character.
fn mojibake_at(text: &str) -> Vec<(usize, String)> {
    const LEADS: [char; 3] = ['\u{00C2}', '\u{00C3}', '\u{00E2}'];
    let chars: Vec<char> = text.chars().collect();
    let mut hits = Vec::new();
    let mut line = 1usize;
    for i in 0..chars.len() {
        if chars[i] == '\n' {
            line += 1;
            continue;
        }
        if !LEADS.contains(&chars[i]) {
            continue;
        }
        match chars.get(i + 1) {
            Some(&next) if !next.is_ascii() => {
                let run: String = chars[i..(i + 3).min(chars.len())].iter().collect();
                hits.push((line, run));
            }
            _ => {}
        }
    }
    hits
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk(&path, out);
            }
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if TEXT.contains(&ext.as_str()) {
            out.push(path);
        }
    }
}

#[test]
fn the_detector_actually_detects() {
    // THE CONTROL, AND IT IS NOT OPTIONAL. This project has twice shipped a
    // check that passed while measuring nothing, so the three sequences that
    // were actually found are replayed here as literals.
    for bad in [
        "an address \u{00E2}\u{20AC}\u{201D} run the command", // the em-dash that broke the test
        "and \u{00C2}\u{00A7}5 of the guarantee document",     // the section sign
        "the peer \u{00E2}\u{2020}\u{2019} this node",         // the arrow
    ] {
        assert!(
            !mojibake_at(bad).is_empty(),
            "the detector missed a known mojibake sequence: {bad:?}"
        );
    }

    // AND THE CONVERSE: the correctly encoded forms of those same three
    // strings must be accepted, or the check would simply ban non-ASCII.
    for good in [
        "an address \u{2014} run the command",
        "and \u{00A7}5 of the guarantee document",
        "the peer \u{2192} this node",
        "r\u{00E9}sum\u{00E9}, na\u{00EF}ve, caf\u{00E9}, \u{00C4}nderung, 40,000,000 VLTR",
    ] {
        assert!(
            mojibake_at(good).is_empty(),
            "the detector flagged correctly encoded text: {good:?}"
        );
    }
}

#[test]
fn no_tracked_text_file_contains_mojibake() {
    let mut files = Vec::new();
    walk(&repo(), &mut files);

    // A zero-file scan is a false positive. Cycle 19 shipped one.
    assert!(
        files.len() > 200,
        "the scan reached only {} file(s); it is not covering the tree",
        files.len()
    );

    let mut findings: Vec<String> = Vec::new();
    let mut with_non_ascii = 0usize;
    for path in &files {
        // A file that is not valid UTF-8 is a different defect; say so rather
        // than skipping it in silence.
        let text = match std::fs::read(path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(t) => t,
                Err(_) => {
                    findings.push(format!("{} is not valid UTF-8", path.display()));
                    continue;
                }
            },
            Err(e) => {
                findings.push(format!("{} could not be read: {e}", path.display()));
                continue;
            }
        };
        if text.chars().any(|c| !c.is_ascii()) {
            with_non_ascii += 1;
        }
        for (line, run) in mojibake_at(&text) {
            findings.push(format!("{}:{line} carries {run:?}", path.display()));
        }
    }

    // The anti-vacuity half. If no scanned file held a non-ASCII character,
    // the check above could not fail and would prove nothing.
    assert!(
        with_non_ascii > 100,
        "only {with_non_ascii} scanned file(s) contain any non-ASCII character; \
         the mojibake check would be vacuous"
    );

    assert!(
        findings.is_empty(),
        "{} mis-encoded or unreadable location(s), out of {} file(s) scanned \
         ({with_non_ascii} of which hold non-ASCII text):\n  {}",
        findings.len(),
        files.len(),
        findings.join("\n  ")
    );

    println!(
        "ENCODING  {} text file(s) scanned, {with_non_ascii} holding non-ASCII \
         characters, 0 mis-encoded",
        files.len()
    );
}

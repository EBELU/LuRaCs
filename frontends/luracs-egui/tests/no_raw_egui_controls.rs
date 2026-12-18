//! Regression guard ensuring all `frontends/luracs-egui*/src/` crates contain zero raw
//! `egui` interactive controls that have `craft-ui-widgets` equivalents.

use std::fs;
use std::path::{Path, PathBuf};

/// Raw `egui` interactive control patterns banned in non-test frontend code.
const FORBIDDEN_PATTERNS: &[&str] = &[
    "ui.button(",
    "egui::Button::new(",
    "ui.small_button(",
    "ui.selectable_label(",
    "ui.toggle_value(",
    "ui.selectable_value(",
    "ui.checkbox(",
    "egui::Checkbox::",
    "ui.radio_value(",
    "ui.radio(",
    "TextEdit::singleline(",
    "TextEdit::multiline(",
    "ui.text_edit_singleline(",
    "ui.text_edit_multiline(",
    "egui::Slider::new(",
    "egui::ProgressBar::new(",
];

/// Collects all non-test `.rs` files recursively under `dir`.
fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        panic!("failed to read directory: {}", dir.display());
    };
    let mut paths: Vec<PathBuf> = entries
        .map(|entry| entry.expect("failed to read dir entry").path())
        .collect();
    paths.sort();

    for path in paths {
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "tests") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            if path.file_name().is_some_and(|name| name == "tests.rs") {
                continue;
            }
            out.push(path);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CfgTestState {
    None,
    PendingItem {
        bracket_depth: usize,
        paren_depth: usize,
        angle_depth: usize,
    },
    InBlock {
        brace_depth: usize,
    },
}

/// Returns `true` if `bytes[pos..]` starts with `#[cfg(test)]` (allowing ASCII
/// whitespace around tokens), returning the end byte index after `]`.
fn match_cfg_test_attr(bytes: &[u8], pos: usize) -> Option<usize> {
    let mut i = pos;
    if bytes.get(i) != Some(&b'#') {
        return None;
    }
    i += 1;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i += 1;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if !bytes.get(i..)?.starts_with(b"cfg") {
        return None;
    }
    i += 3;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b'(') {
        return None;
    }
    i += 1;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if !bytes.get(i..)?.starts_with(b"test") {
        return None;
    }
    i += 4;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b')') {
        return None;
    }
    i += 1;
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b']') {
        return None;
    }
    Some(i + 1)
}

/// Attempts to parse a Rust raw string literal starting at `bytes[pos..]`
/// (`r"..."`, `r#"..."#`, `br"..."`, `br#"..."#`, `cr"..."`, `cr#"..."#`).
/// Returns the index immediately after the closing delimiter if matched.
fn consume_raw_string(bytes: &[u8], pos: usize) -> Option<usize> {
    let mut i = pos;
    if matches!(bytes.get(i), Some(b'b' | b'c')) && bytes.get(i + 1) == Some(&b'r') {
        i += 2;
    } else if bytes.get(i) == Some(&b'r') {
        i += 1;
    } else {
        return None;
    }
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut end = i + 1;
            let mut matched = 0usize;
            while matched < hashes && bytes.get(end) == Some(&b'#') {
                matched += 1;
                end += 1;
            }
            if matched == hashes {
                return Some(end);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

/// Strips comments and `#[cfg(test)]`-annotated items (using brace-depth
/// tracking rather than truncating the remainder of the file) while preserving
/// newline positions so reported line numbers match the original source.
fn strip_comments_and_cfg_test(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut cfg_state = CfgTestState::None;

    let push_blank = |out: &mut Vec<u8>, slice: &[u8]| {
        for &b in slice {
            out.push(if b == b'\n' { b'\n' } else { b' ' });
        }
    };

    while i < bytes.len() {
        // Line comment: // ... \n
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            push_blank(&mut out, &bytes[start..i]);
            continue;
        }

        // Nested block comment: /* ... */
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            push_blank(&mut out, &bytes[start..i]);
            continue;
        }

        // Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
        if let Some(end) = consume_raw_string(bytes, i) {
            push_blank(&mut out, &bytes[i..end]);
            i = end;
            continue;
        }

        // Regular string literal: "..."
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(bytes.len());
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            push_blank(&mut out, &bytes[start..i]);
            continue;
        }

        // Character literal: 'a', '\'', '\u{7FFF}' (distinguished from lifetimes like `'a`)
        if bytes[i] == b'\'' {
            let start = i;
            if bytes.get(i + 1) == Some(&b'\\') {
                // Escaped char literal: find closing `'`
                let mut j = i + 2;
                if j < bytes.len() {
                    j += 1;
                }
                while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'\'') {
                    i = j + 1;
                    if cfg_state == CfgTestState::None {
                        out.extend_from_slice(&bytes[start..i]);
                    } else {
                        push_blank(&mut out, &bytes[start..i]);
                    }
                    continue;
                }
            } else if let Some(ch) = src[i + 1..].chars().next() {
                let close = i + 1 + ch.len_utf8();
                if bytes.get(close) == Some(&b'\'') {
                    i = close + 1;
                    if cfg_state == CfgTestState::None {
                        out.extend_from_slice(&bytes[start..i]);
                    } else {
                        push_blank(&mut out, &bytes[start..i]);
                    }
                    continue;
                }
            }
        }

        // Detect `#[cfg(test)]` attribute outside an already-active skip block.
        if cfg_state == CfgTestState::None
            && let Some(end) = match_cfg_test_attr(bytes, i)
        {
            push_blank(&mut out, &bytes[i..end]);
            cfg_state = CfgTestState::PendingItem {
                bracket_depth: 0,
                paren_depth: 0,
                angle_depth: 0,
            };
            i = end;
            continue;
        }

        let b = bytes[i];
        match cfg_state {
            CfgTestState::None => {
                out.push(b);
            }
            CfgTestState::PendingItem {
                mut bracket_depth,
                mut paren_depth,
                mut angle_depth,
            } => {
                out.push(if b == b'\n' { b'\n' } else { b' ' });
                match b {
                    b'[' => bracket_depth += 1,
                    b']' => bracket_depth = bracket_depth.saturating_sub(1),
                    b'(' => paren_depth += 1,
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'<' => angle_depth += 1,
                    b'>' if i == 0 || !matches!(bytes[i - 1], b'-' | b'=') => {
                        angle_depth = angle_depth.saturating_sub(1);
                    }
                    b';' | b',' | b'}'
                        if bracket_depth == 0 && paren_depth == 0 && angle_depth == 0 =>
                    {
                        cfg_state = CfgTestState::None;
                        i += 1;
                        continue;
                    }
                    b'{' if bracket_depth == 0 && paren_depth == 0 && angle_depth == 0 => {
                        cfg_state = CfgTestState::InBlock { brace_depth: 1 };
                        i += 1;
                        continue;
                    }
                    _ => {}
                }
                cfg_state = CfgTestState::PendingItem {
                    bracket_depth,
                    paren_depth,
                    angle_depth,
                };
            }
            CfgTestState::InBlock { mut brace_depth } => {
                out.push(if b == b'\n' { b'\n' } else { b' ' });
                match b {
                    b'{' => brace_depth += 1,
                    b'}' => brace_depth = brace_depth.saturating_sub(1),
                    _ => {}
                }
                cfg_state = if brace_depth == 0 {
                    CfgTestState::None
                } else {
                    CfgTestState::InBlock { brace_depth }
                };
            }
        }
        i += 1;
    }

    String::from_utf8(out).expect("stripped source remains valid UTF-8")
}

/// Normalizes ASCII whitespace around `.` and `::` across newlines so
/// multiline-wrapped method/path calls (e.g. `ui\n    .button(` or
/// `egui::TextEdit\n    ::singleline(`) match `FORBIDDEN_PATTERNS`, while
/// returning a per-byte 1-based original line number map.
fn normalize_for_scan(cleaned: &str) -> (String, Vec<usize>) {
    let bytes = cleaned.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut line_map = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut line_no = 1usize;

    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            let ws_start_line = line_no;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\n' {
                    line_no += 1;
                }
                i += 1;
            }
            let prev_is_joiner = out.last() == Some(&b'.') || out.ends_with(b"::");
            let next_is_joiner = bytes.get(i) == Some(&b'.')
                || bytes.get(i..).is_some_and(|rest| rest.starts_with(b"::"));
            if !prev_is_joiner && !next_is_joiner {
                out.push(b' ');
                line_map.push(ws_start_line);
            }
        } else {
            out.push(bytes[i]);
            line_map.push(line_no);
            i += 1;
        }
    }

    (
        String::from_utf8(out).expect("normalized source remains valid UTF-8"),
        line_map,
    )
}

/// Scans a single source string and returns `(line_number, pattern, trimmed_snippet)`
/// for every forbidden raw `egui` control occurrence outside comments and
/// `#[cfg(test)]` items, including multiline-wrapped calls.
fn scan_source(src: &str) -> Vec<(usize, &'static str, String)> {
    let cleaned = strip_comments_and_cfg_test(src);
    let orig_lines: Vec<&str> = src.lines().collect();
    let (normalized, line_map) = normalize_for_scan(&cleaned);
    let mut violations = Vec::new();

    for &pattern in FORBIDDEN_PATTERNS {
        for (byte_idx, _) in normalized.match_indices(pattern) {
            let start_line = line_map[byte_idx];
            let end_line = line_map[byte_idx + pattern.len() - 1];
            let snippet = orig_lines
                .get(start_line.saturating_sub(1)..end_line.min(orig_lines.len()))
                .map(|slice| {
                    slice
                        .iter()
                        .map(|l| l.trim())
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            violations.push((start_line, pattern, snippet));
        }
    }

    violations.sort_by_key(|(line_no, pattern, _)| (*line_no, *pattern));
    violations
}

#[test]
fn no_raw_egui_controls_in_src() {
    let frontends_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("luracs-egui must live under frontends/");
    let expected_crates = [
        "luracs-egui",
        "luracs-egui-kit",
        "luracs-egui-screens",
        "luracs-egui-tabs",
        "luracs-egui-tools",
        "luracs-egui-dialogs",
    ];
    let mut files = Vec::new();
    for crate_name in expected_crates {
        let src_root = frontends_root.join(crate_name).join("src");
        assert!(
            src_root.is_dir(),
            "expected crate source directory {}",
            src_root.display()
        );
        let before = files.len();
        collect_rs_files(&src_root, &mut files);
        assert!(
            files.len() > before,
            "expected non-empty list of .rs files under {}",
            src_root.display()
        );
    }

    let mut violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let rel = path.strip_prefix(frontends_root).unwrap_or(&path);
        for (line_no, pattern, snippet) in scan_source(&content) {
            violations.push(format!(
                "{}:{line_no}: forbidden `{pattern}` -> {snippet}",
                rel.display()
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "Found {} raw egui interactive control(s) in frontends/luracs-egui*/src/:\n{}",
        violations.len(),
        violations.join("\n")
    );
}

#[test]
fn scanner_catches_violation_and_skips_cfg_test_blocks() {
    let synthetic = r#"
fn production_before(ui: &mut egui::Ui) {
    // Comments mentioning ui.button("ignored") must not trigger.
    /* Block comments with ui.checkbox(&mut x, "ignored") and { braces } are ignored. */
    let _ = 1;
}

#[cfg(test)]
#[allow(dead_code)]
mod tests {
    fn helper(ui: &mut egui::Ui, flag: &mut bool, text: &mut String) {
        let brace_in_str = "}";
        let brace_in_char = '}';
        let _ = ui.button("allowed in cfg(test)");
        let _ = ui.checkbox(flag, "allowed in cfg(test)");
        let _ = egui::TextEdit::singleline(text);
        let _ = (brace_in_str, brace_in_char);
    }
}

#[cfg(test)]
mod external_tests;

fn production_after(ui: &mut egui::Ui) {
    let _ = ui.button("must be caught after cfg(test)");
}
"#;

    let findings = scan_source(synthetic);
    assert_eq!(
        findings.len(),
        1,
        "expected exactly 1 violation after cfg(test), got: {findings:?}"
    );
    assert_eq!(findings[0].1, "ui.button(");
    assert!(
        findings[0].2.contains("must be caught after cfg(test)"),
        "unexpected snippet: {}",
        findings[0].2
    );
}

#[test]
fn scanner_catches_multiline_wrapped_calls() {
    let synthetic = r#"
fn wrapped_controls(ui: &mut egui::Ui, flag: &mut bool, text: &mut String) {
    if ui
        .button("x")
        .clicked()
    {}
    let _ = ui
        .checkbox(flag, "y");
    let _ = egui::TextEdit
        ::singleline(text);
}
"#;

    let findings = scan_source(synthetic);
    let patterns: Vec<&str> = findings.iter().map(|(_, p, _)| *p).collect();
    assert_eq!(
        patterns,
        vec!["ui.button(", "ui.checkbox(", "TextEdit::singleline("],
        "expected all three multiline-wrapped calls to be caught, got: {findings:?}"
    );
}

#[test]
fn scanner_exits_cfg_test_on_struct_field_and_catches_following_production_fn() {
    let synthetic = r#"
struct State {
    #[cfg(test)]
    test_only_flag: bool,
    #[cfg(test)]
    test_only_map: std::collections::HashMap<String, usize>,
    #[cfg(test)]
    last_field_without_trailing_comma: usize
}

fn production_after_struct(ui: &mut egui::Ui) {
    let _ = ui.button("must not be swallowed by cfg(test) field");
}
"#;

    let findings = scan_source(synthetic);
    assert_eq!(
        findings.len(),
        1,
        "expected production function after #[cfg(test)] struct fields to be caught, got: {findings:?}"
    );
    assert_eq!(findings[0].1, "ui.button(");
    assert!(
        findings[0]
            .2
            .contains("must not be swallowed by cfg(test) field"),
        "unexpected snippet: {}",
        findings[0].2
    );
}

#[test]
fn scanner_ignores_banned_patterns_inside_production_string_literals() {
    let synthetic = r##"
fn docs_helper() -> (&'static str, &'static str) {
    ("Do not call ui.button() here", r#"or egui::Button::new("x")"#)
}
"##;

    let findings = scan_source(synthetic);
    assert!(
        findings.is_empty(),
        "string literals in production code must not trigger false positives, got: {findings:?}"
    );
}

//! Regression guard ensuring all `frontends/luracs-egui*/src/` crates contain zero raw
//! `egui` interactive controls that have `craft-ui-widgets` equivalents.

#[cfg(test)]
mod tests {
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

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum CfgTestState {
        InBlock {
            brace_depth: usize,
        },
        None,
        PendingItem {
            angle_depth: usize,
            bracket_depth: usize,
            paren_depth: usize,
        },
    }

    fn advance_cfg_state(
        cfg_state: &mut CfgTestState,
        bytes: &[u8],
        pos: usize,
        byte: u8,
        out: &mut Vec<u8>,
    ) {
        match *cfg_state {
            CfgTestState::None => {
                out.push(byte);
            }
            CfgTestState::PendingItem {
                mut angle_depth,
                mut bracket_depth,
                mut paren_depth,
            } => {
                out.push(if byte == b'\n' { b'\n' } else { b' ' });
                let prev_byte = pos.checked_sub(1).and_then(|idx| bytes.get(idx).copied());
                match byte {
                    b'[' => bracket_depth = bracket_depth.saturating_add(1),
                    b']' => bracket_depth = bracket_depth.saturating_sub(1),
                    b'(' => paren_depth = paren_depth.saturating_add(1),
                    b')' => paren_depth = paren_depth.saturating_sub(1),
                    b'<' => angle_depth = angle_depth.saturating_add(1),
                    b'>' if !matches!(prev_byte, Some(b'-' | b'=')) => {
                        angle_depth = angle_depth.saturating_sub(1);
                    }
                    b';' | b',' | b'}'
                        if bracket_depth == 0 && paren_depth == 0 && angle_depth == 0 =>
                    {
                        *cfg_state = CfgTestState::None;
                        return;
                    }
                    b'{' if bracket_depth == 0 && paren_depth == 0 && angle_depth == 0 => {
                        *cfg_state = CfgTestState::InBlock { brace_depth: 1 };
                        return;
                    }
                    _ => {}
                }
                *cfg_state = CfgTestState::PendingItem {
                    angle_depth,
                    bracket_depth,
                    paren_depth,
                };
            }
            CfgTestState::InBlock { mut brace_depth } => {
                out.push(if byte == b'\n' { b'\n' } else { b' ' });
                match byte {
                    b'{' => brace_depth = brace_depth.saturating_add(1),
                    b'}' => brace_depth = brace_depth.saturating_sub(1),
                    _ => {}
                }
                *cfg_state = if brace_depth == 0 {
                    CfgTestState::None
                } else {
                    CfgTestState::InBlock { brace_depth }
                };
            }
        }
    }

    /// Collects all non-test `.rs` files recursively under `dir`.
    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir).expect("failed to read directory");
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

    fn consume_block_comment(bytes: &[u8], pos: usize) -> Option<usize> {
        if !bytes.get(pos..)?.starts_with(b"/*") {
            return None;
        }
        let mut idx = pos.saturating_add(2);
        let mut depth = 1_usize;
        while idx < bytes.len() && depth > 0 {
            let rest = bytes.get(idx..).unwrap_or_default();
            if rest.starts_with(b"/*") {
                depth = depth.saturating_add(1);
                idx = idx.saturating_add(2);
            } else if rest.starts_with(b"*/") {
                depth = depth.saturating_sub(1);
                idx = idx.saturating_add(2);
            } else {
                idx = idx.saturating_add(1);
            }
        }
        Some(idx)
    }

    fn consume_char_literal(src: &str, bytes: &[u8], pos: usize) -> Option<usize> {
        if bytes.get(pos).copied() != Some(b'\'') {
            return None;
        }
        let next = pos.saturating_add(1);
        if bytes.get(next).copied() == Some(b'\\') {
            let mut idx = pos.saturating_add(3);
            while let Some(&byte) = bytes.get(idx) {
                if byte == b'\'' || byte == b'\n' {
                    break;
                }
                idx = idx.saturating_add(1);
            }
            if bytes.get(idx).copied() == Some(b'\'') {
                return Some(idx.saturating_add(1));
            }
            return None;
        }
        let ch = src.get(next..)?.chars().next()?;
        let close = next.saturating_add(ch.len_utf8());
        (bytes.get(close).copied() == Some(b'\'')).then_some(close.saturating_add(1))
    }

    fn consume_line_comment(bytes: &[u8], pos: usize) -> Option<usize> {
        if !bytes.get(pos..)?.starts_with(b"//") {
            return None;
        }
        let mut idx = pos.saturating_add(2);
        while let Some(&byte) = bytes.get(idx) {
            if byte == b'\n' {
                break;
            }
            idx = idx.saturating_add(1);
        }
        Some(idx)
    }

    /// Attempts to parse a Rust raw string literal starting at `bytes[pos..]`
    /// (`r"..."`, `r#"..."#`, `br"..."`, `br#"..."#`, `cr"..."`, `cr#"..."#`).
    /// Returns the index immediately after the closing delimiter if matched.
    fn consume_raw_string(bytes: &[u8], pos: usize) -> Option<usize> {
        let rest = bytes.get(pos..)?;
        let after_prefix = rest
            .strip_prefix(b"br")
            .or_else(|| rest.strip_prefix(b"cr"))
            .or_else(|| rest.strip_prefix(b"r"))?;
        let hashes = after_prefix
            .iter()
            .take_while(|&&byte| byte == b'#')
            .count();
        let after_hashes = after_prefix.get(hashes..)?.strip_prefix(b"\"")?;

        let mut search_idx = 0_usize;
        while let Some(rel_quote) = after_hashes
            .get(search_idx..)
            .and_then(|tail| tail.iter().position(|&byte| byte == b'"'))
        {
            let after_quote = search_idx.saturating_add(rel_quote).saturating_add(1);
            let matched = after_hashes
                .get(after_quote..)
                .unwrap_or_default()
                .iter()
                .take(hashes)
                .take_while(|&&byte| byte == b'#')
                .count();
            if matched == hashes {
                let consumed = bytes
                    .len()
                    .saturating_sub(after_hashes.len())
                    .saturating_add(after_quote)
                    .saturating_add(hashes);
                return Some(consumed);
            }
            search_idx = after_quote;
        }
        Some(bytes.len())
    }

    fn consume_regular_string(bytes: &[u8], pos: usize) -> Option<usize> {
        if bytes.get(pos).copied() != Some(b'"') {
            return None;
        }
        let mut idx = pos.saturating_add(1);
        while let Some(&byte) = bytes.get(idx) {
            if byte == b'\\' {
                idx = idx.saturating_add(2).min(bytes.len());
            } else if byte == b'"' {
                return Some(idx.saturating_add(1));
            } else {
                idx = idx.saturating_add(1);
            }
        }
        Some(idx)
    }

    /// Returns the end byte index after `]` if `bytes[pos..]` starts with
    /// `#[cfg(test)]` (allowing ASCII whitespace around tokens).
    fn match_cfg_test_attr(bytes: &[u8], pos: usize) -> Option<usize> {
        let rest = bytes
            .get(pos..)?
            .strip_prefix(b"#")?
            .trim_ascii_start()
            .strip_prefix(b"[")?
            .trim_ascii_start()
            .strip_prefix(b"cfg")?
            .trim_ascii_start()
            .strip_prefix(b"(")?
            .trim_ascii_start()
            .strip_prefix(b"test")?
            .trim_ascii_start()
            .strip_prefix(b")")?
            .trim_ascii_start()
            .strip_prefix(b"]")?;
        Some(bytes.len().saturating_sub(rest.len()))
    }

    /// Normalizes ASCII whitespace around `.` and `::` across newlines so
    /// multiline-wrapped method/path calls (e.g. `ui\n    .button(` or
    /// `egui::TextEdit\n    ::singleline(`) match `FORBIDDEN_PATTERNS`, while
    /// returning a per-byte 1-based original line number map.
    fn normalize_for_scan(cleaned: &str) -> (String, Vec<usize>) {
        let bytes = cleaned.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut line_map = Vec::with_capacity(bytes.len());
        let mut idx = 0_usize;
        let mut line_no = 1_usize;

        while let Some(&byte) = bytes.get(idx) {
            if byte.is_ascii_whitespace() {
                let ws_start_line = line_no;
                while let Some(&ws_byte) = bytes.get(idx) {
                    if !ws_byte.is_ascii_whitespace() {
                        break;
                    }
                    if ws_byte == b'\n' {
                        line_no = line_no.saturating_add(1);
                    }
                    idx = idx.saturating_add(1);
                }
                let prev_is_joiner = out.last() == Some(&b'.') || out.ends_with(b"::");
                let next_is_joiner = bytes.get(idx) == Some(&b'.')
                    || bytes.get(idx..).is_some_and(|rest| rest.starts_with(b"::"));
                if !prev_is_joiner && !next_is_joiner {
                    out.push(b' ');
                    line_map.push(ws_start_line);
                }
            } else {
                out.push(byte);
                line_map.push(line_no);
                idx = idx.saturating_add(1);
            }
        }

        (
            String::from_utf8(out).expect("normalized source remains valid UTF-8"),
            line_map,
        )
    }

    fn push_blank(out: &mut Vec<u8>, slice: &[u8]) {
        for &byte in slice {
            out.push(if byte == b'\n' { b'\n' } else { b' ' });
        }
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
                let start_line = line_map.get(byte_idx).copied().unwrap_or(1);
                let end_idx = byte_idx.saturating_add(pattern.len()).saturating_sub(1);
                let end_line = line_map.get(end_idx).copied().unwrap_or(start_line);
                let snippet = orig_lines
                    .get(start_line.saturating_sub(1)..end_line.min(orig_lines.len()))
                    .map_or_else(String::new, |slice| {
                        slice
                            .iter()
                            .map(|line| line.trim())
                            .filter(|line| !line.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
                violations.push((start_line, pattern, snippet));
            }
        }

        violations.sort_by_key(|(line_no, pattern, _)| (*line_no, *pattern));
        violations
    }

    /// Strips comments and `#[cfg(test)]`-annotated items (using brace-depth
    /// tracking rather than truncating the remainder of the file) while preserving
    /// newline positions so reported line numbers match the original source.
    fn strip_comments_and_cfg_test(src: &str) -> String {
        let bytes = src.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut idx = 0_usize;
        let mut cfg_state = CfgTestState::None;

        while let Some(&byte) = bytes.get(idx) {
            if let Some(end) = consume_line_comment(bytes, idx)
                .or_else(|| consume_block_comment(bytes, idx))
                .or_else(|| consume_raw_string(bytes, idx))
                .or_else(|| consume_regular_string(bytes, idx))
            {
                push_blank(&mut out, bytes.get(idx..end).unwrap_or_default());
                idx = end;
                continue;
            }

            if let Some(end) = consume_char_literal(src, bytes, idx) {
                let slice = bytes.get(idx..end).unwrap_or_default();
                if cfg_state == CfgTestState::None {
                    out.extend_from_slice(slice);
                } else {
                    push_blank(&mut out, slice);
                }
                idx = end;
                continue;
            }

            if cfg_state == CfgTestState::None
                && let Some(end) = match_cfg_test_attr(bytes, idx)
            {
                push_blank(&mut out, bytes.get(idx..end).unwrap_or_default());
                cfg_state = CfgTestState::PendingItem {
                    angle_depth: 0,
                    bracket_depth: 0,
                    paren_depth: 0,
                };
                idx = end;
                continue;
            }

            advance_cfg_state(&mut cfg_state, bytes, idx, byte, &mut out);
            idx = idx.saturating_add(1);
        }

        String::from_utf8(out).expect("stripped source remains valid UTF-8")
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
            let content = fs::read_to_string(&path).expect("failed to read frontend source file");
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
#[doc(hidden)]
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
        let first = findings.first().expect("expected 1 finding");
        assert_eq!(first.1, "ui.button(");
        assert!(
            first.2.contains("must be caught after cfg(test)"),
            "unexpected snippet: {}",
            first.2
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
        let patterns: Vec<&str> = findings.iter().map(|&(_, pattern, _)| pattern).collect();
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
        let first = findings.first().expect("expected 1 finding");
        assert_eq!(first.1, "ui.button(");
        assert!(
            first.2.contains("must not be swallowed by cfg(test) field"),
            "unexpected snippet: {}",
            first.2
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
}

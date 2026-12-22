// NOTE: Follows POSIX shell rules — `#` starts a comment only when unquoted
// and preceded by whitespace (or start of line), preserving `#` inside tokens
// and quoted strings.
fn strip_unquoted_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_whitespace = true;
    let mut escaped = false;

    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            prev_whitespace = false;
            continue;
        }
        match quote {
            Some(delim) => {
                if ch == delim {
                    quote = None;
                } else if ch == '\\' && delim == '"' {
                    escaped = true;
                }
                prev_whitespace = false;
            }
            None => match ch {
                '#' if prev_whitespace => return line.get(..idx).unwrap_or(line),
                '\'' | '"' => {
                    quote = Some(ch);
                    prev_whitespace = false;
                }
                '\\' => {
                    escaped = true;
                    prev_whitespace = false;
                }
                ws if ws.is_whitespace() => prev_whitespace = true,
                _ => prev_whitespace = false,
            },
        }
    }
    line
}

/// Tokenizes a shell-like command line, supporting quotes, escapes, and `#` comments.
///
/// # Errors
///
/// Returns an error string if `line` contains an unclosed quote or a trailing
/// backslash.
///
/// # Examples
///
/// ```
/// use luracs_headless::script_engine::tokenize;
///
/// let tokens = tokenize(r#"roi add 10 20 --alias "Cs 137" # comment"#)?;
/// assert_eq!(tokens, vec!["roi", "add", "10", "20", "--alias", "Cs 137"]);
/// assert!(tokenize("# full comment")?.is_empty());
/// assert!(tokenize("roi add \"unclosed").is_err());
/// # Ok::<(), String>(())
/// ```
pub fn tokenize(line: &str) -> Result<Vec<String>, String> {
    let stripped = strip_unquoted_comment(line);
    shlex::split(stripped).ok_or_else(|| "unclosed quote or trailing backslash".to_owned())
}

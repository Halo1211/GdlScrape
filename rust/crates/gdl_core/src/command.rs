/// Split shell-like input into argv without invoking a shell.
pub fn split_command(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    let (mut token, mut quote, mut escaped, mut active) = (String::new(), None, false, false);
    for ch in input.trim().chars() {
        if escaped {
            token.push(ch);
            escaped = false;
            active = true;
            continue;
        }
        match (quote, ch) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('"'), '\\') => escaped = true,
            (None, '\'' | '"') => {
                quote = Some(ch);
                active = true;
            }
            (None, c) if c.is_whitespace() => {
                if active {
                    result.push(std::mem::take(&mut token));
                    active = false;
                }
            }
            _ => {
                token.push(ch);
                active = true;
            }
        }
    }
    if escaped {
        token.push('\\');
    }
    if active {
        result.push(token);
    }
    if quote.is_some() {
        input.split_whitespace().map(str::to_owned).collect()
    } else {
        result
    }
}
pub fn quote_arg_for_preview(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(char::is_whitespace) && !value.contains('"') {
        return value.into();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}
pub fn is_gallery_dl_invocation(tokens: &[String]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    let name = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_ascii_lowercase();
    name == "gallery-dl"
        || name == "gallery-dl.exe"
        || (name.starts_with("python") || name == "py")
            && tokens.get(1).is_some_and(|v| v == "-m")
            && tokens
                .get(2)
                .is_some_and(|v| v == "gallery_dl" || v == "gallery-dl")
}
pub fn strip_gallery_dl_invocation(tokens: &[String]) -> Vec<String> {
    if !is_gallery_dl_invocation(tokens) {
        return tokens.to_vec();
    }
    let n = if tokens.get(1).is_some_and(|v| v == "-m") {
        3
    } else {
        1
    };
    tokens.iter().skip(n).cloned().collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_split_preserves_spaces() {
        assert_eq!(split_command("gdl -d \"My Dir\""), ["gdl", "-d", "My Dir"]);
    }
    #[test]
    fn recognizes_and_strips_launcher() {
        let t = split_command("python -m gallery_dl https://x");
        assert!(is_gallery_dl_invocation(&t));
        assert_eq!(strip_gallery_dl_invocation(&t), ["https://x"]);
    }
    #[test]
    fn quote_preview_quotes_spaces() {
        assert_eq!(quote_arg_for_preview("a b"), "\"a b\"");
    }
}

/// Pure-GTK4 Markdown-to-Pango markup converter (zero WebKit/HTML).
///
/// Escapes all literal text and restricts link hrefs to `http://`, `https://`,
/// and `mailto:` so generated strings remain valid Pango markup.
pub fn markdown_to_pango(md: &str) -> String {
    let mut out_lines = Vec::new();
    for line in md.lines() {
        out_lines.push(format_block_line(line));
    }
    out_lines.join("\n")
}

fn format_block_line(line: &str) -> String {
    let trimmed = line.trim_start();
    let indent_len = line.len().saturating_sub(trimmed.len());
    let indent = &line[..indent_len];

    if let Some(rest) = trimmed.strip_prefix("### ") {
        return format!("{indent}<b>{}</b>", format_inline(rest));
    }
    if let Some(rest) = trimmed.strip_prefix("## ") {
        return format!(
            "{indent}<span size=\"medium\" weight=\"bold\">{}</span>",
            format_inline(rest)
        );
    }
    if let Some(rest) = trimmed.strip_prefix("# ") {
        return format!(
            "{indent}<span size=\"large\" weight=\"bold\">{}</span>",
            format_inline(rest)
        );
    }
    if let Some(rest) = trimmed.strip_prefix("> ") {
        return format!(
            "{indent}<span alpha=\"75%\">│ <i>{}</i></span>",
            format_inline(rest)
        );
    }
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        return format!("{indent}• {}", format_inline(rest));
    }

    format_inline(line)
}

fn format_inline(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut i = 0usize;
    let bytes = input.as_bytes();

    while i < input.len() {
        // 1. Inline code spans take precedence so markdown chars inside are untouched.
        if bytes[i] == b'`' {
            if let Some(rel_end) = input[i + 1..].find('`') {
                let code = &input[i + 1..i + 1 + rel_end];
                out.push_str("<tt>");
                out.push_str(&escape_pango(code));
                out.push_str("</tt>");
                i = i + 1 + rel_end + 1;
                continue;
            }
        }

        // 2. Markdown links [label](url) with safe schemes only.
        if bytes[i] == b'[' {
            if let Some((label, url, consumed)) = parse_safe_link(&input[i..]) {
                out.push_str("<a href=\"");
                out.push_str(&escape_pango_attr(url));
                out.push_str("\">");
                out.push_str(&escape_pango(label));
                out.push_str("</a>");
                i += consumed;
                continue;
            }
        }

        // 3. Bold **...**
        if input[i..].starts_with("**") {
            if let Some(rel_end) = input[i + 2..].find("**") {
                if rel_end > 0 {
                    let inner = &input[i + 2..i + 2 + rel_end];
                    out.push_str("<b>");
                    out.push_str(&format_inline(inner));
                    out.push_str("</b>");
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 4. Strikethrough ~~...~~
        if input[i..].starts_with("~~") {
            if let Some(rel_end) = input[i + 2..].find("~~") {
                if rel_end > 0 {
                    let inner = &input[i + 2..i + 2 + rel_end];
                    out.push_str("<s>");
                    out.push_str(&format_inline(inner));
                    out.push_str("</s>");
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // 5. Italic *...* (not part of **, and inner cannot start/end with space)
        if bytes[i] == b'*' && !input[i..].starts_with("**") {
            if let Some(end_offset) = find_closing_single_star(&input[i + 1..]) {
                let inner = &input[i + 1..i + 1 + end_offset];
                if !inner.is_empty()
                    && !inner.starts_with(' ')
                    && !inner.ends_with(' ')
                {
                    out.push_str("<i>");
                    out.push_str(&format_inline(inner));
                    out.push_str("</i>");
                    i = i + 1 + end_offset + 1;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
        i += ch.len_utf8();
    }

    out
}

fn find_closing_single_star(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            let next_star = i + 1 < bytes.len() && bytes[i + 1] == b'*';
            let prev_star = i > 0 && bytes[i - 1] == b'*';
            if !next_star && !prev_star {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_safe_link(s: &str) -> Option<(&str, &str, usize)> {
    let label_end = s.find("](")?;
    let label = &s[1..label_end];
    if label.is_empty() || label.contains('\n') {
        return None;
    }
    let url_start = label_end + 2;
    let url_rel_end = s[url_start..].find(')')?;
    let url = s[url_start..url_start + url_rel_end].trim();
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
        Some((label, url, url_start + url_rel_end + 1))
    } else {
        None
    }
}

fn escape_pango(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_pango_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Validates markup accepted by `GtkLabel` (Pango markup plus balanced `<a href="...">` links).
pub fn is_valid_gtk_label_markup(markup: &str) -> bool {
    let mut pango_equiv = String::with_capacity(markup.len());
    let mut rest = markup;
    let mut open_anchors = 0usize;

    while let Some(pos) = rest.find('<') {
        pango_equiv.push_str(&rest[..pos]);
        let after = &rest[pos..];

        if let Some(attr_rest) = after.strip_prefix("<a href=\"") {
            let Some(quote_end) = attr_rest.find('"') else {
                return false;
            };
            let href = &attr_rest[..quote_end];
            if href.contains('<') || href.contains('>') {
                return false;
            }
            let after_quote = &attr_rest[quote_end + 1..];
            if !after_quote.starts_with('>') {
                return false;
            }
            open_anchors += 1;
            pango_equiv.push_str("<u>");
            rest = &after_quote[1..];
        } else if let Some(after_close) = after.strip_prefix("</a>") {
            if open_anchors == 0 {
                return false;
            }
            open_anchors -= 1;
            pango_equiv.push_str("</u>");
            rest = after_close;
        } else {
            pango_equiv.push('<');
            rest = &after[1..];
        }
    }

    if open_anchors != 0 {
        return false;
    }
    pango_equiv.push_str(rest);
    gtk4::pango::parse_markup(&pango_equiv, '\0').is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_valid_pango(md: &str) -> String {
        let markup = markdown_to_pango(md);
        assert!(
            is_valid_gtk_label_markup(&markup),
            "invalid GtkLabel markup for {md:?}: {markup:?}"
        );
        markup
    }

    #[test]
    fn escapes_xml_and_generics() {
        let out = assert_valid_pango("Use `Vec<T>` && check a < b > c");
        assert!(out.contains("<tt>Vec&lt;T&gt;</tt>"));
        assert!(out.contains("&amp;&amp;"));
        assert!(out.contains("a &lt; b &gt; c"));
    }

    #[test]
    fn backticks_protect_inline_markdown() {
        let out = assert_valid_pango("Run `**raw**` and **bold** and *italic* and ~~old~~");
        assert!(out.contains("<tt>**raw**</tt>"));
        assert!(out.contains("<b>bold</b>"));
        assert!(out.contains("<i>italic</i>"));
        assert!(out.contains("<s>old</s>"));
    }

    #[test]
    fn formats_headings_lists_and_blockquotes() {
        let md = "# Title\n## Subtitle\n### Section\n> Quoted note\n- Item one\n  * Nested";
        let out = assert_valid_pango(md);
        assert!(out.contains("size=\"large\" weight=\"bold\">Title</span>"));
        assert!(out.contains("size=\"medium\" weight=\"bold\">Subtitle</span>"));
        assert!(out.contains("<b>Section</b>"));
        assert!(out.contains("│ <i>Quoted note</i>"));
        assert!(out.contains("• Item one"));
        assert!(out.contains("  • Nested"));
    }

    #[test]
    fn allows_safe_links_and_rejects_javascript_scheme() {
        let safe = assert_valid_pango("Docs: [Fedora](https://fedoraproject.org?a=1&b=2)");
        assert!(safe.contains("<a href=\"https://fedoraproject.org?a=1&amp;b=2\">Fedora</a>"));

        let unsafe_link = assert_valid_pango("Bad: [click](javascript:alert(1))");
        assert!(!unsafe_link.contains("<a href="));
    }
}

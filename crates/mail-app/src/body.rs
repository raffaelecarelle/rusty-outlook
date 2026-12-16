//! Message body as plain text. Remote HTML is never rendered: no images, no styles, no links
//! that load anything.

use scraper::{Html, Node};

/// Longest body kept, in characters.
// ponytail: truncated, not paged; add "show more" if long mails matter.
const LIMIT: usize = 100_000;

pub fn to_text(content_type: &str, content: &str) -> String {
    let raw = if content_type.eq_ignore_ascii_case("html") {
        html_to_text(content)
    } else {
        content.to_owned()
    };
    tidy(&raw)
}

fn html_to_text(html: &str) -> String {
    let document = Html::parse_document(html);
    let mut out = String::new();
    for node in document.root_element().descendants() {
        match node.value() {
            Node::Element(element) => match element.name() {
                "br" | "div" | "tr" | "li" => out.push('\n'),
                "p" | "blockquote" | "table" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    out.push_str("\n\n")
                }
                _ => {}
            },
            Node::Text(text) => {
                let hidden = node
                    .parent()
                    .and_then(|parent| parent.value().as_element())
                    .is_some_and(|parent| matches!(parent.name(), "style" | "script" | "title"));
                if hidden {
                    continue;
                }
                let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let space = !out.is_empty() && !out.ends_with(['\n', ' ']);
                if words.is_empty() {
                    if !text.is_empty() && space {
                        out.push(' ');
                    }
                    continue;
                }
                if text.starts_with(char::is_whitespace) && space {
                    out.push(' ');
                }
                out.push_str(&words);
                if text.ends_with(char::is_whitespace) {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out
}

/// Trims lines, keeps at most one blank line in a row, caps the length.
fn tidy(raw: &str) -> String {
    let mut out = String::new();
    let mut blank = true;
    for line in raw.replace('\r', "").lines().map(str::trim_end) {
        if line.trim().is_empty() {
            if !blank {
                out.push('\n');
            }
            blank = true;
        } else {
            out.push_str(line.trim_start());
            out.push('\n');
            blank = false;
        }
    }
    match out.char_indices().nth(LIMIT) {
        Some((end, _)) => out.truncate(end),
        None => {}
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::to_text;

    #[test]
    fn html_becomes_paragraphs_without_styles() {
        let html = "<html><head><style>p{color:red}</style></head><body>\
                    <p>Hello <b>big</b> world</p><p>Second<br>line</p>\
                    <div>a</div><div>b</div></body></html>";
        assert_eq!(
            to_text("HTML", html),
            "Hello big world\n\nSecond\nline\na\nb"
        );
    }

    #[test]
    fn plain_text_keeps_lines_and_collapses_blank_runs() {
        assert_eq!(to_text("Text", "a\r\n\r\n\r\n  b \r\n"), "a\n\nb");
    }
}

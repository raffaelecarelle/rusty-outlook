//! Message body as plain text, and for HTML mail a cleaned copy to show with its formatting.
//! Remote HTML is never rendered as it comes: no images, no styles, no scripts, no links
//! that load anything.

use scraper::{ElementRef, Html, Node};

/// Longest body kept, in characters.
// ponytail: cut at this length with a note; the view pages what is kept ("Show more").
const LIMIT: usize = 100_000;

pub fn to_text(content_type: &str, content: &str) -> String {
    let raw = if content_type.eq_ignore_ascii_case("html") {
        html_to_text(content)
    } else {
        content.to_owned()
    };
    tidy(&raw)
}

/// Longest HTML we format; a bigger mail shows as plain text.
const RICH_LIMIT: usize = 400_000;

/// Tags that keep their meaning in the cleaned copy. Any other tag is dropped but its content stays.
const KEEP: &[&str] = &[
    "a",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "s",
    "strike",
    "del",
    "sub",
    "sup",
    "br",
    "p",
    "div",
    "span",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "blockquote",
    "pre",
    "code",
    "hr",
];
/// Tags dropped together with everything inside: nothing here may load or run.
const DROP: &[&str] = &[
    "head", "script", "style", "title", "meta", "link", "img", "svg", "iframe", "object", "embed",
    "form", "button", "input", "select", "textarea", "video", "audio", "canvas", "noscript", "map",
    "area", "base",
];

/// The HTML of an HTML message reduced to formatting only: structure, bold, italic, lists,
/// tables and links to web or mail addresses. `None` for a plain-text message.
pub fn to_rich(content_type: &str, content: &str) -> Option<String> {
    if !content_type.eq_ignore_ascii_case("html") || content.len() > RICH_LIMIT {
        return None;
    }
    let document = Html::parse_document(content);
    let mut out = String::new();
    for child in document.root_element().children() {
        if let Some(element) = ElementRef::wrap(child) {
            clean(element, false, &mut out);
        }
    }
    Some(out)
}

/// Mail hides text (a preview line, Outlook-only blocks) with inline styles.
fn hidden(element: ElementRef) -> bool {
    let style: String = element
        .value()
        .attr("style")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    style.contains("display:none")
        || style.contains("visibility:hidden")
        || style.contains("mso-hide:all")
        || style.contains("font-size:0;")
        || style.ends_with("font-size:0")
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// `flat`: inside a table made for layout (a signature), whose cells run on as text; the
/// renderer's table would make a header of the first row and drop the line breaks. A table with
/// header cells is data and stays a table.
fn clean(element: ElementRef, flat: bool, out: &mut String) {
    let mut name = element.value().name();
    if DROP.contains(&name) || hidden(element) {
        return;
    }
    let flat = match name {
        "table" => !element
            .descendants()
            .filter_map(ElementRef::wrap)
            .any(|e| e.value().name() == "th"),
        _ => flat,
    };
    let mut end = "";
    if flat {
        match name {
            "table" | "thead" | "tbody" | "tfoot" => name = "",
            "tr" => name = "div",
            "td" | "th" => {
                name = "span";
                end = " \u{a0}\u{a0}";
            }
            _ => {}
        }
    }
    let keep = KEEP.contains(&name);
    if keep {
        out.push('<');
        out.push_str(name);
        let attr = |key: &str| element.value().attr(key);
        if name == "a"
            && let Some(href) = attr("href").map(str::trim)
            && ["http://", "https://", "mailto:"]
                .iter()
                .any(|scheme| href.to_lowercase().starts_with(scheme))
        {
            out.push_str(" href=\"");
            escape(href, out);
            out.push('"');
        }
        for key in ["colspan", "rowspan"] {
            if matches!(name, "td" | "th")
                && let Some(n) = attr(key).and_then(|v| v.trim().parse::<u8>().ok())
            {
                out.push_str(&format!(" {key}=\"{n}\""));
            }
        }
        out.push('>');
    }
    for child in element.children() {
        match child.value() {
            Node::Text(text) => escape(text, out),
            Node::Element(_) => {
                if let Some(child) = ElementRef::wrap(child) {
                    clean(child, flat, out);
                }
            }
            _ => {}
        }
    }
    out.push_str(end);
    if keep && !matches!(name, "br" | "hr") {
        out.push_str("</");
        out.push_str(name);
        out.push('>');
    }
    // The renderer puts no space between paragraphs: a blank line after each.
    if name == "p" {
        out.push_str("<div>\u{a0}</div>");
    }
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
    if let Some((end, _)) = out.char_indices().nth(LIMIT) {
        out.truncate(end);
        out.push_str("\n\n[The rest of the message is not shown]");
        return out;
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::{to_rich, to_text};

    #[test]
    fn rich_keeps_formatting_and_drops_anything_that_loads() {
        let html = "<html><head><style>p{color:red}</style></head><body onload=\"x()\">\
            <p style=\"display: none\">preview</p>\
            <p>Hi <b>there</b> <a href=\"https://a.example/x?a=1&b=2\">link</a> \
            <a href=\"javascript:evil()\">bad</a><img src=\"https://t.example/p.gif\"></p>\
            <script>alert(1)</script><o:p>kept</o:p>\
            <table><tr><th colspan=\"2\">cell</th></tr></table>\
            <table><tr><td>a<br>b</td><td>c</td></tr></table></body></html>";
        let rich = to_rich("HTML", html).unwrap();
        assert!(rich.contains("<b>there</b>"));
        assert!(rich.contains("<a href=\"https://a.example/x?a=1&amp;b=2\">link</a>"));
        assert!(rich.contains("<a>bad</a>"));
        assert!(rich.contains("<th colspan=\"2\">cell</th>"));
        // A layout table (no header cell) runs on as lines of text.
        assert!(rich.contains("<div><span>a<br>b \u{a0}\u{a0}</span><span>c"));
        assert!(rich.contains("kept"));
        for gone in [
            "preview",
            "img",
            "script",
            "alert",
            "color:red",
            "javascript",
            "onload",
        ] {
            assert!(!rich.contains(gone), "{gone} in {rich}");
        }
        assert_eq!(to_rich("Text", "<b>x</b>"), None);
    }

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
    fn a_body_over_the_limit_is_cut_and_says_so() {
        let long = "word ".repeat(40_000);
        let text = to_text("Text", &long);
        assert!(text.ends_with("[The rest of the message is not shown]"));
        assert!(text.chars().count() < 100_100);
        assert!(!to_text("Text", "short").contains("not shown"));
    }

    #[test]
    fn plain_text_keeps_lines_and_collapses_blank_runs() {
        assert_eq!(to_text("Text", "a\r\n\r\n\r\n  b \r\n"), "a\n\nb");
    }
}

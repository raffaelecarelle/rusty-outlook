//! Message body as plain text, and for HTML mail a cleaned copy to show with its formatting.
//! Remote HTML is never rendered as it comes: no styles, no scripts, no links that load
//! anything, and a picture only as a data URL that `images` fetched.

use std::collections::HashMap;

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
    "head", "script", "style", "title", "meta", "link", "svg", "iframe", "object", "embed", "form",
    "button", "input", "select", "textarea", "video", "audio", "canvas", "noscript", "map", "area",
    "base",
];

/// The HTML of an HTML message reduced to formatting only: structure, bold, italic, lists,
/// tables and links to web or mail addresses. `None` for a plain-text message. A picture stays
/// only when `images` has its `src` (see `image_sources`), as that data URL.
pub fn to_rich(
    content_type: &str,
    content: &str,
    images: &HashMap<String, String>,
) -> Option<String> {
    if !content_type.eq_ignore_ascii_case("html") || content.len() > RICH_LIMIT {
        return None;
    }
    let document = Html::parse_document(content);
    let mut out = String::new();
    for child in document.root_element().children() {
        if let Some(element) = ElementRef::wrap(child) {
            clean(element, false, images, &mut out);
        }
    }
    Some(out)
}

/// The inline style without spaces, lowercase.
fn style_of(element: ElementRef) -> String {
    element
        .value()
        .attr("style")
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// Mail hides text (a preview line, Outlook-only blocks) with inline styles.
fn hidden(element: ElementRef) -> bool {
    let style = style_of(element);
    style.contains("display:none")
        || style.contains("visibility:hidden")
        || style.contains("mso-hide:all")
        || style.contains("font-size:0;")
        || style.ends_with("font-size:0")
}

/// A size in pixels: the `width` or `height` attribute, else the same in the inline style
/// (`px` or `pt`; Outlook writes sizes only there).
fn dimension(element: ElementRef, key: &str) -> Option<u16> {
    if let Some(n) = element
        .value()
        .attr(key)
        .and_then(|v| v.trim().parse().ok())
    {
        return Some(n);
    }
    let style = style_of(element);
    let at = style
        .match_indices(&format!("{key}:"))
        // not max-width, line-height, ...
        .find(|(i, _)| *i == 0 || style.as_bytes()[i - 1] == b';')?
        .0
        + key.len()
        + 1;
    let rest = &style[at..];
    let digits = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let number: f32 = rest[..digits].parse().ok()?;
    match rest[digits..].split(';').next()? {
        "px" => Some(number as u16),
        "pt" => Some((number * 4. / 3.) as u16),
        _ => None,
    }
}

/// A paragraph the mail itself closes up (Outlook writes one per line with margins of 0).
fn tight(element: ElementRef) -> bool {
    let style = style_of(element);
    let mso = element
        .value()
        .attr("class")
        .is_some_and(|c| c.starts_with("Mso"));
    // "margin-bottom:0pt" is zero, "margin-bottom:0.5em" is not.
    let zero = |key: &str| {
        style
            .split(key)
            .skip(1)
            .any(|rest| !rest.starts_with(|c: char| c.is_ascii_digit() || c == '.'))
    };
    mso || zero("margin:0") || zero("margin-bottom:0")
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

fn holds_blocks(element: ElementRef) -> bool {
    element
        .descendants()
        .skip(1)
        .filter_map(ElementRef::wrap)
        .any(|e| {
            matches!(
                e.value().name(),
                "table"
                    | "div"
                    | "p"
                    | "ul"
                    | "ol"
                    | "blockquote"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
            )
        })
}

/// The `src` of the pictures worth fetching: `cid:` (sent along with the mail) and `https:`.
/// At most 12, and not the 1-pixel ones that only tell the sender the mail was opened.
pub fn image_sources(content_type: &str, content: &str) -> Vec<String> {
    // The limit of the layout, not of the simplified copy: a mail laid out must get its pictures.
    if !content_type.eq_ignore_ascii_case("html") || content.len() > crate::prepare::LIMIT {
        return Vec::new();
    }
    let document = Html::parse_document(content);
    let mut found: Vec<String> = Vec::new();
    for element in document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
    {
        let value = element.value();
        if value.name() != "img" || hidden(element) {
            continue;
        }
        let tiny = ["width", "height"]
            .iter()
            .any(|key| dimension(element, key).is_some_and(|n| n <= 2));
        let src = value.attr("src").unwrap_or_default().trim();
        let lower = src.to_lowercase();
        if !tiny
            && (lower.starts_with("cid:") || lower.starts_with("https://"))
            && !found.iter().any(|f| f == src)
        {
            found.push(src.to_owned());
        }
    }
    found.truncate(12);
    found
}

/// `flat`: inside a table made for layout (a signature), whose cells run on as text; the
/// renderer's table would make a header of the first row and drop the line breaks. A table with
/// header cells is data and stays a table.
fn clean(element: ElementRef, flat: bool, images: &HashMap<String, String>, out: &mut String) {
    let mut name = element.value().name();
    if DROP.contains(&name) || hidden(element) {
        return;
    }
    if name == "img" {
        let value = element.value();
        if let Some(url) = value.attr("src").and_then(|src| images.get(src.trim())) {
            out.push_str("<img src=\"");
            out.push_str(url);
            out.push('"');
            for key in ["width", "height"] {
                if let Some(n) = dimension(element, key) {
                    out.push_str(&format!(" {key}=\"{n}\""));
                }
            }
            out.push('>');
        }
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
            // A cell holding blocks (a nested table, a paragraph) is a block; a cell of text
            // and line breaks runs on after its neighbour.
            "td" | "th" if holds_blocks(element) => name = "div",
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
                    clean(child, flat, images, out);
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
    if name == "p" && !tight(element) {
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
    use std::collections::HashMap;

    use super::{image_sources, to_rich, to_text};

    #[test]
    fn pictures_are_found_in_mail_larger_than_the_simplified_limit() {
        let html = format!(
            "<p>{}</p><img src=\"cid:logo@1\" width=\"120\" height=\"30\">",
            "x".repeat(600_000)
        );
        assert_eq!(image_sources("HTML", &html), ["cid:logo@1"]);
    }

    #[test]
    fn a_picture_stays_only_as_a_fetched_data_url() {
        let html = "<p>a</p><img src=\"cid:logo@1\" width=\"120\" height=\"30\">\
            <img src=\"https://t.example/pixel.gif\" width=\"1\" height=\"1\">\
            <img src=\"https://x.example/big.png\"><img src=\"http://plain.example/a.png\">\
            <img src=\"data:image/png;base64,AAAA\">";
        assert_eq!(
            image_sources("HTML", html),
            ["cid:logo@1", "https://x.example/big.png"]
        );
        let mut images = HashMap::new();
        images.insert(
            "cid:logo@1".to_owned(),
            "data:image/png;base64,QQ==".to_owned(),
        );
        let rich = to_rich("HTML", html, &images).unwrap();
        assert!(
            rich.contains("<img src=\"data:image/png;base64,QQ==\" width=\"120\" height=\"30\">")
        );
        assert_eq!(rich.matches("<img").count(), 1, "{rich}");
    }

    #[test]
    fn a_paragraph_gets_a_blank_line_unless_the_mail_closes_it_up() {
        let rich = |html: &str| to_rich("HTML", html, &HashMap::new()).unwrap();
        assert!(rich("<p>a</p>").contains("</p><div>"));
        assert!(rich("<p style=\"margin-top:0pt; margin-bottom:0pt\">a</p>").ends_with("</p>"));
        assert!(rich("<p style=\"margin:0cm\">a</p>").ends_with("</p>"));
        assert!(rich("<p class=\"MsoNormal\">a</p>").ends_with("</p>"));
        assert!(rich("<p style=\"margin-bottom:0.5em\">a</p>").contains("</p><div>"));
    }

    #[test]
    fn a_picture_size_can_come_from_the_style() {
        let html = "<img src=\"cid:a\" style=\"width:237px; height:20.25pt\">\
                    <img src=\"cid:b\" style=\"max-width:90px\">";
        let images: HashMap<_, _> = ["cid:a", "cid:b"]
            .map(|k| (k.to_owned(), "data:image/png;base64,QQ==".to_owned()))
            .into();
        let rich = to_rich("HTML", html, &images).unwrap();
        assert!(rich.contains("width=\"237\" height=\"27\">"), "{rich}");
        assert!(
            rich.contains("<img src=\"data:image/png;base64,QQ==\">"),
            "{rich}"
        );
    }

    #[test]
    fn a_layout_cell_with_blocks_is_a_block() {
        let html = "<table><tr><td><table><tr><td>one</td></tr><tr><td>two</td></tr></table></td></tr></table>";
        let rich = to_rich("HTML", html, &HashMap::new()).unwrap();
        assert!(rich.contains("<div><div><div><span>one"), "{rich}");
    }

    #[test]
    fn rich_keeps_formatting_and_drops_anything_that_loads() {
        let html = "<html><head><style>p{color:red}</style></head><body onload=\"x()\">\
            <p style=\"display: none\">preview</p>\
            <p>Hi <b>there</b> <a href=\"https://a.example/x?a=1&b=2\">link</a> \
            <a href=\"javascript:evil()\">bad</a><img src=\"https://t.example/p.gif\"></p>\
            <script>alert(1)</script><o:p>kept</o:p>\
            <table><tr><th colspan=\"2\">cell</th></tr></table>\
            <table><tr><td>a<br>b</td><td>c</td></tr></table></body></html>";
        let rich = to_rich("HTML", html, &HashMap::new()).unwrap();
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
        assert_eq!(to_rich("Text", "<b>x</b>", &HashMap::new()), None);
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

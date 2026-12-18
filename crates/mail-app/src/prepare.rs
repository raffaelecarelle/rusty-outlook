//! An HTML mail made safe for the layout engine: a shell with a policy that forbids every
//! request but `data:` pictures, the mail's own CSS kept (minus anything that loads), and the
//! pictures already fetched by `images` put in as `data:` URLs.

use std::collections::HashMap;

use scraper::{ElementRef, Html, Node, Selector};

/// Longest HTML laid out; a bigger mail shows as plain text.
pub const LIMIT: usize = 1_500_000;

/// What the page may load: nothing, except `data:` pictures. Styles and the mail's own inline
/// styles run, so its layout is its own.
const POLICY: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// Tags dropped together with everything inside: nothing here may load or run.
const DROP: &[&str] = &[
    "head", "script", "style", "title", "meta", "link", "base", "svg", "math", "iframe", "frame",
    "frameset", "object", "embed", "applet", "form", "input", "button", "select", "textarea",
    "noscript", "audio", "video", "canvas", "map", "area", "template", "source", "track", "param",
];

/// Attributes that survive: layout and looks only, nothing that names an address
/// (`href` and `src` have their own checks).
const ATTRS: &[&str] = &[
    "class",
    "id",
    "width",
    "height",
    "align",
    "valign",
    "bgcolor",
    "border",
    "bordercolor",
    "cellpadding",
    "cellspacing",
    "colspan",
    "rowspan",
    "color",
    "face",
    "size",
    "dir",
    "lang",
    "title",
    "alt",
    "nowrap",
    "span",
    "start",
    "type",
    "value",
    "hspace",
    "vspace",
    "text",
    "link",
    "vlink",
    "alink",
    "clear",
    "noshade",
    "role",
    "scope",
    "headers",
];

const VOID: &[&str] = &["br", "hr", "wbr", "col", "img"];

/// The mail as a complete document for the layout engine. `None` for plain text, an empty
/// body or a mail too big to lay out. `images` maps the `src` of a picture to its `data:` URL;
/// a picture without one is left out.
pub fn prepare(
    content_type: &str,
    content: &str,
    images: &HashMap<String, String>,
) -> Option<String> {
    if !content_type.eq_ignore_ascii_case("html")
        || content.trim().is_empty()
        || content.len() > LIMIT
    {
        return None;
    }
    let document = Html::parse_document(content);
    let mut styles = String::new();
    for element in document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|element| element.value().name() == "style")
    {
        let css: String = element.text().collect();
        styles.push_str("<style>");
        styles.push_str(&clean_css(&css));
        styles.push_str("</style>");
    }
    let body = Selector::parse("body")
        .ok()
        .and_then(|selector| document.select(&selector).next())?;
    let mut inner = String::new();
    attributes(body, &mut inner);
    let attrs = std::mem::take(&mut inner);
    children(body, images, &mut inner);
    Some(format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <style>body{{margin:12px 16px}}</style>{styles}</head><body{attrs}>{inner}</body></html>"
    ))
}

/// The `data:` pictures of an already prepared mail, each mapped to itself: what the simplified
/// renderer (`body::to_rich`) needs to keep them.
pub fn embedded_pictures(prepared: &str) -> HashMap<String, String> {
    let document = Html::parse_document(prepared);
    document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
        .filter(|element| element.value().name() == "img")
        .filter_map(|element| element.value().attr("src"))
        .filter(|src| picture_data(src))
        .map(|src| (src.to_owned(), src.to_owned()))
        .collect()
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

fn allowed_link(href: &str) -> bool {
    let href = href.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| href.starts_with(scheme))
}

fn picture_data(src: &str) -> bool {
    let src = src.trim().to_ascii_lowercase();
    ["png", "jpeg", "jpg", "gif", "webp"]
        .iter()
        .any(|kind| src.starts_with(&format!("data:image/{kind};")))
}

/// The attributes of `element` that stay, each as ` name="value"`.
fn attributes(element: ElementRef, out: &mut String) {
    let name = element.value().name();
    for (key, value) in element.value().attrs() {
        let text = match key {
            "style" => clean_css(value),
            "href" if name == "a" && allowed_link(value) => value.trim().to_owned(),
            key if ATTRS.contains(&key) => value.to_owned(),
            _ => continue,
        };
        out.push(' ');
        out.push_str(key);
        out.push_str("=\"");
        escape(&text, out);
        out.push('"');
    }
}

fn children(parent: ElementRef, images: &HashMap<String, String>, out: &mut String) {
    for child in parent.children() {
        match child.value() {
            Node::Text(text) => escape(text, out),
            Node::Element(_) => {
                if let Some(element) = ElementRef::wrap(child) {
                    write_element(element, images, out);
                }
            }
            _ => {}
        }
    }
}

fn write_element(element: ElementRef, images: &HashMap<String, String>, out: &mut String) {
    let name = element.value().name();
    let style = element.value().attr("style").unwrap_or_default();
    // Outlook-only: hidden in Outlook, but a browser would show it.
    if DROP.contains(&name)
        || style
            .to_ascii_lowercase()
            .replace(char::is_whitespace, "")
            .contains("mso-hide:all")
    {
        return;
    }
    out.push('<');
    out.push_str(name);
    if name == "img" {
        let src = element.value().attr("src").unwrap_or_default().trim();
        let url = images
            .get(src)
            .map(String::as_str)
            .or_else(|| picture_data(src).then_some(src));
        let Some(url) = url else {
            out.truncate(out.len() - "<img".len());
            return;
        };
        out.push_str(" src=\"");
        escape(url, out);
        out.push('"');
    }
    attributes(element, out);
    out.push('>');
    if VOID.contains(&name) {
        return;
    }
    children(element, images, out);
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

/// `haystack` with every `needle` (ASCII, any case) replaced.
fn replace_ci(haystack: &str, needle: &str, with: &str) -> String {
    let lower = haystack.to_ascii_lowercase();
    let mut out = String::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find(needle) {
        out.push_str(&haystack[from..from + at]);
        out.push_str(with);
        from += at + needle.len();
    }
    out.push_str(&haystack[from..]);
    out
}

/// `css` without comments, `@import`, `@font-face`, and any `url(...)` that is not a `data:`
/// picture: the layout and looks stay, anything that would load goes.
fn clean_css(css: &str) -> String {
    // ponytail: backslashes (CSS escapes) and `<` are dropped so nothing can be spelled past
    // these checks or end the <style> tag; the page policy is the backstop either way.
    let mut css: String = css.chars().filter(|c| *c != '\\' && *c != '<').collect();
    while let Some(start) = css.find("/*") {
        let end = css[start + 2..]
            .find("*/")
            .map_or(css.len(), |e| start + 2 + e + 2);
        css.replace_range(start..end, "");
    }
    for (at_rule, block) in [
        ("@import", false),
        ("@charset", false),
        ("@font-face", true),
    ] {
        loop {
            let Some(start) = css.to_ascii_lowercase().find(at_rule) else {
                break;
            };
            let end = if block {
                block_end(&css, start)
            } else {
                css[start..].find(';').map_or(css.len(), |e| start + e + 1)
            };
            css.replace_range(start..end, "");
        }
    }
    let css = urls(&css);
    let mut css = css;
    for word in [
        "expression(",
        "behavior",
        "-moz-binding",
        "javascript:",
        "image-set(",
    ] {
        css = replace_ci(&css, word, "x-blocked");
    }
    css = replace_ci(&css, "https://", "x-blocked://");
    replace_ci(&css, "http://", "x-blocked://")
}

/// Where the `{ ... }` block that starts after `from` ends.
fn block_end(css: &str, from: usize) -> usize {
    let mut depth = 0;
    for (at, c) in css[from..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth <= 0 {
                    return from + at + 1;
                }
            }
            _ => {}
        }
    }
    css.len()
}

/// Every `url(...)` that is not a `data:` picture becomes `none`.
fn urls(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    let mut out = String::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("url(") {
        let start = from + at;
        out.push_str(&css[from..start]);
        let Some(close) = css[start..].find(')') else {
            out.push_str("none");
            return out;
        };
        let end = start + close + 1;
        let inner = css[start + 4..end - 1].trim().trim_matches(['"', '\'']);
        if picture_data(inner) {
            out.push_str(&css[start..end]);
        } else {
            out.push_str("none");
        }
        from = end;
    }
    out.push_str(&css[from..]);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::prepare;

    fn out(html: &str) -> String {
        prepare("HTML", html, &HashMap::new()).expect("html")
    }

    #[test]
    fn scripts_frames_forms_and_handlers_are_removed() {
        let html = "<body onload=\"x()\"><script>alert(1)</script><iframe src=\"https://x/\"></iframe>\
            <object data=\"https://x/o\"></object><embed src=\"https://x/e\">\
            <form action=\"https://x/f\"><input name=a><button>go</button></form>\
            <base href=\"https://x/\"><link rel=stylesheet href=\"https://x/s.css\">\
            <meta http-equiv=refresh content=\"0;url=https://x/\">\
            <p onclick=\"y()\" onmouseover=\"z()\">Ciao <b onerror=\"w()\">mondo</b></p>\
            <img src=\"x\" onerror=\"v()\"><div background=\"https://x/bg.png\">k</div></body>";
        let out = out(html);
        for gone in [
            "<script",
            "alert",
            "<iframe",
            "<object",
            "<embed",
            "<form",
            "<input",
            "<button",
            "<base",
            "<link",
            "http-equiv=\"refresh\"",
            "onclick",
            "onmouseover",
            "onerror",
            "onload",
            "https://x/",
            "action=",
        ] {
            assert!(!out.contains(gone), "{gone} still in {out}");
        }
        assert!(
            out.contains("Ciao") && out.contains("<b>mondo</b>"),
            "{out}"
        );
    }

    #[test]
    fn css_keeps_layout_but_loses_the_network() {
        let html = "<style>@import url(http://x/a); @font-face{font-family:F;src:url(http://x/f)}\
            .a{background:url(http://x/b); color:red; width:600px} \
            .d{background:url(data:image/png;base64,QQ==)} \
            .e{width:expression(alert(1))} @media (max-width:480px){.a{width:100px}}</style>\
            <div class=a>x</div>";
        let out = out(html);
        assert!(
            out.contains("color:red") && out.contains("width:600px"),
            "{out}"
        );
        assert!(out.contains("@media (max-width:480px)"), "{out}");
        assert!(out.contains("url(data:image/png;base64,QQ==)"), "{out}");
        for gone in ["http://x", "@import", "@font-face", "expression"] {
            assert!(!out.contains(gone), "{gone} still in {out}");
        }
    }

    #[test]
    fn css_escapes_cannot_smuggle_a_url() {
        let out = out("<style>.a{background:u\\72l(http://x/b)}</style><p class=a>x</p>");
        assert!(!out.contains("http://x"), "{out}");
    }

    #[test]
    fn inline_style_urls_are_neutralised() {
        let out = out("<p style=\"background:url(http://x/c);margin:0\">x</p>");
        assert!(out.contains("margin:0"), "{out}");
        assert!(!out.contains("http://x"), "{out}");
    }

    #[test]
    fn links_keep_only_web_and_mail_schemes() {
        let out = out(
            "<a href=\"javascript:alert(1)\">a</a><a href=\"file:///etc/passwd\">b</a>\
             <a href=\"data:text/html,x\">c</a><a href=\"https://ok.example/p\">d</a>\
             <a href=\"mailto:me@example.com\">e</a>",
        );
        for gone in ["javascript:", "file:", "data:text"] {
            assert!(!out.contains(gone), "{gone} still in {out}");
        }
        assert!(out.contains("href=\"https://ok.example/p\""), "{out}");
        assert!(out.contains("href=\"mailto:me@example.com\""), "{out}");
    }

    #[test]
    fn an_image_stays_only_with_a_fetched_data_url() {
        let html = "<img src=\"cid:logo\" width=\"40\"><img src=\"https://x/y.png\"><img src=\"https://x/z.png\">";
        let images = HashMap::from([(
            "cid:logo".to_owned(),
            "data:image/png;base64,QQ==".to_owned(),
        )]);
        let out = prepare("HTML", html, &images).unwrap();
        assert!(
            out.contains("<img src=\"data:image/png;base64,QQ==\" width=\"40\">"),
            "{out}"
        );
        assert!(!out.contains("https://x/"), "{out}");
        assert_eq!(out.matches("<img").count(), 1, "{out}");
    }

    #[test]
    fn a_mail_that_sets_its_own_margin_comes_after_the_default_one() {
        // The default margin is only a default: `<body style="margin:0">` and a `body{margin:0}`
        // rule of the mail both win over it (same weight, later or inline).
        let out = out("<style>body{margin:0}</style><p>x</p>");
        assert!(
            out.find("body{margin:12px 16px}").unwrap() < out.find("body{margin:0}").unwrap(),
            "{out}"
        );
    }

    #[test]
    fn the_shell_has_the_policy_first() {
        let out = out("<style>p{color:red}</style><p>x</p>");
        let policy = out.find("Content-Security-Policy").expect("policy");
        assert!(policy < out.find("<style>").unwrap(), "{out}");
        assert!(
            out.contains("default-src 'none'") && out.contains("img-src data:"),
            "{out}"
        );
        assert!(
            out.contains("name=\"viewport\"") && out.contains("body{margin:12px 16px}"),
            "{out}"
        );
        assert!(
            out.find("body{margin:12px 16px}").unwrap() < out.find("p{color:red}").unwrap(),
            "{out}"
        );
    }

    #[test]
    fn embedded_pictures_lists_the_data_urls() {
        let html = "<img src=\"data:image/png;base64,QQ==\"><img src=\"https://x/y.png\">";
        let found = super::embedded_pictures(html);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found["data:image/png;base64,QQ=="],
            "data:image/png;base64,QQ=="
        );
    }

    #[test]
    fn non_html_or_empty_gives_none() {
        assert_eq!(prepare("Text", "<p>x</p>", &HashMap::new()), None);
        assert_eq!(prepare("HTML", "  \n ", &HashMap::new()), None);
    }
}

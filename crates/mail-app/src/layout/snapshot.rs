//! Da `DOMSnapshot.captureSnapshot` al nostro `Layout`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{Color, Font, Item, Layout, MAX_HEIGHT, Rect, Side};

/// Gli stili calcolati chiesti al browser, nell'ordine in cui `parse` li rilegge.
pub const STYLES: &[&str] = &[
    "display",
    "position",
    "color",
    "background-color",
    "background-image",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-decoration-line",
    "text-transform",
    "letter-spacing",
    "line-height",
    "text-align",
    "opacity",
    "visibility",
    "overflow-x",
    "overflow-y",
    "border-top-width",
    "border-top-style",
    "border-top-color",
    "border-right-width",
    "border-right-style",
    "border-right-color",
    "border-bottom-width",
    "border-bottom-style",
    "border-bottom-color",
    "border-left-width",
    "border-left-style",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "box-shadow",
    "z-index",
    "white-space",
];

/// Gli stili di un nodo, per nome.
#[derive(Default, Clone)]
struct Style<'a>(Vec<&'a str>);

impl<'a> Style<'a> {
    fn get(&self, name: &str) -> &'a str {
        STYLES
            .iter()
            .position(|style| *style == name)
            .and_then(|at| self.0.get(at))
            .copied()
            .unwrap_or("")
    }
}

fn pixels(value: &str) -> f32 {
    value.trim().trim_end_matches("px").parse().unwrap_or(0.)
}

fn parse_color(value: &str) -> Option<Color> {
    let value = value.trim();
    let inner = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let mut parts = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|part| !part.is_empty());
    let mut channel = || parts.next()?.parse::<f32>().ok();
    let (r, g, b) = (channel()?, channel()?, channel()?);
    let a = match parts.next() {
        Some(alpha) => match alpha.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok()? / 100.,
            None => alpha.parse::<f32>().ok()?,
        },
        None => 1.,
    };
    Some(Color {
        r: r.clamp(0., 255.) as u8,
        g: g.clamp(0., 255.) as u8,
        b: b.clamp(0., 255.) as u8,
        a: a.clamp(0., 1.),
    })
}

/// Un raggio come "16px", "50%" o "16px 8px" (si tiene il primo valore).
fn radius(value: &str, rect: &Rect) -> f32 {
    let first = value.split_whitespace().next().unwrap_or("");
    match first.strip_suffix('%') {
        Some(percent) => percent.parse::<f32>().unwrap_or(0.) / 100. * rect.w.min(rect.h),
        None => pixels(first),
    }
}

fn font(style: &Style) -> Font {
    let family = style
        .get("font-family")
        .split(',')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_owned();
    let weight = match style.get("font-weight") {
        "normal" | "" => 400,
        "bold" => 700,
        other => other.parse().unwrap_or(400),
    };
    Font {
        family,
        size: match pixels(style.get("font-size")) {
            size if size > 0. => size,
            _ => 16.,
        },
        weight,
        italic: matches!(style.get("font-style"), "italic" | "oblique"),
        letter_spacing: pixels(style.get("letter-spacing")),
    }
}

fn allowed_link(href: &str) -> bool {
    let href = href.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| href.starts_with(scheme))
}

fn rect_of(value: &Value) -> Option<Rect> {
    let v = value.as_array()?;
    Some(Rect {
        x: v.first()?.as_f64()? as f32,
        y: v.get(1)?.as_f64()? as f32,
        w: v.get(2)?.as_f64()? as f32,
        h: v.get(3)?.as_f64()? as f32,
    })
}

fn indexes(value: &Value) -> Vec<i64> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_i64().unwrap_or(-1))
                .collect()
        })
        .unwrap_or_default()
}

fn transform(text: &str, how: &str) -> String {
    match how {
        "uppercase" => text.to_uppercase(),
        "lowercase" => text.to_lowercase(),
        "capitalize" => {
            let mut start = true;
            text.chars()
                .map(|c| {
                    let out = if start {
                        c.to_uppercase().next().unwrap_or(c)
                    } else {
                        c
                    };
                    start = c.is_whitespace();
                    out
                })
                .collect()
        }
        _ => text.to_owned(),
    }
}

/// Legge lo snapshot del browser (`computedStyles` = `STYLES`, con ordine di pittura) e ne
/// ricava il `Layout` alla larghezza `width`.
pub fn parse(snapshot: &Value, width: f32) -> Result<Layout, String> {
    let strings: Vec<&str> = snapshot["strings"]
        .as_array()
        .ok_or("snapshot senza stringhe")?
        .iter()
        .map(|string| string.as_str().unwrap_or(""))
        .collect();
    let string = |index: i64| -> &str {
        usize::try_from(index)
            .ok()
            .and_then(|index| strings.get(index))
            .copied()
            .unwrap_or("")
    };
    let doc = snapshot["documents"]
        .get(0)
        .ok_or("snapshot senza documento")?;
    let nodes = &doc["nodes"];
    let layout = &doc["layout"];
    let boxes = &doc["textBoxes"];

    let parent = indexes(&nodes["parentIndex"]);
    let kind = indexes(&nodes["nodeType"]);
    let name = indexes(&nodes["nodeName"]);
    let attributes = nodes["attributes"].as_array().cloned().unwrap_or_default();
    let layout_node = indexes(&layout["nodeIndex"]);
    let bounds: Vec<Option<Rect>> = layout["bounds"]
        .as_array()
        .map(|items| items.iter().map(rect_of).collect())
        .unwrap_or_default();
    let style_rows = layout["styles"].as_array().cloned().unwrap_or_default();
    let layout_text = indexes(&layout["text"]);
    let paint = indexes(&layout["paintOrders"]);
    if layout_node.is_empty() || bounds.len() != layout_node.len() {
        return Err("snapshot senza layout".into());
    }

    let style_of = |layout_index: usize| -> Style {
        Style(
            style_rows
                .get(layout_index)
                .map(|row| indexes(row).into_iter().map(string).collect())
                .unwrap_or_default(),
        )
    };
    let by_dom: HashMap<usize, usize> = layout_node
        .iter()
        .enumerate()
        .filter_map(|(at, node)| Some((usize::try_from(*node).ok()?, at)))
        .collect();
    let mut boxes_of: HashMap<usize, Vec<usize>> = HashMap::new();
    for (at, layout_index) in indexes(&boxes["layoutIndex"]).into_iter().enumerate() {
        if let Ok(layout_index) = usize::try_from(layout_index) {
            boxes_of.entry(layout_index).or_default().push(at);
        }
    }
    let box_bounds: Vec<Option<Rect>> = boxes["bounds"]
        .as_array()
        .map(|items| items.iter().map(rect_of).collect())
        .unwrap_or_default();
    let box_start = indexes(&boxes["start"]);
    let box_length = indexes(&boxes["length"]);

    let attribute = |dom: usize, wanted: &str| -> Option<&str> {
        let flat = attributes.get(dom)?.as_array()?;
        flat.chunks(2)
            .find(|pair| string(pair[0].as_i64().unwrap_or(-1)) == wanted)
            .and_then(|pair| pair.get(1))
            .map(|value| string(value.as_i64().unwrap_or(-1)))
    };
    let tag = |dom: usize| string(name.get(dom).copied().unwrap_or(-1)).to_ascii_uppercase();
    // L'`<a>` con un indirizzo ammesso più vicino, partendo da `dom`.
    let anchor_of = |mut dom: usize| -> Option<(usize, String)> {
        for _ in 0..64 {
            if kind.get(dom) == Some(&1)
                && tag(dom) == "A"
                && let Some(href) = attribute(dom, "href")
                && allowed_link(href)
            {
                return Some((dom, href.trim().to_owned()));
            }
            dom = usize::try_from(*parent.get(dom)?).ok()?;
        }
        None
    };

    // Il link di un pezzo (riga di testo, immagine) dentro un `<a>` in linea; un `<a>` a blocchi
    // ha un link solo, su tutta la sua area.
    let inline_link = |dom: usize, rect: Rect| -> Option<Item> {
        let (anchor, href) = anchor_of(dom)?;
        let inline = by_dom
            .get(&anchor)
            .is_none_or(|&at| style_of(at).get("display") == "inline");
        inline.then_some(Item::Link { rect, href })
    };

    let mut order: Vec<usize> = (0..layout_node.len()).collect();
    if paint.len() == layout_node.len() {
        order.sort_by_key(|at| paint[*at]);
    }

    let mut items = vec![];
    let mut links = vec![];
    let mut block_anchors: Vec<usize> = vec![];
    let mut seen_anchors = HashSet::new();
    let mut lowest: f32 = 0.;
    for at in order {
        let Ok(dom) = usize::try_from(layout_node[at]) else {
            continue;
        };
        let Some(rect) = bounds[at] else { continue };
        match kind.get(dom) {
            Some(1) => {
                let style = style_of(at);
                if style.get("visibility") == "hidden" || style.get("display") == "none" {
                    continue;
                }
                let tag = tag(dom);
                let rect = if tag == "HTML" || tag == "BODY" {
                    Rect {
                        x: 0.,
                        y: 0.,
                        w: width,
                        h: doc["contentHeight"].as_f64().unwrap_or(0.) as f32,
                    }
                } else {
                    rect
                };
                lowest = lowest.max(rect.y + rect.h);
                if tag == "IMG" {
                    if let Some(data) = attribute(dom, "src").filter(|src| src.starts_with("data:"))
                    {
                        items.push(Item::Image {
                            rect,
                            data: data.to_owned(),
                        });
                        links.extend(inline_link(dom, rect));
                    }
                    continue;
                }
                let background = parse_color(style.get("background-color")).filter(|c| c.a > 0.);
                let side = |edge: &str| -> Option<Side> {
                    let width = pixels(style.get(&format!("border-{edge}-width")));
                    let drawn = !matches!(
                        style.get(&format!("border-{edge}-style")),
                        "none" | "hidden" | ""
                    );
                    let color = parse_color(style.get(&format!("border-{edge}-color")))?;
                    (width > 0. && drawn && color.a > 0.).then_some(Side { width, color })
                };
                let borders = [side("top"), side("right"), side("bottom"), side("left")];
                let radii = [
                    radius(style.get("border-top-left-radius"), &rect),
                    radius(style.get("border-top-right-radius"), &rect),
                    radius(style.get("border-bottom-right-radius"), &rect),
                    radius(style.get("border-bottom-left-radius"), &rect),
                ];
                let clip =
                    style.get("overflow-x") != "visible" && !style.get("overflow-x").is_empty();
                if background.is_some() || borders.iter().any(Option::is_some) {
                    items.push(Item::Box {
                        rect,
                        background,
                        borders,
                        radii,
                        clip,
                    });
                }
                if tag == "A"
                    && style.get("display") != "inline"
                    && anchor_of(dom).is_some_and(|(anchor, _)| anchor == dom)
                    && seen_anchors.insert(dom)
                {
                    block_anchors.push(dom);
                }
            }
            Some(3) => {
                let Some(parent_dom) = usize::try_from(parent[dom]).ok() else {
                    continue;
                };
                let Some(&parent_layout) = by_dom.get(&parent_dom) else {
                    continue;
                };
                let style = style_of(parent_layout);
                if style.get("visibility") == "hidden" {
                    continue;
                }
                let full: Vec<u16> = string(layout_text.get(at).copied().unwrap_or(-1))
                    .encode_utf16()
                    .collect();
                let preformatted = style.get("white-space").starts_with("pre");
                let color = parse_color(style.get("color")).unwrap_or(Color::BLACK);
                let decoration = style.get("text-decoration-line");
                for &piece in boxes_of.get(&at).into_iter().flatten() {
                    let Some(Some(rect)) = box_bounds.get(piece) else {
                        continue;
                    };
                    let start = usize::try_from(box_start[piece])
                        .unwrap_or(0)
                        .min(full.len());
                    let end =
                        (start + usize::try_from(box_length[piece]).unwrap_or(0)).min(full.len());
                    let raw = String::from_utf16_lossy(&full[start..end]);
                    let text = if preformatted {
                        raw.trim_end_matches('\n').to_owned()
                    } else {
                        // One space stays at each end where there was whitespace: the box is as
                        // wide as the text drawn with them, and the neighbours depend on it.
                        let words = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                        if words.is_empty() {
                            words
                        } else {
                            let lead = raw.starts_with(char::is_whitespace);
                            let trail = raw.ends_with(char::is_whitespace);
                            format!(
                                "{}{words}{}",
                                if lead { " " } else { "" },
                                if trail { " " } else { "" }
                            )
                        }
                    };
                    if text.is_empty() {
                        continue;
                    }
                    lowest = lowest.max(rect.y + rect.h);
                    items.push(Item::Text {
                        rect: *rect,
                        text: transform(&text, style.get("text-transform")),
                        font: font(&style),
                        color,
                        underline: decoration.contains("underline"),
                        strike: decoration.contains("line-through"),
                    });
                    links.extend(inline_link(dom, *rect));
                }
            }
            _ => {}
        }
    }
    for dom in block_anchors {
        if let (Some(&at), Some((_, href))) = (by_dom.get(&dom), anchor_of(dom))
            && let Some(rect) = bounds[at]
        {
            links.push(Item::Link { rect, href });
        }
    }
    items.extend(links);

    let content = doc["contentHeight"].as_f64().unwrap_or(0.) as f32;
    let mut height = if content > 0. { content } else { lowest };
    let truncated = height > MAX_HEIGHT;
    if truncated {
        height = MAX_HEIGHT;
        items.retain(|item| item.rect().y < MAX_HEIGHT);
    }
    Ok(Layout {
        width,
        height,
        truncated,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Color, Item, Rect};
    use serde_json::{Value, json};

    /// Costruisce a mano uno snapshot `DOMSnapshot.captureSnapshot` con solo ciò che serve.
    struct Snap {
        strings: Vec<String>,
        parent: Vec<i64>,
        kind: Vec<i64>,
        name: Vec<i64>,
        attributes: Vec<Value>,
        layout_node: Vec<i64>,
        bounds: Vec<Value>,
        styles: Vec<Value>,
        text: Vec<i64>,
        boxes: Vec<(usize, [f32; 4], usize, usize)>,
    }

    impl Snap {
        fn new() -> Snap {
            Snap {
                strings: vec![String::new()],
                parent: vec![],
                kind: vec![],
                name: vec![],
                attributes: vec![],
                layout_node: vec![],
                bounds: vec![],
                styles: vec![],
                text: vec![],
                boxes: vec![],
            }
        }

        fn string(&mut self, s: &str) -> i64 {
            if let Some(at) = self.strings.iter().position(|x| x == s) {
                return at as i64;
            }
            self.strings.push(s.to_owned());
            (self.strings.len() - 1) as i64
        }

        fn style_row(&mut self, set: &[(&str, &str)]) -> Value {
            let row: Vec<i64> = STYLES
                .iter()
                .map(|name| {
                    let value = set
                        .iter()
                        .find(|(key, _)| key == name)
                        .map_or("", |(_, v)| *v);
                    self.string(value)
                })
                .collect();
            json!(row)
        }

        /// Un elemento con il suo layout; `None` come `rect` = nessun layout (display: none).
        fn element(
            &mut self,
            parent: i64,
            name: &str,
            attrs: &[(&str, &str)],
            rect: Option<[f32; 4]>,
            style: &[(&str, &str)],
        ) -> usize {
            let node = self.kind.len();
            let name = self.string(name);
            let mut flat = vec![];
            for (key, value) in attrs {
                flat.push(self.string(key));
                flat.push(self.string(value));
            }
            self.parent.push(parent);
            self.kind.push(1);
            self.name.push(name);
            self.attributes.push(json!(flat));
            if let Some(rect) = rect {
                let row = self.style_row(style);
                self.layout_node.push(node as i64);
                self.bounds.push(json!(rect));
                self.styles.push(row);
                self.text.push(-1);
            }
            node
        }

        /// Un nodo di testo; `lines` = (rettangolo, inizio, lunghezza) di ogni riga.
        fn text_node(&mut self, parent: usize, text: &str, lines: &[([f32; 4], usize, usize)]) {
            let node = self.kind.len();
            let name = self.string("#text");
            let value = self.string(text);
            self.parent.push(parent as i64);
            self.kind.push(3);
            self.name.push(name);
            self.attributes.push(json!([]));
            let layout_index = self.layout_node.len();
            self.layout_node.push(node as i64);
            self.bounds.push(json!(lines[0].0));
            let empty = self.style_row(&[]);
            self.styles.push(empty);
            self.text.push(value);
            for (rect, start, length) in lines {
                self.boxes.push((layout_index, *rect, *start, *length));
            }
        }

        fn json(&self, content_height: f32) -> Value {
            let paint: Vec<usize> = (0..self.layout_node.len()).collect();
            json!({
                "strings": self.strings,
                "documents": [{
                    "contentWidth": 620,
                    "contentHeight": content_height,
                    "nodes": {
                        "parentIndex": self.parent,
                        "nodeType": self.kind,
                        "nodeName": self.name,
                        "attributes": self.attributes,
                    },
                    "layout": {
                        "nodeIndex": self.layout_node,
                        "bounds": self.bounds,
                        "styles": self.styles,
                        "text": self.text,
                        "paintOrders": paint,
                    },
                    "textBoxes": {
                        "layoutIndex": self.boxes.iter().map(|b| b.0).collect::<Vec<_>>(),
                        "bounds": self.boxes.iter().map(|b| b.1).collect::<Vec<_>>(),
                        "start": self.boxes.iter().map(|b| b.2).collect::<Vec<_>>(),
                        "length": self.boxes.iter().map(|b| b.3).collect::<Vec<_>>(),
                    },
                }],
            })
        }
    }

    fn html_body(s: &mut Snap) -> usize {
        let html = s.element(
            -1,
            "HTML",
            &[],
            Some([0., 0., 620., 100.]),
            &[("display", "block")],
        );
        s.element(
            html as i64,
            "BODY",
            &[],
            Some([0., 0., 620., 100.]),
            &[("display", "block")],
        )
    }

    #[test]
    fn card_becomes_box_text_and_link() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let card = s.element(
            body as i64,
            "DIV",
            &[],
            Some([10., 10., 300., 80.]),
            &[
                ("display", "block"),
                ("background-color", "rgb(232, 241, 255)"),
                ("border-top-left-radius", "16px"),
                ("border-top-right-radius", "16px"),
                ("border-bottom-right-radius", "16px"),
                ("border-bottom-left-radius", "16px"),
            ],
        );
        let p = s.element(
            card as i64,
            "P",
            &[],
            Some([20., 20., 100., 20.]),
            &[
                ("display", "block"),
                ("font-size", "16px"),
                ("font-weight", "700"),
            ],
        );
        s.text_node(p, "Hello", &[([20., 20., 40., 20.], 0, 5)]);
        let a = s.element(
            card as i64,
            "A",
            &[("href", "https://example.com")],
            Some([20., 50., 60., 20.]),
            &[("display", "inline")],
        );
        s.text_node(a, "Link", &[([20., 50., 60., 20.], 0, 4)]);
        let layout = parse(&s.json(100.), 620.).unwrap();

        let card_box = layout.items.iter().find_map(|item| match item {
            Item::Box {
                rect,
                background,
                radii,
                ..
            } if rect.w == 300. => Some((*background, *radii)),
            _ => None,
        });
        assert_eq!(
            card_box,
            Some((
                Some(Color {
                    r: 232,
                    g: 241,
                    b: 255,
                    a: 1.0
                }),
                [16.; 4]
            ))
        );
        let hello = layout.items.iter().find_map(|item| match item {
            Item::Text { text, font, .. } if text == "Hello" => Some(font.weight),
            _ => None,
        });
        assert_eq!(hello, Some(700));
        let link_rect = layout.items.iter().find_map(|item| match item {
            Item::Link { rect, href } if href == "https://example.com" => Some(*rect),
            _ => None,
        });
        assert_eq!(
            link_rect,
            Some(Rect {
                x: 20.,
                y: 50.,
                w: 60.,
                h: 20.
            })
        );
    }

    #[test]
    fn hidden_nodes_are_skipped() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let hidden = s.element(
            body as i64,
            "DIV",
            &[],
            Some([0., 0., 100., 20.]),
            &[
                ("display", "block"),
                ("visibility", "hidden"),
                ("background-color", "rgb(1, 2, 3)"),
            ],
        );
        s.text_node(hidden, "nascosto", &[([0., 0., 50., 20.], 0, 8)]);
        let gone = s.element(body as i64, "DIV", &[], None, &[]);
        s.text_node(gone, "assente", &[([0., 30., 50., 20.], 0, 7)]);
        let layout = parse(&s.json(100.), 620.).unwrap();
        assert!(
            !layout.items.iter().any(|item| matches!(
                item,
                Item::Text { .. }
                    | Item::Box {
                        background: Some(_),
                        ..
                    }
            )),
            "{:?}",
            layout.items
        );
    }

    #[test]
    fn height_is_cut_at_max_height() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let low = s.element(
            body as i64,
            "DIV",
            &[],
            Some([0., 29_000., 100., 20.]),
            &[("display", "block")],
        );
        s.text_node(low, "dentro", &[([0., 29_000., 50., 20.], 0, 6)]);
        let far = s.element(
            body as i64,
            "DIV",
            &[],
            Some([0., 31_000., 100., 20.]),
            &[("display", "block")],
        );
        s.text_node(far, "fuori", &[([0., 31_000., 50., 20.], 0, 5)]);
        let layout = parse(&s.json(40_000.), 620.).unwrap();
        assert_eq!(layout.height, crate::layout::MAX_HEIGHT);
        assert!(layout.truncated);
        let texts: Vec<&str> = layout
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["dentro"]);
    }

    #[test]
    fn collapsed_whitespace_keeps_one_space_at_each_end_of_a_run() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let p = s.element(
            body as i64,
            "P",
            &[],
            Some([0., 0., 300., 20.]),
            &[("display", "block")],
        );
        // The box is as wide as " mail   with " drawn, spaces included; the text must say so,
        // or the neighbours of an inline run (bold, italic) touch.
        s.text_node(p, "  mail   with\n ", &[([10., 0., 68., 20.], 0, 15)]);
        let layout = parse(&s.json(100.), 620.).unwrap();
        let texts: Vec<&str> = layout
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, [" mail with "]);
    }

    #[test]
    fn an_image_keeps_its_data_url() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        s.element(
            body as i64,
            "IMG",
            &[("src", "data:image/png;base64,QQ==")],
            Some([5., 5., 30., 20.]),
            &[("display", "inline")],
        );
        let layout = parse(&s.json(100.), 620.).unwrap();
        assert!(layout.items.contains(&Item::Image {
            rect: Rect {
                x: 5.,
                y: 5.,
                w: 30.,
                h: 20.
            },
            data: "data:image/png;base64,QQ==".into(),
        }));
    }

    #[test]
    fn unknown_font_family_keeps_the_first_name() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let p = s.element(
            body as i64,
            "P",
            &[],
            Some([0., 0., 100., 20.]),
            &[
                ("display", "block"),
                ("font-family", "\"Foo Bar\", Arial, sans-serif"),
            ],
        );
        s.text_node(p, "x", &[([0., 0., 10., 20.], 0, 1)]);
        let layout = parse(&s.json(100.), 620.).unwrap();
        let family = layout.items.iter().find_map(|item| match item {
            Item::Text { font, .. } => Some(font.family.clone()),
            _ => None,
        });
        assert_eq!(family.as_deref(), Some("Foo Bar"));
    }

    #[test]
    fn non_web_links_and_garbage_input_give_no_link_and_no_panic() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let a = s.element(
            body as i64,
            "A",
            &[("href", "javascript:alert(1)")],
            Some([0., 0., 40., 20.]),
            &[("display", "inline")],
        );
        s.text_node(a, "x", &[([0., 0., 40., 20.], 0, 1)]);
        let layout = parse(&s.json(100.), 620.).unwrap();
        assert!(
            !layout
                .items
                .iter()
                .any(|item| matches!(item, Item::Link { .. }))
        );
        assert!(parse(&json!({}), 620.).is_err());
        assert!(parse(&json!({"strings": [], "documents": []}), 620.).is_err());
    }

    #[test]
    fn a_button_link_covers_its_whole_area_once() {
        let mut s = Snap::new();
        let body = html_body(&mut s);
        let a = s.element(
            body as i64,
            "A",
            &[("href", "https://example.com/go")],
            Some([10., 10., 120., 40.]),
            &[
                ("display", "inline-block"),
                ("background-color", "rgb(0, 90, 200)"),
            ],
        );
        s.text_node(a, "Vai", &[([30., 20., 30., 20.], 0, 3)]);
        let layout = parse(&s.json(100.), 620.).unwrap();
        let links: Vec<Rect> = layout
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Link { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            [Rect {
                x: 10.,
                y: 10.,
                w: 120.,
                h: 40.
            }]
        );
    }
}

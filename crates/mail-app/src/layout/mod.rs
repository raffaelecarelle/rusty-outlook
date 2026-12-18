//! Il layout di una mail HTML calcolato dal browser: scatole, testi, immagini e link già
//! posizionati. Il pittore (`canvas`) lo disegna, il lettore (`snapshot`) lo ricava dallo
//! snapshot del DOM.

pub mod canvas;
pub mod engine;
pub mod select;
pub mod snapshot;

/// Altezza massima di una mail: oltre, il layout viene tagliato (`Layout::truncated`).
pub const MAX_HEIGHT: f32 = 30_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Color {
    pub const BLACK: Color = Color {
        r: 0,
        g: 0,
        b: 0,
        a: 1.0,
    };
}

/// Un bordo: larghezza e colore.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    pub width: f32,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: String,
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub letter_spacing: f32,
}

impl Default for Font {
    fn default() -> Self {
        Font {
            family: String::new(),
            size: 16.,
            weight: 400,
            italic: false,
            letter_spacing: 0.,
        }
    }
}

/// Una voce da dipingere, nell'ordine di pittura (le ultime stanno sopra).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Sfondo e bordi di un elemento. Bordi in ordine alto, destra, basso, sinistra; raggi in
    /// ordine alto-sinistra, alto-destra, basso-destra, basso-sinistra.
    Box {
        rect: Rect,
        background: Option<Color>,
        borders: [Option<Side>; 4],
        radii: [f32; 4],
        clip: bool,
    },
    /// Una riga di testo già spezzata dal browser.
    Text {
        rect: Rect,
        text: String,
        font: Font,
        color: Color,
        underline: bool,
        strike: bool,
    },
    /// `data` è l'URL `data:` dell'immagine.
    Image {
        rect: Rect,
        data: String,
    },
    Link {
        rect: Rect,
        href: String,
    },
}

impl Item {
    pub fn rect(&self) -> Rect {
        match self {
            Item::Box { rect, .. }
            | Item::Text { rect, .. }
            | Item::Image { rect, .. }
            | Item::Link { rect, .. } => *rect,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// La mail era più alta di `MAX_HEIGHT` e il resto è stato tagliato.
    pub truncated: bool,
    pub items: Vec<Item>,
}

impl Layout {
    /// L'indirizzo del link sopra al punto, se c'è: vince quello dipinto per ultimo.
    pub fn link_at(&self, x: f32, y: f32) -> Option<&str> {
        self.items.iter().rev().find_map(|item| match item {
            Item::Link { rect, href } if rect.contains(x, y) => Some(href.as_str()),
            _ => None,
        })
    }

    /// Le voci che toccano la fascia verticale `top..bottom`.
    pub fn visible(&self, top: f32, bottom: f32) -> impl Iterator<Item = &Item> {
        self.visible_indexed(top, bottom).map(|(_, item)| item)
    }

    /// Come `visible`, con l'indice di ogni voce in `items`.
    pub fn visible_indexed(&self, top: f32, bottom: f32) -> impl Iterator<Item = (usize, &Item)> {
        self.items.iter().enumerate().filter(move |(_, item)| {
            let rect = item.rect();
            rect.y < bottom && rect.y + rect.h > top
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(x: f32, y: f32, s: &str) -> Item {
        Item::Text {
            rect: Rect {
                x,
                y,
                w: 40.,
                h: 20.,
            },
            text: s.into(),
            font: Font::default(),
            color: Color::BLACK,
            underline: false,
            strike: false,
        }
    }

    fn link(x: f32, y: f32, w: f32, h: f32, href: &str) -> Item {
        Item::Link {
            rect: Rect { x, y, w, h },
            href: href.into(),
        }
    }

    fn layout(items: Vec<Item>) -> Layout {
        Layout {
            width: 600.,
            height: 400.,
            truncated: false,
            items,
        }
    }

    #[test]
    fn plain_text_joins_lines_in_reading_order() {
        let layout = layout(vec![
            text(50., 2., "due"),
            text(0., 0., "uno"),
            text(0., 40., "tre"),
        ]);
        assert_eq!(layout.plain_text(), "uno due\ntre");
    }

    #[test]
    fn plain_text_trusts_the_spaces_inside_adjacent_texts() {
        // Boxes as Chrome gives them for `this is <b>HTML</b> mail with`: they touch, and the
        // spaces live inside the texts. Nothing is doubled, nothing is lost.
        let wide = |x: f32, w: f32, s: &str| Item::Text {
            rect: Rect {
                x,
                y: 0.,
                w,
                h: 20.,
            },
            text: s.into(),
            font: Font::default(),
            color: Color::BLACK,
            underline: false,
            strike: false,
        };
        let layout = layout(vec![
            wide(8., 41.8, "this is "),
            wide(49.8, 48.9, "HTML"),
            wide(98.7, 68.9, " mail with "),
            wide(250., 30., "far"),
        ]);
        // A gap of 80 px with no spaces: a space; a line end drops its trailing space.
        assert_eq!(layout.plain_text(), "this is HTML mail with far");
        let second_line = Layout {
            items: vec![wide(0., 40., "one "), wide(0., 40., "two")]
                .into_iter()
                .enumerate()
                .map(|(n, item)| match item {
                    Item::Text {
                        rect,
                        text,
                        font,
                        color,
                        underline,
                        strike,
                    } => Item::Text {
                        rect: Rect {
                            y: n as f32 * 40.,
                            ..rect
                        },
                        text,
                        font,
                        color,
                        underline,
                        strike,
                    },
                    other => other,
                })
                .collect(),
            ..Layout::default()
        };
        assert_eq!(second_line.plain_text(), "one\ntwo");
    }

    #[test]
    fn link_at_finds_the_topmost_link_under_the_point() {
        let layout = layout(vec![
            link(0., 0., 100., 100., "https://below.example"),
            link(10., 10., 20., 20., "https://above.example"),
        ]);
        assert_eq!(layout.link_at(15., 15.), Some("https://above.example"));
        assert_eq!(layout.link_at(80., 80.), Some("https://below.example"));
        assert_eq!(layout.link_at(300., 300.), None);
    }

    #[test]
    fn visible_skips_items_outside_the_band() {
        let layout = layout(vec![
            text(0., 0., "sopra"),
            text(0., 150., "dentro"),
            text(0., 350., "sotto"),
        ]);
        let seen: Vec<&str> = layout
            .visible(100., 200.)
            .filter_map(|item| match item {
                Item::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(seen, ["dentro"]);
    }
}

//! La selezione del testo col mouse, come modello puro: dove si trova un punto, che parti dei
//! testi sono selezionate, che testo ne esce. Il pittore (`canvas`) misura i caratteri.

use std::ops::Range;

use super::{Item, Layout};

/// Un punto nel testo: la voce (indice in `Layout::items`, che deve essere un testo) e il byte
/// in quel testo (sempre al confine di un carattere).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
    pub item: usize,
    pub offset: usize,
}

/// La parte selezionata di un testo. `new_line`: comincia una riga nuova rispetto al pezzo
/// prima (il primo pezzo non ha un prima). `gap`: tra i due c'è uno spazio vuoto visibile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub item: usize,
    pub range: Range<usize>,
    pub new_line: bool,
    pub gap: bool,
}

impl Layout {
    fn text_of(&self, item: usize) -> Option<(&super::Rect, &str)> {
        match self.items.get(item)? {
            Item::Text { rect, text, .. } => Some((rect, text.as_str())),
            _ => None,
        }
    }

    /// Gli indici dei testi in ordine di lettura: dall'alto in basso, poi da sinistra a destra.
    pub fn reading_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len())
            .filter(|&at| matches!(self.items[at], Item::Text { .. }))
            .collect();
        order.sort_by(|&a, &b| {
            let (ra, rb) = (self.items[a].rect(), self.items[b].rect());
            ra.y.total_cmp(&rb.y).then(ra.x.total_cmp(&rb.x))
        });
        order
    }

    /// Per ogni testo di `order`: comincia una riga nuova? Due testi sono sulla stessa riga se
    /// il secondo parte a meno di metà altezza dall'inizio della riga.
    pub(super) fn line_starts(&self, order: &[usize]) -> Vec<bool> {
        let mut top: Option<(f32, f32)> = None;
        order
            .iter()
            .map(|&at| {
                let rect = self.items[at].rect();
                let same = matches!(top, Some((y, h)) if rect.y - y < h / 2.);
                if !same {
                    top = Some((rect.y, rect.h));
                }
                !same
            })
            .collect()
    }

    /// Le parti di testo tra `a` e `b` (in un ordine o nell'altro), in ordine di lettura.
    pub fn selected_pieces(&self, a: Pos, b: Pos) -> Vec<Piece> {
        let order = self.reading_order();
        let rank = |pos: Pos| order.iter().position(|&at| at == pos.item);
        let (Some(ra), Some(rb)) = (rank(a), rank(b)) else {
            return Vec::new();
        };
        let ((first, from), (last, to)) = if (ra, a.offset) <= (rb, b.offset) {
            ((ra, a.offset), (rb, b.offset))
        } else {
            ((rb, b.offset), (ra, a.offset))
        };
        let starts = self.line_starts(&order);
        let mut pieces = Vec::new();
        for k in first..=last {
            let Some((_, text)) = self.text_of(order[k]) else {
                continue;
            };
            let start = if k == first { from } else { 0 };
            let end = if k == last {
                to.min(text.len())
            } else {
                text.len()
            };
            if start >= end {
                continue;
            }
            let rect = self.items[order[k]].rect();
            let gap = pieces.last().is_some_and(|before: &Piece| {
                let behind = self.items[before.item].rect();
                behind.x + behind.w + 1. < rect.x
            });
            pieces.push(Piece {
                item: order[k],
                range: start..end,
                new_line: !pieces.is_empty() && starts[k],
                gap,
            });
        }
        pieces
    }

    /// Il testo tra `a` e `b`. Le righe sono separate da un a capo (senza spazi in fondo); due
    /// testi della stessa riga si uniscono così come sono, perché gli spazi stanno dentro ai
    /// testi, e solo se tra i due c'è un vuoto visibile (una cella di tabella accanto all'altra)
    /// e nessuno dei due ha già lo spazio, se ne mette uno.
    pub fn text_between(&self, a: Pos, b: Pos) -> String {
        let mut out = String::new();
        for (n, piece) in self.selected_pieces(a, b).iter().enumerate() {
            let text = self
                .text_of(piece.item)
                .and_then(|(_, text)| text.get(piece.range.clone()))
                .unwrap_or("");
            if n > 0 {
                if piece.new_line {
                    out.truncate(out.trim_end().len());
                    out.push('\n');
                } else if piece.gap
                    && !out.ends_with(char::is_whitespace)
                    && !text.starts_with(char::is_whitespace)
                {
                    out.push(' ');
                }
            }
            out.push_str(text);
        }
        out
    }

    /// Tutto il testo della mail, in ordine di lettura.
    pub fn plain_text(&self) -> String {
        let order = self.reading_order();
        let (Some(&first), Some(&last)) = (order.first(), order.last()) else {
            return String::new();
        };
        let end = self.text_of(last).map_or(0, |(_, text)| text.len());
        self.text_between(
            Pos {
                item: first,
                offset: 0,
            },
            Pos {
                item: last,
                offset: end,
            },
        )
    }

    /// Il testo più vicino al punto: quello sotto il punto o, se non ce n'è, il più vicino
    /// (prima per altezza, poi per distanza in orizzontale). `None` senza testi.
    pub fn nearest_text(&self, x: f32, y: f32) -> Option<usize> {
        let gap = |point: f32, start: f32, len: f32| {
            if point < start {
                start - point
            } else if point > start + len {
                point - start - len
            } else {
                0.
            }
        };
        let mut best: Option<(usize, (f32, f32))> = None;
        for at in self.reading_order() {
            let rect = self.items[at].rect();
            let distance = (gap(y, rect.y, rect.h), gap(x, rect.x, rect.w));
            let closer = best.is_none_or(|(_, (dy, dx))| {
                distance
                    .0
                    .total_cmp(&dy)
                    .then(distance.1.total_cmp(&dx))
                    .is_lt()
            });
            if closer {
                best = Some((at, distance));
            }
        }
        best.map(|(at, _)| at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Color, Font, Item, Layout, Rect};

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

    /// Items in paint order that is not reading order: "due" comes before "uno".
    fn sample() -> Layout {
        Layout {
            width: 600.,
            height: 100.,
            truncated: false,
            items: vec![
                text(50., 2., "due"),
                Item::Link {
                    rect: Rect {
                        x: 0.,
                        y: 0.,
                        w: 10.,
                        h: 10.,
                    },
                    href: "https://x".into(),
                },
                text(0., 0., "uno"),
                text(0., 40., "tre"),
            ],
        }
    }

    #[test]
    fn reading_order_is_top_to_bottom_then_left_to_right_and_only_text() {
        assert_eq!(sample().reading_order(), [2, 0, 3]);
    }

    #[test]
    fn a_selection_inside_one_text_gives_a_slice() {
        let layout = sample();
        let (a, b) = (Pos { item: 2, offset: 1 }, Pos { item: 2, offset: 3 });
        assert_eq!(layout.text_between(a, b), "no");
        // Dragged backwards, same result.
        assert_eq!(layout.text_between(b, a), "no");
    }

    #[test]
    fn a_selection_across_texts_joins_the_line_with_a_space_and_lines_with_a_newline() {
        let layout = sample();
        let (a, b) = (Pos { item: 2, offset: 1 }, Pos { item: 3, offset: 2 });
        assert_eq!(layout.text_between(a, b), "no due\ntr");
        // The whole thing is what plain_text gives.
        let (first, last) = (Pos { item: 2, offset: 0 }, Pos { item: 3, offset: 3 });
        assert_eq!(layout.text_between(first, last), layout.plain_text());
    }

    #[test]
    fn the_pieces_say_which_part_of_each_text_is_selected() {
        let layout = sample();
        let (a, b) = (Pos { item: 2, offset: 1 }, Pos { item: 3, offset: 2 });
        let pieces = layout.selected_pieces(a, b);
        let spans: Vec<_> = pieces
            .iter()
            .map(|p| (p.item, p.range.clone(), p.new_line))
            .collect();
        assert_eq!(spans, [(2, 1..3, false), (0, 0..3, false), (3, 0..2, true)]);
    }

    #[test]
    fn an_empty_selection_or_a_position_that_is_not_text_gives_nothing() {
        let layout = sample();
        let p = Pos { item: 2, offset: 2 };
        assert_eq!(layout.text_between(p, p), "");
        assert!(layout.selected_pieces(p, p).is_empty());
        assert_eq!(layout.text_between(Pos { item: 1, offset: 0 }, p), "");
    }

    #[test]
    fn the_nearest_text_is_the_one_under_the_point_or_the_closest_line() {
        let layout = sample();
        assert_eq!(layout.nearest_text(5., 5.), Some(2));
        assert_eq!(layout.nearest_text(60., 5.), Some(0));
        // Right of the first line: its last text; far below: the last line; above: the first.
        assert_eq!(layout.nearest_text(500., 5.), Some(0));
        assert_eq!(layout.nearest_text(5., 900.), Some(3));
        assert_eq!(layout.nearest_text(5., -50.), Some(2));
        // Between the two lines, closer to the second.
        assert_eq!(layout.nearest_text(5., 35.), Some(3));
        assert_eq!(Layout::default().nearest_text(0., 0.), None);
    }
}

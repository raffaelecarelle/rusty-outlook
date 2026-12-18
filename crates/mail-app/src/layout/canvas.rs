//! Dipinge un `Layout` con GPUI: scatole, testi, immagini; i link si leggono dal layout.
//! Si dipinge solo ciò che tocca l'area visibile (la maschera di contenuto della finestra).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::*;

use super::select::{Piece, Pos};
use super::{Color as MailColor, Font as MailFont, Item, Layout, Rect as MailRect, Side};

/// La famiglia usata quando quella della mail non è installata.
const FALLBACK_FAMILY: &str = ".SystemUIFont";
/// Quanto oltre l'area visibile si dipinge, in pixel, per non vedere bordi durante lo scorrimento.
const MARGIN: f32 = 100.;

/// Una scatola come la dipinge GPUI: sfondo, un bordo uguale su tutti i lati, angoli.
#[derive(Debug, Clone, Copy, PartialEq)]
struct QuadSpec {
    rect: MailRect,
    background: Option<MailColor>,
    border: Option<Side>,
    radii: [f32; 4],
}

/// Un bordo su un lato solo, come una striscia piena.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Strip {
    rect: MailRect,
    color: MailColor,
}

/// Come dipingere una `Item::Box`: un riquadro (se ha sfondo o un bordo uguale ovunque) e le
/// strisce dei bordi diversi tra loro. Un bordo largo 0 non si dipinge.
fn shapes(item: &Item) -> (Option<QuadSpec>, Vec<Strip>) {
    let Item::Box {
        rect,
        background,
        borders,
        radii,
        ..
    } = item
    else {
        return (None, vec![]);
    };
    let drawn: [Option<Side>; 4] = borders.map(|side| side.filter(|side| side.width > 0.));
    let uniform = drawn[0].filter(|first| drawn.iter().all(|side| *side == Some(*first)));
    let mut strips = vec![];
    if uniform.is_none() {
        let MailRect { x, y, w, h } = *rect;
        for (at, side) in drawn.iter().enumerate() {
            let Some(side) = side else { continue };
            let wide = side.width;
            let strip = match at {
                0 => MailRect { x, y, w, h: wide },
                1 => MailRect {
                    x: x + w - wide,
                    y,
                    w: wide,
                    h,
                },
                2 => MailRect {
                    x,
                    y: y + h - wide,
                    w,
                    h: wide,
                },
                _ => MailRect { x, y, w: wide, h },
            };
            strips.push(Strip {
                rect: strip,
                color: side.color,
            });
        }
    }
    let quad = (background.is_some() || uniform.is_some()).then_some(QuadSpec {
        rect: *rect,
        background: *background,
        border: uniform,
        radii: *radii,
    });
    (quad, strips)
}

/// I font del web che Linux non ha, con il gemello di stesse misure che di solito c'è (è quello
/// che sceglie anche il browser): le posizioni dei testi le ha calcolate lui.
const TWINS: [(&str, &str); 7] = [
    ("arial", "Liberation Sans"),
    ("helvetica", "Liberation Sans"),
    ("helvetica neue", "Liberation Sans"),
    ("times new roman", "Liberation Serif"),
    ("times", "Liberation Serif"),
    ("courier new", "Liberation Mono"),
    ("courier", "Liberation Mono"),
];

/// La famiglia da usare: quella chiesta se è installata (senza badare alle maiuscole), poi il
/// suo gemello, altrimenti il carattere di sistema.
fn resolve_family(requested: &str, installed: &[String]) -> String {
    let find = |wanted: &str| {
        installed
            .iter()
            .find(|name| !wanted.is_empty() && name.eq_ignore_ascii_case(wanted))
    };
    let twin = TWINS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(requested))
        .map(|(_, twin)| *twin);
    find(requested)
        .or_else(|| twin.and_then(find))
        .cloned()
        .unwrap_or_else(|| FALLBACK_FAMILY.to_owned())
}

/// Il formato e i byte di un URL `data:image/...;base64,...`.
fn picture_format(url: &str) -> Option<(ImageFormat, Vec<u8>)> {
    let rest = url.strip_prefix("data:image/")?;
    let (kind, data) = rest.split_once(";base64,")?;
    let format = match kind {
        "png" => ImageFormat::Png,
        "jpeg" | "jpg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        _ => return None,
    };
    Some((format, STANDARD.decode(data).ok()?))
}

fn hsla(color: &MailColor) -> Hsla {
    Rgba {
        r: f32::from(color.r) / 255.,
        g: f32::from(color.g) / 255.,
        b: f32::from(color.b) / 255.,
        a: color.a,
    }
    .into()
}

fn bounds_of(origin: Point<Pixels>, rect: &MailRect) -> Bounds<Pixels> {
    Bounds::new(
        point(origin.x + px(rect.x), origin.y + px(rect.y)),
        size(px(rect.w), px(rect.h)),
    )
}

/// Le immagini già decodificate e i caratteri installati, tenuti tra un disegno e l'altro.
#[derive(Default)]
struct Cache {
    pictures: Lru<Arc<RenderImage>>,
    fonts: Option<Vec<String>>,
}

impl Global for Cache {}

/// Quante immagini decodificate si tengono tra un disegno e l'altro; le meno usate si tolgono
/// (e si liberano anche dall'atlante della scheda grafica).
const MAX_PICTURES: usize = 64;

/// Una cache in cui si toglie la voce usata meno di recente. Un'immagine che non si decodifica
/// resta annotata come tale (`None`), così non si riprova a ogni disegno.
struct Lru<V> {
    entries: HashMap<u64, (Option<V>, u64)>,
    clock: u64,
}

impl<V> Default for Lru<V> {
    fn default() -> Self {
        Lru {
            entries: HashMap::new(),
            clock: 0,
        }
    }
}

impl<V: Clone> Lru<V> {
    fn get_or_insert_with(&mut self, key: u64, make: impl FnOnce() -> Option<V>) -> Option<V> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.entry(key).or_insert_with(|| (make(), clock));
        entry.1 = clock;
        entry.0.clone()
    }

    /// Toglie le voci più vecchie finché ne restano al massimo `max`; le rende a chi deve
    /// liberarle.
    fn trim(&mut self, max: usize) -> Vec<V> {
        let mut dropped = Vec::new();
        while self.entries.len() > max {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some((Some(value), _)) = self.entries.remove(&oldest) {
                dropped.push(value);
            }
        }
        dropped
    }
}

/// La selezione del testo col mouse nel pannello: da dove si è partiti, fin dove si è trascinato
/// e di quale layout si parla (la selezione di un altro layout non conta).
#[derive(Default)]
pub struct Selection {
    anchor: Option<Pos>,
    head: Option<Pos>,
    dragging: bool,
    owner: usize,
}

pub type SharedSelection = Rc<RefCell<Selection>>;

impl Selection {
    fn id(layout: &Layout) -> usize {
        layout as *const Layout as usize
    }

    /// Comincia a selezionare in `pos` (il clic giù).
    pub fn begin(&mut self, layout: &Layout, pos: Pos) {
        *self = Selection {
            anchor: Some(pos),
            head: Some(pos),
            dragging: true,
            owner: Self::id(layout),
        };
    }

    pub fn drag(&mut self, pos: Pos) {
        if self.anchor.is_some() {
            self.head = Some(pos);
        }
    }

    /// Il mouse è stato rilasciato.
    pub fn finish(&mut self) {
        self.dragging = false;
    }

    pub fn dragging(&self) -> bool {
        self.dragging
    }

    pub fn clear(&mut self) {
        *self = Selection::default();
    }

    /// Seleziona tutto il testo.
    pub fn select_all(&mut self, layout: &Layout) {
        let order = layout.reading_order();
        let (Some(&first), Some(&last)) = (order.first(), order.last()) else {
            return self.clear();
        };
        let end = match &layout.items[last] {
            Item::Text { text, .. } => text.len(),
            _ => 0,
        };
        *self = Selection {
            anchor: Some(Pos {
                item: first,
                offset: 0,
            }),
            head: Some(Pos {
                item: last,
                offset: end,
            }),
            dragging: false,
            owner: Self::id(layout),
        };
    }

    fn range(&self, layout: &Layout) -> Option<(Pos, Pos)> {
        match (self.anchor, self.head) {
            (Some(a), Some(b)) if self.owner == Self::id(layout) => Some((a, b)),
            _ => None,
        }
    }

    /// Il testo selezionato; `None` se non c'è nulla (un clic senza trascinare non seleziona).
    pub fn text(&self, layout: &Layout) -> Option<String> {
        let (a, b) = self.range(layout)?;
        Some(layout.text_between(a, b)).filter(|text| !text.is_empty())
    }

    fn pieces(&self, layout: &Layout) -> Vec<Piece> {
        self.range(layout)
            .map(|(a, b)| layout.selected_pieces(a, b))
            .unwrap_or_default()
    }
}

/// Il layout di una mail come elemento: largo quanto lo spazio, alto come il layout. Va in un
/// contenitore che scorre.
pub fn mail_canvas(layout: Arc<Layout>, selection: SharedSelection) -> impl IntoElement {
    let height = layout.height;
    canvas(
        move |bounds, window, _| {
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            (layout, hitbox)
        },
        move |bounds, (layout, hitbox), window, cx| {
            paint(bounds, layout, hitbox, selection.clone(), window, cx)
        },
    )
    .w_full()
    .h(px(height))
}

/// Mette negli appunti il testo selezionato o, se non c'è selezione, tutto il testo della mail
/// (una riga per ogni fila di testi).
pub fn copy_text(layout: &Layout, selection: &Selection, cx: &mut App) {
    let text = selection
        .text(layout)
        .unwrap_or_else(|| layout.plain_text());
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

/// Un elemento senza altezza che dice la larghezza dello spazio in cui sta, a ogni disegno.
pub fn width_probe(on_width: impl Fn(f32) + 'static) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, _, _| on_width(f32::from(bounds.size.width)),
    )
    .w_full()
    .h(px(0.))
}

/// Dipinge una scatola: sfondo, bordo e angoli, più le strisce dei bordi diversi tra loro.
fn paint_box(origin: Point<Pixels>, item: &Item, window: &mut Window) {
    let (quad_spec, strips) = shapes(item);
    if let Some(spec) = quad_spec {
        let [tl, tr, br, bl] = spec.radii;
        let (width, color) = spec
            .border
            .map_or((0., None), |side| (side.width, Some(hsla(&side.color))));
        window.paint_quad(quad(
            bounds_of(origin, &spec.rect),
            Corners {
                top_left: px(tl),
                top_right: px(tr),
                bottom_right: px(br),
                bottom_left: px(bl),
            },
            spec.background
                .as_ref()
                .map_or_else(transparent_black, hsla),
            px(width),
            color.unwrap_or_else(transparent_black),
            BorderStyle::Solid,
        ));
    }
    for strip in strips {
        window.paint_quad(fill(bounds_of(origin, &strip.rect), hsla(&strip.color)));
    }
}

/// La pagina bianca sotto la mail: una mail senza sfondo suo si legge su bianco, come in un
/// browser, anche se l'app è scura (il testo di default è nero). Lo sfondo della mail, se c'è,
/// ci si dipinge sopra.
fn backdrop(layout: &Layout) -> Item {
    Item::Box {
        rect: MailRect {
            x: 0.,
            y: 0.,
            w: layout.width,
            h: layout.height,
        },
        background: Some(MailColor {
            r: 255,
            g: 255,
            b: 255,
            a: 1.,
        }),
        borders: [None; 4],
        radii: [0.; 4],
        clip: false,
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    layout: Arc<Layout>,
    hitbox: Hitbox,
    selection: SharedSelection,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = bounds.origin;
    let visible = window.content_mask().bounds;
    let top = f32::from(visible.top() - bounds.top()) - MARGIN;
    let bottom = f32::from(visible.bottom() - bounds.top()) + MARGIN;
    let renderer = cx.svg_renderer();
    // Before drawing, not during: what was dropped last time leaves the graphics atlas too.
    let dropped = cx.default_global::<Cache>().pictures.trim(MAX_PICTURES);
    for image in dropped {
        let _ = window.drop_image(image);
    }
    let fonts = {
        let cache = cx.default_global::<Cache>();
        cache
            .fonts
            .get_or_insert_with(|| window.text_system().all_font_names())
            .clone()
    };
    let pieces: HashMap<usize, std::ops::Range<usize>> = selection
        .borrow()
        .pieces(&layout)
        .into_iter()
        .map(|piece| (piece.item, piece.range))
        .collect();
    paint_box(origin, &backdrop(&layout), window);
    for (index, item) in layout.visible_indexed(top, bottom) {
        match item {
            Item::Box { .. } => paint_box(origin, item, window),
            Item::Text {
                rect,
                text,
                font,
                color,
                underline,
                strike,
            } => {
                let Some(line) =
                    shaped_line(text, font, color, *underline, *strike, &fonts, window)
                else {
                    continue;
                };
                if let Some(range) = pieces.get(&index) {
                    let (from, to) = (line.x_for_index(range.start), line.x_for_index(range.end));
                    let area = Bounds::new(
                        point(origin.x + px(rect.x) + from, origin.y + px(rect.y)),
                        size(to - from, px(rect.h)),
                    );
                    window.paint_quad(fill(area, hsla_selection()));
                }
                let at = point(origin.x + px(rect.x), origin.y + px(rect.y));
                let _ = line.paint(at, px(rect.h), TextAlign::Left, None, window, cx);
            }
            Item::Image { rect, data } => {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                data.hash(&mut hasher);
                let key = hasher.finish();
                let image = {
                    let cache = cx.default_global::<Cache>();
                    cache.pictures.get_or_insert_with(key, || {
                        let (format, bytes) = picture_format(data)?;
                        Image::from_bytes(format, bytes)
                            .to_image_data(renderer.clone())
                            .ok()
                    })
                };
                if let Some(image) = image {
                    let area = bounds_of(origin, rect);
                    let _ = window.paint_image(area, area, Corners::default(), image, 0, false);
                }
            }
            Item::Link { .. } => {}
        }
    }
    let at = move |position: Point<Pixels>| position - origin;
    if hitbox.is_hovered(window) {
        let mouse = at(window.mouse_position());
        let (x, y) = (f32::from(mouse.x), f32::from(mouse.y));
        let over_text = layout
            .nearest_text(x, y)
            .is_some_and(|item| layout.items[item].rect().contains(x, y));
        if layout.link_at(x, y).is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
        } else if over_text {
            window.set_cursor_style(CursorStyle::IBeam, &hitbox);
        }
    }
    {
        let (layout, selection, fonts, hitbox) = (
            layout.clone(),
            selection.clone(),
            fonts.clone(),
            hitbox.clone(),
        );
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let spot = at(event.position);
            let (x, y) = (f32::from(spot.x), f32::from(spot.y));
            if let Some(href) = layout.link_at(x, y)
                && ["http://", "https://", "mailto:"]
                    .iter()
                    .any(|scheme| href.to_ascii_lowercase().starts_with(scheme))
            {
                cx.open_url(href);
                return;
            }
            match pos_at(&layout, &fonts, window, x, y) {
                Some(pos) => selection.borrow_mut().begin(&layout, pos),
                None => selection.borrow_mut().clear(),
            }
            window.refresh();
        });
    }
    {
        let (layout, selection, fonts) = (layout.clone(), selection.clone(), fonts.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || !selection.borrow().dragging() {
                return;
            }
            let spot = at(event.position);
            if let Some(pos) = pos_at(
                &layout,
                &fonts,
                window,
                f32::from(spot.x),
                f32::from(spot.y),
            ) {
                selection.borrow_mut().drag(pos);
                window.refresh();
            }
        });
    }
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !selection.borrow().dragging()
        {
            return;
        }
        selection.borrow_mut().finish();
        // As in other Linux programs: what is selected can be pasted with the middle button.
        if let Some(text) = selection.borrow().text(&layout) {
            cx.write_to_primary(ClipboardItem::new_string(text));
        }
        window.refresh();
    });
}

/// Il colore dell'evidenziazione della selezione.
fn hsla_selection() -> Hsla {
    hsla_from(0.58, 0.9, 0.55, 0.35)
}

fn hsla_from(h: f32, s: f32, l: f32, a: f32) -> Hsla {
    Hsla { h, s, l, a }
}

/// Il punto del testo sotto `(x, y)` (coordinate del layout): il testo più vicino e il
/// carattere più vicino in quel testo.
fn pos_at(layout: &Layout, fonts: &[String], window: &mut Window, x: f32, y: f32) -> Option<Pos> {
    let item = layout.nearest_text(x, y)?;
    let Item::Text {
        rect,
        text,
        font,
        color,
        underline,
        strike,
    } = &layout.items[item]
    else {
        return None;
    };
    let Some(line) = shaped_line(text, font, color, *underline, *strike, fonts, window) else {
        return Some(Pos { item, offset: 0 });
    };
    let mut offset = line.closest_index_for_x(px(x - rect.x)).min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    Some(Pos { item, offset })
}

/// Il testo già composto con il suo carattere; `None` se è vuoto.
fn shaped_line(
    text: &str,
    font: &MailFont,
    color: &MailColor,
    underline: bool,
    strike: bool,
    fonts: &[String],
    window: &mut Window,
) -> Option<ShapedLine> {
    // Same length as the original: a newline becomes a space, so the offsets agree.
    let text = text.replace('\n', " ");
    if text.is_empty() {
        return None;
    }
    let color = hsla(color);
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: resolve_family(&font.family, fonts).into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight(f32::from(font.weight)),
            style: if font.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        },
        color,
        background_color: None,
        underline: underline.then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: strike.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: Some(color),
        }),
    };
    Some(
        window
            .text_system()
            .shape_line(text.into(), px(font.size), &[run], None),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{
        AvailableSpace, ImageFormat, ParentElement, TestAppContext, div, point, px, size,
    };

    use super::Pos;
    use super::{
        FALLBACK_FAMILY, Lru, Selection, backdrop, copy_text, mail_canvas, picture_format,
        resolve_family, shapes,
    };
    use crate::layout::{Color, Font, Item, Layout, Rect, Side};

    const BLUE: Color = Color {
        r: 0,
        g: 90,
        b: 200,
        a: 1.0,
    };

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn boxed(borders: [Option<Side>; 4], radii: [f32; 4], background: Option<Color>) -> Item {
        Item::Box {
            rect: rect(10., 20., 100., 50.),
            background,
            borders,
            radii,
            clip: false,
        }
    }

    #[test]
    fn box_with_radius_and_background_becomes_one_quad() {
        let (quad, strips) = shapes(&boxed([None; 4], [16.; 4], Some(BLUE)));
        let quad = quad.expect("a quad");
        assert_eq!(quad.background, Some(BLUE));
        assert_eq!(quad.radii, [16.; 4]);
        assert_eq!(quad.border, None);
        assert!(strips.is_empty());
    }

    #[test]
    fn a_uniform_border_stays_on_the_quad() {
        let side = Side {
            width: 2.,
            color: BLUE,
        };
        let (quad, strips) = shapes(&boxed([Some(side); 4], [0.; 4], None));
        assert_eq!(quad.unwrap().border, Some(side));
        assert!(strips.is_empty());
    }

    #[test]
    fn one_border_is_a_thin_strip_and_zero_width_borders_are_dropped() {
        let line = Side {
            width: 1.,
            color: BLUE,
        };
        let (quad, strips) = shapes(&boxed([None, None, Some(line), None], [0.; 4], None));
        assert!(quad.is_none());
        assert_eq!(strips.len(), 1);
        // The bottom edge: full width, one pixel high, at the bottom of the box.
        assert_eq!(strips[0].rect, rect(10., 69., 100., 1.));
        let none = Side {
            width: 0.,
            color: BLUE,
        };
        let (quad, strips) = shapes(&boxed([Some(none); 4], [0.; 4], None));
        assert!(quad.is_none() && strips.is_empty());
    }

    #[test]
    fn a_mail_without_background_sits_on_an_opaque_white_page() {
        let layout = Layout {
            width: 620.,
            height: 300.,
            truncated: false,
            items: vec![],
        };
        let (quad, strips) = shapes(&backdrop(&layout));
        let quad = quad.expect("a quad");
        assert_eq!(quad.rect, rect(0., 0., 620., 300.));
        assert_eq!(
            quad.background,
            Some(Color {
                r: 255,
                g: 255,
                b: 255,
                a: 1.0
            })
        );
        assert!(strips.is_empty());
    }

    #[test]
    fn unknown_family_falls_back() {
        let installed = vec!["Arial".to_owned(), "DejaVu Sans".to_owned()];
        assert_eq!(resolve_family("Foo Bar", &installed), FALLBACK_FAMILY);
        assert_eq!(resolve_family("", &installed), FALLBACK_FAMILY);
        assert_eq!(resolve_family("arial", &installed), "Arial");
    }

    #[test]
    fn web_fonts_use_their_metric_twins_when_installed() {
        let installed = vec!["Liberation Sans".to_owned(), "Liberation Serif".to_owned()];
        assert_eq!(resolve_family("Arial", &installed), "Liberation Sans");
        assert_eq!(resolve_family("helvetica", &installed), "Liberation Sans");
        assert_eq!(
            resolve_family("Times New Roman", &installed),
            "Liberation Serif"
        );
        // Without the twin, the system font.
        assert_eq!(resolve_family("Arial", &[]), FALLBACK_FAMILY);
    }

    #[test]
    fn the_picture_cache_drops_the_least_recently_used_and_hands_them_back() {
        let mut cache: Lru<&str> = Lru::default();
        for key in 1..=4u64 {
            cache.get_or_insert_with(key, || Some("img"));
        }
        // 1 is used again, so 2 and 3 are the oldest.
        cache.get_or_insert_with(1, || panic!("1 is already there"));
        let dropped = cache.trim(2);
        assert_eq!(dropped.len(), 2);
        assert!(cache.get_or_insert_with(1, || panic!("1 stays")).is_some());
        assert!(cache.get_or_insert_with(4, || panic!("4 stays")).is_some());
        // A picture that cannot be decoded is remembered too: no new try at every frame.
        assert!(cache.get_or_insert_with(9, || None).is_none());
        assert!(
            cache
                .get_or_insert_with(9, || panic!("a failure is cached"))
                .is_none()
        );
        // Trimming never removes what is under the limit.
        assert!(cache.trim(10).is_empty());
    }

    #[test]
    fn a_data_url_is_decoded_by_its_type() {
        assert!(matches!(
            picture_format("data:image/png;base64,QQ=="),
            Some((ImageFormat::Png, _))
        ));
        assert!(matches!(
            picture_format("data:image/jpeg;base64,QQ=="),
            Some((ImageFormat::Jpeg, _))
        ));
        assert!(picture_format("data:text/html;base64,QQ==").is_none());
        assert!(picture_format("https://x/y.png").is_none());
    }

    #[gpui_kit::test]
    fn empty_text_and_emoji_do_not_panic_when_shaped(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let cx = cx.add_empty_window();
        let text = |s: &str, x: f32| Item::Text {
            rect: rect(x, 0., 80., 20.),
            text: s.to_owned(),
            font: Font {
                family: "Foo Bar".into(),
                ..Font::default()
            },
            color: Color::BLACK,
            underline: true,
            strike: true,
        };
        let layout = Layout {
            width: 620.,
            height: 400.,
            truncated: false,
            items: vec![
                text("", 0.),
                text("Ciao 😀 مرحبا", 100.),
                text(&"molto lungo ".repeat(500), 200.),
                Item::Image {
                    rect: rect(0., 30., 40., 30.),
                    data: "data:image/png;base64,not-base64".into(),
                },
                boxed([None; 4], [16.; 4], Some(BLUE)),
            ],
        };
        let space = size(
            AvailableSpace::Definite(px(620.)),
            AvailableSpace::Definite(px(400.)),
        );
        cx.draw(point(px(0.), px(0.)), space, |_, _| {
            div().child(mail_canvas(Arc::new(layout), Default::default()))
        });
        let empty = Layout {
            width: 620.,
            height: 0.,
            truncated: false,
            items: vec![],
        };
        cx.draw(point(px(0.), px(0.)), space, |_, _| {
            div().child(mail_canvas(Arc::new(empty), Default::default()))
        });
    }

    #[gpui_kit::test]
    fn copy_text_puts_plain_text_on_the_clipboard(cx: &mut TestAppContext) {
        let line = |y: f32, s: &str| Item::Text {
            rect: rect(0., y, 40., 20.),
            text: s.to_owned(),
            font: Font::default(),
            color: Color::BLACK,
            underline: false,
            strike: false,
        };
        let layout = Layout {
            width: 620.,
            height: 100.,
            truncated: false,
            items: vec![line(0., "uno"), line(40., "due")],
        };
        let mut selection = Selection::default();
        // Nothing selected: everything is copied.
        cx.update(|cx| copy_text(&layout, &selection, cx));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("uno\ndue")
        );
        // A selection: only that.
        selection.begin(&layout, Pos { item: 1, offset: 1 });
        selection.drag(Pos { item: 1, offset: 3 });
        cx.update(|cx| copy_text(&layout, &selection, cx));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("ue")
        );
    }

    #[test]
    fn a_selection_is_text_only_after_a_drag_and_goes_with_its_layout() {
        let line = |y: f32, s: &str| Item::Text {
            rect: rect(0., y, 40., 20.),
            text: s.to_owned(),
            font: Font::default(),
            color: Color::BLACK,
            underline: false,
            strike: false,
        };
        let layout = Layout {
            width: 620.,
            height: 100.,
            truncated: false,
            items: vec![line(0., "uno"), line(40., "due")],
        };
        let mut selection = Selection::default();
        assert_eq!(selection.text(&layout), None);
        selection.begin(&layout, Pos { item: 0, offset: 1 });
        // A click without a drag selects nothing.
        assert_eq!(selection.text(&layout), None);
        selection.drag(Pos { item: 1, offset: 2 });
        assert_eq!(selection.text(&layout).as_deref(), Some("no\ndu"));
        assert!(selection.dragging());
        selection.finish();
        assert!(!selection.dragging());
        // Another layout (a resize, another mail): the selection is gone.
        let other = layout.clone();
        selection.begin(&other, Pos { item: 0, offset: 0 });
        assert_eq!(selection.text(&other), None);
        selection.select_all(&layout);
        assert_eq!(selection.text(&layout), Some(layout.plain_text()));
    }
}

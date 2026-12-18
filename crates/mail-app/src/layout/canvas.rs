//! Dipinge un `Layout` con GPUI: scatole, testi, immagini; i link si leggono dal layout.
//! Si dipinge solo ciò che tocca l'area visibile (la maschera di contenuto della finestra).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::*;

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

/// Il layout di una mail come elemento: largo quanto lo spazio, alto come il layout. Va in un
/// contenitore che scorre.
pub fn mail_canvas(layout: Arc<Layout>) -> impl IntoElement {
    let height = layout.height;
    canvas(
        move |bounds, window, _| {
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            (layout, hitbox)
        },
        move |bounds, (layout, hitbox), window, cx| paint(bounds, layout, hitbox, window, cx),
    )
    .w_full()
    .h(px(height))
}

/// Mette il testo della mail negli appunti, una riga per ogni fila di testi.
pub fn copy_text(layout: &Layout, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(layout.plain_text()));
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

fn paint(
    bounds: Bounds<Pixels>,
    layout: Arc<Layout>,
    hitbox: Hitbox,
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
    for item in layout.visible(top, bottom) {
        match item {
            Item::Box { .. } => {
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
            Item::Text {
                rect,
                text,
                font,
                color,
                underline,
                strike,
            } => {
                paint_text(
                    origin, rect, text, font, color, *underline, *strike, &fonts, window, cx,
                );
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
        if layout
            .link_at(f32::from(mouse.x), f32::from(mouse.y))
            .is_some()
        {
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
        }
    }
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !hitbox.is_hovered(window)
        {
            return;
        }
        let spot = at(event.position);
        if let Some(href) = layout.link_at(f32::from(spot.x), f32::from(spot.y))
            && ["http://", "https://", "mailto:"]
                .iter()
                .any(|scheme| href.to_ascii_lowercase().starts_with(scheme))
        {
            cx.open_url(href);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_text(
    origin: Point<Pixels>,
    rect: &MailRect,
    text: &str,
    font: &MailFont,
    color: &MailColor,
    underline: bool,
    strike: bool,
    fonts: &[String],
    window: &mut Window,
    cx: &mut App,
) {
    let text = text.replace('\n', " ");
    if text.is_empty() {
        return;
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
    let line = window
        .text_system()
        .shape_line(text.into(), px(font.size), &[run], None);
    let at = point(origin.x + px(rect.x), origin.y + px(rect.y));
    let _ = line.paint(at, px(rect.h), TextAlign::Left, None, window, cx);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{
        AvailableSpace, ImageFormat, ParentElement, TestAppContext, div, point, px, size,
    };

    use super::{
        FALLBACK_FAMILY, Lru, copy_text, mail_canvas, picture_format, resolve_family, shapes,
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
            div().child(mail_canvas(Arc::new(layout)))
        });
        let empty = Layout {
            width: 620.,
            height: 0.,
            truncated: false,
            items: vec![],
        };
        cx.draw(point(px(0.), px(0.)), space, |_, _| {
            div().child(mail_canvas(Arc::new(empty)))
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
        cx.update(|cx| copy_text(&layout, cx));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("uno\ndue")
        );
    }
}

//! The Calendar tab: one week as a grid, read only.

use chrono::{Datelike, Duration, Local, NaiveDate};

use super::*;
use crate::calendar::{self, Event, ShowAs};

/// The grid shows these hours; events outside them are cut at its edges.
// ponytail: working hours only (no scrolling to a night shift); the REST API has the hours.
const FIRST_HOUR: i64 = 7;
const LAST_HOUR: i64 = 20;
const HOUR_HEIGHT: f32 = 52.;
const GUTTER: f32 = 56.;
/// Smallest height of an event block, so a short one stays readable.
const MIN_BLOCK: f32 = 20.;

/// What the week on screen is doing.
#[derive(Clone, PartialEq, Eq)]
pub enum CalendarState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

fn event_colors(show_as: ShowAs) -> (u32, u32) {
    // (fill, edge)
    match show_as {
        ShowAs::Busy => (0x16324f, 0x479ef5),
        ShowAs::Tentative => (0x1f2a36, 0x6b8fb5),
        ShowAs::Free => (0x232323, 0x7a7a7a),
        ShowAs::Oof => (0x3f2748, 0xb146c2),
        ShowAs::Elsewhere => (0x1d3b2e, 0x6bb700),
    }
}

fn hour_label(hour: i64) -> String {
    format!("{hour:02}:00")
}

fn clock(minutes: i64) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// "14 – 20 Dec 2026", or "28 Dec – 3 Jan 2027" across a month.
fn week_label(monday: NaiveDate) -> String {
    let sunday = monday + Duration::days(6);
    if monday.month() == sunday.month() {
        format!("{} – {}", monday.format("%-d"), sunday.format("%-d %b %Y"))
    } else {
        format!(
            "{} – {}",
            monday.format("%-d %b"),
            sunday.format("%-d %b %Y")
        )
    }
}

impl MailView {
    /// Shows the week of `monday` and asks for its events.
    pub(super) fn show_week(&mut self, monday: NaiveDate, cx: &mut Context<Self>) {
        self.week = monday;
        self.events.clear();
        match &self.wanted {
            Some(wanted) => {
                let (from, to) = calendar::range(monday);
                if let Ok(mut slot) = self.calendar_slot.lock() {
                    *slot = None;
                }
                if wanted.send(Request::Events(from, to)).is_ok() {
                    self.calendar_state = CalendarState::Loading;
                }
            }
            // Demo mode has no server: the week gets synthetic events.
            None => {
                self.events = crate::demo::events(monday);
                self.calendar_state = CalendarState::Ready;
            }
        }
        cx.notify();
    }

    pub(super) fn open_calendar(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Calendar;
        if self.calendar_state == CalendarState::Idle {
            self.show_week(calendar::monday_of(Local::now().date_naive()), cx);
        }
        cx.notify();
    }

    /// Takes the answer for the week on screen; true when something changed.
    pub(super) fn poll_calendar(&mut self) -> bool {
        if self.calendar_state != CalendarState::Loading {
            return false;
        }
        let answer = self
            .calendar_slot
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        let Some((from, result)) = answer else {
            return false;
        };
        // An answer for another week (the user moved on) is dropped.
        if from != calendar::range(self.week).0 {
            return false;
        }
        match result {
            Ok(events) => {
                self.events = events.iter().filter_map(Event::from_server).collect();
                self.calendar_state = CalendarState::Ready;
            }
            Err(error) => self.calendar_state = CalendarState::Failed(error),
        }
        true
    }

    pub(super) fn calendar_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let today = Local::now().date_naive();
        let now = Local::now().naive_local();
        let monday = self.week;
        let button = |id: &'static str| {
            h_flex()
                .id(id)
                .h(px(32.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .hover(|button| button.bg(theme::row_hover()))
        };
        let status = match &self.calendar_state {
            CalendarState::Loading => "Loading…".to_owned(),
            CalendarState::Failed(error) => format!("Could not read the calendar: {error}"),
            _ => String::new(),
        };
        let toolbar = h_flex()
            .flex_none()
            .h(px(44.))
            .px(px(16.))
            .gap(px(4.))
            .items_center()
            .child(
                button("cal-today")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_week(calendar::monday_of(Local::now().date_naive()), cx)
                    }))
                    .child(ic(IconName::Calendar, 16., theme::text_soft()))
                    .child("Today"),
            )
            .child(
                button("cal-prev")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_week(this.week - Duration::days(7), cx)
                    }))
                    .child(ic(IconName::ChevronLeft, 16., theme::text_soft())),
            )
            .child(
                button("cal-next")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_week(this.week + Duration::days(7), cx)
                    }))
                    .child(ic(IconName::ChevronRight, 16., theme::text_soft())),
            )
            .child(
                div()
                    .ml(px(8.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(week_label(monday)),
            )
            .child(
                div()
                    .ml(px(12.))
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(status),
            );

        let day_heads = h_flex()
            .flex_none()
            .h(px(52.))
            .child(div().w(px(GUTTER)).flex_none())
            .children((0..7).map(|day| {
                let date = monday + Duration::days(day);
                let is_today = date == today;
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap(px(2.))
                    .border_l_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if is_today {
                                blue()
                            } else {
                                theme::text_muted()
                            })
                            .child(date.format("%a").to_string().to_uppercase()),
                    )
                    .child(
                        div()
                            .size(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(is_today, |number| {
                                number.bg(theme::color(BLUE_FILL)).text_color(white())
                            })
                            .child(date.format("%-d").to_string()),
                    )
            }));

        // All-day events: one row each, over the days they cover.
        let spans = calendar::spans(&self.events, monday);
        let all_day = v_flex()
            .flex_none()
            .when(!spans.is_empty(), |rows| rows.pb(px(4.)))
            .children(spans.iter().map(|span| {
                let event = &self.events[span.event];
                let (fill, edge) = event_colors(event.show_as);
                h_flex()
                    .h(px(22.))
                    .mt(px(2.))
                    .child(div().w(px(GUTTER)).flex_none())
                    .child(
                        div().flex_1().relative().h_full().child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .bottom(px(0.))
                                .left(relative(span.first as f32 / 7.))
                                .w(relative((span.last - span.first + 1) as f32 / 7.))
                                .px(px(2.))
                                .child(
                                    div()
                                        .size_full()
                                        .px(px(8.))
                                        .rounded(px(4.))
                                        .border_l_2()
                                        .border_color(theme::color(edge))
                                        .bg(theme::color(fill))
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(event.title.clone()),
                                ),
                        ),
                    )
            }));

        let height = (LAST_HOUR - FIRST_HOUR) as f32 * HOUR_HEIGHT;
        let top_of = |minutes: i64| {
            let clipped = minutes.clamp(FIRST_HOUR * 60, LAST_HOUR * 60);
            (clipped - FIRST_HOUR * 60) as f32 * HOUR_HEIGHT / 60.
        };
        let placed = calendar::blocks(&self.events, monday);
        let gutter =
            v_flex()
                .w(px(GUTTER))
                .flex_none()
                .h(px(height))
                .children((FIRST_HOUR..LAST_HOUR).map(|hour| {
                    div()
                        .h(px(HOUR_HEIGHT))
                        .flex_none()
                        .pr(px(8.))
                        .text_right()
                        .text_size(px(11.))
                        .text_color(theme::text_muted())
                        .child(hour_label(hour))
                }));
        let columns = (0..7usize).map(|day| {
            let date = monday + Duration::days(day as i64);
            let now_line = (date == today)
                .then(|| {
                    let minutes =
                        (now - date.and_hms_opt(0, 0, 0).unwrap_or_default()).num_minutes();
                    (FIRST_HOUR * 60..LAST_HOUR * 60)
                        .contains(&minutes)
                        .then(|| top_of(minutes))
                })
                .flatten();
            div()
                .flex_1()
                .min_w_0()
                .h(px(height))
                .relative()
                .border_l_1()
                .border_color(theme::border())
                .children((0..LAST_HOUR - FIRST_HOUR).map(|row| {
                    div()
                        .absolute()
                        .top(px(row as f32 * HOUR_HEIGHT))
                        .left(px(0.))
                        .right(px(0.))
                        .h(px(1.))
                        .bg(theme::border())
                }))
                .children(
                    placed
                        .iter()
                        .filter(|block| block.day == day)
                        .filter_map(|block| {
                            // Events entirely outside the hours shown have no block.
                            if block.to <= FIRST_HOUR * 60 || block.from >= LAST_HOUR * 60 {
                                return None;
                            }
                            let event = &self.events[block.event];
                            let (fill, edge) = event_colors(event.show_as);
                            let top = top_of(block.from);
                            let block_height = (top_of(block.to) - top).max(MIN_BLOCK);
                            let detail = if event.location.is_empty() {
                                clock(block.from)
                            } else {
                                format!("{} · {}", clock(block.from), event.location)
                            };
                            Some(
                                div()
                                    .absolute()
                                    .top(px(top))
                                    .h(px(block_height))
                                    .left(relative(block.lane as f32 / block.lanes as f32))
                                    .w(relative(1. / block.lanes as f32))
                                    .p(px(1.))
                                    .child(
                                        v_flex()
                                            .size_full()
                                            .overflow_hidden()
                                            .px(px(6.))
                                            .py(px(2.))
                                            .rounded(px(4.))
                                            .border_l_2()
                                            .border_color(theme::color(edge))
                                            .bg(theme::color(fill))
                                            .text_size(px(12.))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(event.title.clone()),
                                            )
                                            .when(block_height >= 36., |card| {
                                                card.child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(11.))
                                                        .text_color(theme::text_muted())
                                                        .child(detail),
                                                )
                                            }),
                                    ),
                            )
                        }),
                )
                .children(now_line.map(|top| {
                    div()
                        .absolute()
                        .top(px(top))
                        .left(px(0.))
                        .right(px(0.))
                        .h(px(2.))
                        .bg(theme::color(0xe5484d))
                }))
        });
        let body = h_flex().child(gutter).children(columns);

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .mr(px(8.))
                    .mb(px(8.))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .bg(theme::surface())
                    .child(day_heads)
                    .child(all_day)
                    .child(
                        div()
                            .id("calendar-grid")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .child(body),
                    ),
            )
            .into_any_element()
    }
}

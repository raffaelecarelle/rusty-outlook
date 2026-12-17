//! The Calendar tab: one week as a grid, read only.

use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone, Utc};

use super::*;
use crate::calendar::{self, Detail, Event, Kind, ShowAs};
use graph::Rsvp;

use crate::sync::CalendarAnswer;

/// The grid shows the whole day and scrolls.
const FIRST_HOUR: i64 = 0;
const LAST_HOUR: i64 = 24;
/// The grid opens scrolled to this hour.
const OPEN_HOUR: i64 = 7;
const HOUR_HEIGHT: f32 = 52.;
const GUTTER: f32 = 56.;
/// Smallest height of an event block, so a short one stays readable.
const MIN_BLOCK: f32 = 20.;
/// Tallest the all-day rows grow before they scroll: five rows.
const ALL_DAY_MAX: f32 = 124.;
pub(super) const PANEL_WIDTH: f32 = 380.;
/// Attendees listed in the panel; the rest is counted.
const ATTENDEES_SHOWN: usize = 12;

/// What the week on screen is doing.
#[derive(Clone, PartialEq, Eq)]
pub enum CalendarState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

/// What the detail panel of the selected event holds.
#[derive(Clone, PartialEq, Eq)]
pub enum DetailState {
    Loading,
    Ready(Detail),
    Failed(String),
}

/// How many days the calendar shows at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarView {
    Day,
    Week,
    Month,
}

/// Events shown in a day of the month grid before "+N more".
const MONTH_CHIPS: usize = 3;

/// An event being dragged over the day columns (index into `events`).
#[derive(Clone)]
pub struct DraggedEvent {
    index: usize,
}

/// What follows the pointer while an event is dragged.
struct DragGhost(String);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(theme::color(BLUE_FILL))
            .text_color(white())
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

/// A start time on the grid, to the quarter hour and inside the day.
pub(super) fn snap(minutes: i64) -> i64 {
    ((minutes + 7).div_euclid(15) * 15).clamp(0, 24 * 60 - 15)
}

/// Where the deletion of the event on show stands.
#[derive(Clone, PartialEq, Eq)]
pub enum DeleteState {
    Idle,
    /// The first click was made; the second one deletes.
    Confirm,
    Sending,
    Failed(String),
}

/// Where the answer to an invitation stands.
#[derive(Clone, PartialEq, Eq)]
pub enum RespondState {
    Idle,
    Sending,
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
    /// A timed event of a calendar that takes changes can be dragged to other times.
    // ponytail: an invitation of someone else is draggable too; the server refuses it and the
    // move is undone with the reason.
    pub(super) fn movable(&self, event: &Event) -> bool {
        !event.all_day
            && !event.cancelled
            && self
                .calendars
                .get(event.calendar)
                .is_some_and(|entry| entry.can_edit)
    }

    /// The dragged event is dropped where `drag_over` says: it keeps its length.
    pub(super) fn drop_event(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((day, minutes)) = self.drag_over.take() else {
            return;
        };
        let Some(event) = self.events.get(index).cloned() else {
            return;
        };
        if !self.movable(&event) || self.moving.is_some() {
            return;
        }
        let start = (self.week + Duration::days(day as i64))
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default()
            + Duration::minutes(minutes);
        let end = start + (event.end - event.start);
        if start == event.start {
            return;
        }
        let utc = |time| {
            Local
                .from_local_datetime(&time)
                .earliest()
                .map(|local| local.with_timezone(&Utc))
        };
        let (Some(from), Some(to)) = (utc(start), utc(end)) else {
            self.move_failed = Some("that time does not exist on that day".into());
            cx.notify();
            return;
        };
        self.move_failed = None;
        match &self.wanted {
            Some(wanted) => {
                if wanted
                    .send(Request::RescheduleEvent(event.id.clone(), from, to))
                    .is_err()
                {
                    return;
                }
                self.moving = Some(event.id);
            }
            // Demo mode has no server.
            None => {}
        }
        // It shows where it was dropped; the server's answer only undoes it when it refuses.
        if let Some(moved) = self.events.get_mut(index) {
            moved.start = start;
            moved.end = end;
        }
        self.selected_event = None;
        cx.notify();
    }

    /// Shows the week of `monday` and asks for its events.
    pub(super) fn show_week(&mut self, monday: NaiveDate, cx: &mut Context<Self>) {
        self.week = monday;
        self.selected_event = None;
        self.delete_state = DeleteState::Idle;
        self.load_week();
        cx.notify();
    }

    /// The days from `week` that the events are read for: seven, or six weeks for the month grid.
    fn days_loaded(&self) -> i64 {
        match self.calendar_view {
            CalendarView::Month => calendar::MONTH_WEEKS * 7,
            _ => 7,
        }
    }

    /// The day of the week on show that the day view shows (0 is Monday).
    pub(super) fn day_index(&self) -> usize {
        (self.focus - self.week).num_days().clamp(0, 6) as usize
    }

    /// Shows the calendar as `view` around `focus`, and reads what that needs.
    pub(super) fn show_view(
        &mut self,
        view: CalendarView,
        focus: NaiveDate,
        cx: &mut Context<Self>,
    ) {
        self.calendar_view = view;
        self.focus = focus;
        let first = match view {
            CalendarView::Month => calendar::month_grid_start(focus),
            _ => calendar::monday_of(focus),
        };
        self.show_week(first, cx);
    }

    /// One step back or forward: a day, a week or a month.
    pub(super) fn step_view(&mut self, forward: bool, cx: &mut Context<Self>) {
        let sign = if forward { 1 } else { -1 };
        let focus = match self.calendar_view {
            CalendarView::Day => self.focus + Duration::days(sign),
            CalendarView::Week => self.focus + Duration::days(7 * sign),
            CalendarView::Month => calendar::add_months(self.focus, sign as i32),
        };
        self.show_view(self.calendar_view, focus, cx);
    }

    /// Asks for the events of the week on show (or fills it, in demo mode).
    pub(super) fn load_week(&mut self) {
        self.events.clear();
        self.calendar_failed = 0;
        let sources = calendar::sources(&self.calendars);
        match &self.wanted {
            // Nothing is shown: nothing to read.
            Some(_) if sources.is_empty() => self.calendar_state = CalendarState::Ready,
            Some(wanted) => {
                let (from, to) = calendar::range_days(self.week, self.days_loaded());
                if wanted.send(Request::Events(from, to, sources)).is_ok() {
                    self.calendar_state = CalendarState::Loading;
                }
            }
            // Demo mode has no server: the week gets synthetic events.
            None => {
                for (index, _) in sources {
                    for week in 0..self.days_loaded() / 7 {
                        let monday = self.week + Duration::days(week * 7);
                        self.events.extend(if index == 0 {
                            crate::demo::events(monday)
                        } else {
                            crate::demo::events_of(monday, index)
                        });
                    }
                }
                self.calendar_state = CalendarState::Ready;
            }
        }
    }

    /// Shows or hides the events of one calendar of the list.
    pub(super) fn toggle_calendar(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.calendars.get_mut(index) else {
            return;
        };
        entry.checked = !entry.checked;
        self.selected_event = None;
        self.load_week();
        cx.notify();
    }

    pub(super) fn open_calendar(&mut self, cx: &mut Context<Self>) {
        self.section = Section::Calendar;
        if self.calendar_state == CalendarState::Idle {
            self.grid_scroll
                .set_offset(point(px(0.), px(-(OPEN_HOUR as f32 * HOUR_HEIGHT))));
            match &self.wanted {
                Some(wanted) => {
                    let _ = wanted.send(Request::Calendars);
                }
                None => self.calendars = calendar::entries(&crate::demo::catalog()),
            }
            self.show_view(self.calendar_view, Local::now().date_naive(), cx);
        }
        cx.notify();
    }

    /// Takes the answers the sync thread left; true when something changed.
    pub(super) fn poll_calendar(&mut self) -> bool {
        let answers: Vec<CalendarAnswer> = self
            .calendar_slot
            .lock()
            .map(|mut slot| std::mem::take(&mut *slot))
            .unwrap_or_default();
        let mut changed = false;
        for answer in answers {
            match answer {
                // An answer for another week (the user moved on) is dropped.
                // The last answer for the week wins: a pick made meanwhile asks again.
                CalendarAnswer::Week(from, result) if from == calendar::range(self.week).0 => {
                    match result {
                        Ok(events) => {
                            // The event that is open stays open, wherever the new list puts it.
                            let open = self
                                .selected_event
                                .and_then(|index| self.events.get(index))
                                .map(|event| event.id.clone());
                            self.events = events.iter().filter_map(Event::from_server).collect();
                            self.events.sort_by_key(|event| (event.start, event.end));
                            self.selected_event = open
                                .and_then(|id| self.events.iter().position(|event| event.id == id));
                            self.calendar_state = CalendarState::Ready;
                        }
                        Err(error) => self.calendar_state = CalendarState::Failed(error),
                    }
                    changed = true;
                }
                // Likewise for an event that is no longer the one on show.
                CalendarAnswer::Detail(id, result)
                    if self
                        .selected_event
                        .and_then(|index| self.events.get(index))
                        .is_some_and(|event| event.id == id) =>
                {
                    self.event_detail = match result {
                        Ok(detail) => DetailState::Ready(Detail::from_server(&detail)),
                        Err(error) => DetailState::Failed(error),
                    };
                    changed = true;
                }
                CalendarAnswer::Responded(id, answer, result)
                    if self
                        .selected_event
                        .and_then(|index| self.events.get(index))
                        .is_some_and(|event| event.id == id) =>
                {
                    match result {
                        // A declined event leaves the calendar: read the week again.
                        Ok(()) if answer == Rsvp::Decline => {
                            self.respond_state = RespondState::Idle;
                            self.selected_event = None;
                            self.calendar_state = CalendarState::Loading;
                            self.load_week();
                        }
                        // Otherwise read the event again to show the new answer.
                        Ok(()) => {
                            self.respond_state = RespondState::Idle;
                            self.event_detail = DetailState::Loading;
                            if let Some(wanted) = &self.wanted {
                                let _ = wanted.send(Request::EventDetail(id));
                            }
                        }
                        Err(error) => self.respond_state = RespondState::Failed(error),
                    }
                    changed = true;
                }
                CalendarAnswer::List(Ok(catalog)) => {
                    // The default calendar stays first, so the events already read keep theirs.
                    self.calendars = calendar::entries(&catalog);
                    changed = true;
                }
                // The week still shows its default calendar when the list cannot be read.
                CalendarAnswer::List(Err(_)) => {}
                CalendarAnswer::SourceFailed(_) => {
                    self.calendar_failed += 1;
                    changed = true;
                }
                CalendarAnswer::Deleted(id, result)
                    if self
                        .selected_event
                        .and_then(|index| self.events.get(index))
                        .is_some_and(|event| {
                            event.id == id || event.series.as_deref() == Some(id.as_str())
                        }) =>
                {
                    match result {
                        // The week is read again without it.
                        Ok(()) => {
                            self.delete_state = DeleteState::Idle;
                            self.selected_event = None;
                            self.calendar_state = CalendarState::Loading;
                            self.load_week();
                        }
                        Err(error) => self.delete_state = DeleteState::Failed(error),
                    }
                    changed = true;
                }
                CalendarAnswer::Categories(id, result) => {
                    self.categories_read(&id, result);
                    changed = true;
                }
                CalendarAnswer::CategoriesSet(id, result) => {
                    self.categories_set(&id, result);
                    changed = true;
                }
                CalendarAnswer::Directory(query, result) => {
                    self.directory_read(&query, result);
                    changed = true;
                }
                CalendarAnswer::ContactCreated(result) => {
                    self.contact_created(result);
                    changed = true;
                }
                CalendarAnswer::ContactUpdated(id, result) => {
                    self.contact_updated(&id, result);
                    changed = true;
                }
                CalendarAnswer::ContactDeleted(id, result) => {
                    self.contact_deleted(&id, result);
                    changed = true;
                }
                CalendarAnswer::People(result) => {
                    self.contacts_read(result);
                    changed = true;
                }
                CalendarAnswer::Updated(id, result) => {
                    self.event_updated(&id, result);
                    changed = true;
                }
                CalendarAnswer::Created(result) => {
                    self.event_created(result);
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// Answers the invitation on show; the organizer is told by the server.
    pub(super) fn respond(&mut self, answer: Rsvp, cx: &mut Context<Self>) {
        let Some(event) = self
            .selected_event
            .and_then(|index| self.events.get(index))
            .cloned()
        else {
            return;
        };
        if self.respond_state == RespondState::Sending {
            return;
        }
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::Respond(event.id, answer)).is_ok() {
                    self.respond_state = RespondState::Sending;
                }
            }
            // Demo mode has no server: the answer shows at once, a decline removes the event.
            None => match answer {
                Rsvp::Decline => {
                    self.events.retain(|other| other.id != event.id);
                    self.selected_event = None;
                }
                _ => {
                    if let DetailState::Ready(detail) = &mut self.event_detail {
                        detail.response = if answer == Rsvp::Accept {
                            "Accepted"
                        } else {
                            "Tentative"
                        };
                    }
                }
            },
        }
        cx.notify();
    }

    /// The first click on Delete asks to confirm; the second deletes the event on show.
    pub(super) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        self.delete_event(false, cx);
    }

    /// After the first click, deletes the whole series the event on show belongs to.
    pub(super) fn delete_series(&mut self, cx: &mut Context<Self>) {
        if self.delete_state == DeleteState::Confirm {
            self.delete_event(true, cx);
        }
    }

    fn delete_event(&mut self, series: bool, cx: &mut Context<Self>) {
        let Some(event) = self
            .selected_event
            .and_then(|index| self.events.get(index))
            .cloned()
        else {
            return;
        };
        match self.delete_state {
            DeleteState::Sending => return,
            DeleteState::Idle | DeleteState::Failed(_) => {
                self.delete_state = DeleteState::Confirm;
                cx.notify();
                return;
            }
            DeleteState::Confirm => {}
        }
        // The series goes by the id of its master, the one occurrence by its own.
        let target = match (series, &event.series) {
            (true, Some(master)) => master.clone(),
            _ => event.id.clone(),
        };
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::DeleteEvent(target)).is_ok() {
                    self.delete_state = DeleteState::Sending;
                }
            }
            // Demo mode has no server: the event just leaves the week.
            None => {
                self.events.retain(|other| {
                    if series && event.series.is_some() {
                        other.series != event.series
                    } else {
                        other.id != event.id
                    }
                });
                self.selected_event = None;
                self.delete_state = DeleteState::Idle;
            }
        }
        cx.notify();
    }

    /// Opens the detail panel of `events[index]` and asks for the event in full.
    pub(super) fn select_event(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(event) = self.events.get(index) else {
            return;
        };
        self.selected_event = Some(index);
        self.respond_state = RespondState::Idle;
        self.delete_state = DeleteState::Idle;
        match &self.wanted {
            Some(wanted) => {
                self.event_detail = DetailState::Loading;
                let _ = wanted.send(Request::EventDetail(event.id.clone()));
            }
            // Demo mode has no server.
            None => self.event_detail = DetailState::Ready(crate::demo::detail(event)),
        }
        cx.notify();
    }

    /// The month: six rows of seven days, each with its first events and "+N more"; a click on a
    /// day opens it as a day.
    fn month_grid(&self, today: NaiveDate, cx: &mut Context<Self>) -> AnyElement {
        let month = self.focus.month();
        let heads = h_flex().flex_none().h(px(32.)).children((0..7).map(|col| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .text_color(theme::text_muted())
                .child(
                    (self.week + Duration::days(col))
                        .format("%a")
                        .to_string()
                        .to_uppercase(),
                )
        }));
        let rows = (0..calendar::MONTH_WEEKS).map(|row| {
            // h_flex centres its children; the days fill the row.
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .children((0..7).map(|col| {
                    let date = self.week + Duration::days(row * 7 + col);
                    let on = calendar::on_day(&self.events, date);
                    let more = on.len().saturating_sub(MONTH_CHIPS);
                    v_flex()
                        .id(format!("month-{date}"))
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .border_l_1()
                        .border_t_1()
                        .border_color(theme::border())
                        .p(px(3.))
                        .gap(px(2.))
                        .cursor_pointer()
                        .hover(|cell| cell.bg(theme::row_hover()))
                        .when(date.month() != month, |cell| cell.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.show_view(CalendarView::Day, date, cx)
                        }))
                        .child(
                            div()
                                .size(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .text_size(px(12.))
                                .when(date == today, |number| {
                                    number.bg(theme::color(BLUE_FILL)).text_color(white())
                                })
                                .child(date.format("%-d").to_string()),
                        )
                        .children(on.iter().take(MONTH_CHIPS).map(|&index| {
                            let event = &self.events[index];
                            let (fill, edge) = event_colors(event.show_as);
                            let edge = self.calendar_edge(event, edge);
                            div()
                                .id(format!("month-event-{date}-{index}"))
                                .px(px(5.))
                                .rounded(px(3.))
                                .border_l_2()
                                .border_color(theme::color(edge))
                                .bg(theme::color(fill))
                                .truncate()
                                .text_size(px(11.))
                                .when(event.cancelled, |title| {
                                    title.line_through().text_color(theme::text_muted())
                                })
                                // A click on an event opens it, not the day.
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.select_event(index, cx)
                                }))
                                .child(event.title.clone())
                        }))
                        .when(more > 0, |cell| {
                            cell.child(
                                div()
                                    .px(px(5.))
                                    .text_size(px(11.))
                                    .text_color(theme::text_muted())
                                    .child(format!("+{more} more")),
                            )
                        })
                }))
        });
        v_flex()
            .size_full()
            .child(heads)
            .children(rows)
            .into_any_element()
    }

    pub(super) fn calendar_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let today = Local::now().date_naive();
        let now = Local::now().naive_local();
        let monday = self.week;
        // The day view shows one column; the week view all seven.
        let visible: Vec<usize> = match self.calendar_view {
            CalendarView::Day => vec![self.day_index()],
            _ => (0..7).collect(),
        };
        let columns_shown = visible.len() as f32;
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
            _ if self.move_failed.is_some() => {
                format!(
                    "Could not move the event: {}",
                    self.move_failed.as_deref().unwrap_or("")
                )
            }
            CalendarState::Loading => "Loading…".to_owned(),
            CalendarState::Failed(error) => format!("Could not read the calendar: {error}"),
            _ if self.calendar_failed == 1 => "One calendar could not be read".to_owned(),
            _ if self.calendar_failed > 1 => {
                format!("{} calendars could not be read", self.calendar_failed)
            }
            _ => String::new(),
        };
        let toolbar = h_flex()
            .flex_none()
            .h(px(44.))
            .px(px(16.))
            .gap(px(4.))
            .items_center()
            .child(
                h_flex()
                    .id("cal-new")
                    .h(px(32.))
                    .px(px(14.))
                    .mr(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(theme::color(BLUE_FILL))
                    .text_color(white())
                    .hover(|button| button.opacity(0.9))
                    .on_click(cx.listener(|this, _, window, cx| this.open_event_form(window, cx)))
                    .child(ic(IconName::Plus, 16., white()))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("New event"),
                    ),
            )
            .child(
                button("cal-today")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_view(this.calendar_view, Local::now().date_naive(), cx)
                    }))
                    .child(ic(IconName::Calendar, 16., theme::text_soft()))
                    .child("Today"),
            )
            .child(
                button("cal-prev")
                    .on_click(cx.listener(|this, _, _, cx| this.step_view(false, cx)))
                    .child(ic(IconName::ChevronLeft, 16., theme::text_soft())),
            )
            .child(
                button("cal-next")
                    .on_click(cx.listener(|this, _, _, cx| this.step_view(true, cx)))
                    .child(ic(IconName::ChevronRight, 16., theme::text_soft())),
            )
            .child(
                div()
                    .ml(px(8.))
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match self.calendar_view {
                        CalendarView::Day => self.focus.format("%a %-d %b %Y").to_string(),
                        CalendarView::Week => week_label(monday),
                        CalendarView::Month => self.focus.format("%B %Y").to_string(),
                    }),
            )
            .child(
                div()
                    .ml(px(12.))
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(status),
            )
            .child(div().flex_1())
            .children(
                [
                    ("cal-day", "Day", CalendarView::Day),
                    ("cal-week", "Week", CalendarView::Week),
                    ("cal-month", "Month", CalendarView::Month),
                ]
                .map(|(id, label, view)| {
                    button(id)
                        .when(self.calendar_view == view, |chip| {
                            chip.bg(theme::row_hover())
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.show_view(view, this.focus, cx)),
                        )
                        .child(label)
                }),
            );

        let day_heads = h_flex()
            .flex_none()
            .h(px(52.))
            .child(div().w(px(GUTTER)).flex_none())
            .children(visible.iter().map(|&day| {
                let date = monday + Duration::days(day as i64);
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
        let spans: Vec<calendar::Span> = calendar::spans(&self.events, monday)
            .into_iter()
            .filter_map(|span| match self.calendar_view {
                CalendarView::Day => {
                    let day = self.day_index();
                    (span.first <= day && day <= span.last).then_some(calendar::Span {
                        first: 0,
                        last: 0,
                        ..span
                    })
                }
                _ => Some(span),
            })
            .collect();
        // ponytail: more than five all-day rows scroll inside their own area.
        // 24 px a row and a little room under the last; none when there are no all-day events.
        let all_day_height = if spans.is_empty() {
            0.
        } else {
            (spans.len() as f32 * 24. + 4.).min(ALL_DAY_MAX)
        };
        let all_day = v_flex()
            .id("calendar-allday")
            .flex_none()
            .h(px(all_day_height))
            .overflow_y_scrollbar()
            .when(!spans.is_empty(), |rows| rows.pb(px(4.)))
            .children(spans.iter().map(|span| {
                let event = &self.events[span.event];
                let (fill, edge) = event_colors(event.show_as);
                let edge = self.calendar_edge(event, edge);
                h_flex()
                    .flex_none()
                    .h(px(22.))
                    .mt(px(2.))
                    .child(div().w(px(GUTTER)).flex_none())
                    .child(
                        div().flex_1().relative().h_full().child(
                            div()
                                .absolute()
                                .top(px(0.))
                                .bottom(px(0.))
                                .left(relative(span.first as f32 / columns_shown))
                                .w(relative(
                                    (span.last - span.first + 1) as f32 / columns_shown,
                                ))
                                .px(px(2.))
                                .child(
                                    div()
                                        .id(format!("allday-{}", span.event))
                                        .cursor_pointer()
                                        .on_click({
                                            let index = span.event;
                                            cx.listener(move |this, _, _, cx| {
                                                this.select_event(index, cx)
                                            })
                                        })
                                        .size_full()
                                        .px(px(8.))
                                        .rounded(px(4.))
                                        .border_l_2()
                                        .border_color(theme::color(edge))
                                        .bg(theme::color(fill))
                                        .truncate()
                                        .text_size(px(12.))
                                        .when(event.cancelled, |title| {
                                            title.line_through().text_color(theme::text_muted())
                                        })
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
        let columns = visible.iter().copied().map(|day| {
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
                .on_drag_move::<DraggedEvent>(cx.listener(
                    move |this, moved: &DragMoveEvent<DraggedEvent>, _, _| {
                        if moved.bounds.contains(&moved.event.position) {
                            let y = f32::from(
                                moved.event.position.y - moved.bounds.origin.y - this.drag_grab,
                            );
                            let minutes = FIRST_HOUR * 60 + (y * 60. / HOUR_HEIGHT).round() as i64;
                            this.drag_over = Some((day, snap(minutes)));
                        }
                    },
                ))
                .on_drop::<DraggedEvent>(cx.listener(|this, dragged: &DraggedEvent, _, cx| {
                    this.drop_event(dragged.index, cx)
                }))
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
                            let edge = self.calendar_edge(event, edge);
                            let top = top_of(block.from);
                            let block_height = (top_of(block.to) - top).max(MIN_BLOCK);
                            let detail = if event.location.is_empty() {
                                clock(block.from)
                            } else {
                                format!("{} · {}", clock(block.from), event.location)
                            };
                            Some(
                                div()
                                    .id(format!("event-{}-{}", block.event, block.day))
                                    .cursor_pointer()
                                    .when(self.movable(event), |block_div| {
                                        let view = cx.entity();
                                        let title = event.title.clone();
                                        block_div.on_drag(
                                            DraggedEvent { index: block.event },
                                            move |_, offset, _, cx| {
                                                view.update(cx, |this, _| {
                                                    this.drag_grab = offset.y;
                                                    this.drag_over = None;
                                                });
                                                let title = title.clone();
                                                cx.new(|_| DragGhost(title))
                                            },
                                        )
                                    })
                                    .on_click({
                                        let index = block.event;
                                        cx.listener(move |this, _, _, cx| {
                                            this.select_event(index, cx)
                                        })
                                    })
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
                                                    .when(event.cancelled, |title| {
                                                        title
                                                            .line_through()
                                                            .text_color(theme::text_muted())
                                                    })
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

        let surface = v_flex()
            .flex_1()
            .min_h_0()
            .mr(px(8.))
            .mb(px(8.))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme::surface());
        let surface = if self.calendar_view == CalendarView::Month {
            surface.child(self.month_grid(today, cx))
        } else {
            surface.child(day_heads).child(all_day).child(
                div()
                    .id("calendar-grid")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .track_scroll(&self.grid_scroll)
                    .child(body),
            )
        };
        let main = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(toolbar)
            .child(surface);
        let panel = self.event_form_panel(cx).or_else(|| {
            self.selected_event
                .and_then(|index| self.events.get(index))
                .map(|event| self.event_panel(event, cx))
        });
        h_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.calendar_list(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(main)
                    .children(panel),
            )
            .into_any_element()
    }

    /// The left edge of an event: its calendar's colour when events of several calendars show,
    /// else the colour of its state.
    fn calendar_edge(&self, event: &Event, edge: u32) -> u32 {
        if self.calendars.iter().filter(|entry| entry.checked).count() > 1 {
            self.calendars
                .get(event.calendar)
                .map_or(edge, |entry| entry.color)
        } else {
            edge
        }
    }

    /// The calendars to pick from, in three sections; a ticked one shows its events.
    fn calendar_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex()
            .id("calendar-list")
            .w(px(208.))
            .flex_none()
            .h_full()
            .pt(px(44.))
            .pb(px(8.))
            .pl(px(8.))
            .pr(px(4.))
            .gap(px(2.))
            .overflow_y_scrollbar();
        for section in [Kind::Mine, Kind::Shared, Kind::Organization] {
            let rows: Vec<usize> = (0..self.calendars.len())
                .filter(|index| self.calendars[*index].section == section)
                .collect();
            if rows.is_empty() {
                continue;
            }
            list = list.child(
                div()
                    .mt(px(8.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child(section.title()),
            );
            for index in rows {
                let entry = &self.calendars[index];
                let color = theme::color(entry.color);
                list = list.child(
                    h_flex()
                        .id(format!("calendar-entry-{index}"))
                        .h(px(28.))
                        .px(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|row| row.bg(theme::row_hover()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_calendar(index, cx)),
                        )
                        .child(
                            div()
                                .size(px(14.))
                                .flex_none()
                                .rounded(px(3.))
                                .border_1()
                                .border_color(color)
                                .when(entry.checked, |square| square.bg(color)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .when(!entry.checked, |name| name.text_color(theme::text_muted()))
                                .child(entry.name.clone()),
                        ),
                );
            }
        }
        list
    }

    /// The panel of one event over the right of the week: what the list knows at once, the rest
    /// when the event in full arrives.
    fn event_panel(&self, event: &Event, cx: &mut Context<Self>) -> Div {
        let (_, edge) = event_colors(event.show_as);
        let edge = self.calendar_edge(event, edge);
        let row = |label: &'static str, value: String| {
            h_flex()
                .gap(px(10.))
                .text_size(px(13.))
                .child(
                    div()
                        .w(px(92.))
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(value))
        };
        let show_as = match event.show_as {
            ShowAs::Busy => "Busy",
            ShowAs::Tentative => "Tentative",
            ShowAs::Free => "Free",
            ShowAs::Oof => "Out of office",
            ShowAs::Elsewhere => "Working elsewhere",
        };
        let mut content = v_flex()
            .gap(px(8.))
            .child(row("When", event_when(event)))
            .when(!event.location.is_empty(), |content| {
                content.child(row("Where", event.location.clone()))
            })
            .child(row("Show as", show_as.to_owned()))
            .when(event.series.is_some(), |content| {
                content.child(row("Repeats", "Part of a series".to_owned()))
            })
            .when(event.reminder.is_some(), |content| {
                content.child(row(
                    "Reminder",
                    format!("{} min before", event.reminder.unwrap_or_default()),
                ))
            });
        match &self.event_detail {
            DetailState::Loading => {
                content = content.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child("Loading…"),
                );
            }
            DetailState::Failed(error) => {
                content = content.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::color(0xd13438))
                        .child(format!("Could not read the event: {error}")),
                );
            }
            DetailState::Ready(detail) => {
                content = content
                    .when(!detail.organizer.is_empty(), |content| {
                        content.child(row("Organizer", detail.organizer.clone()))
                    })
                    .child(row("Your response", detail.response.to_owned()));
                if detail.can_respond && !event.cancelled {
                    let sending = self.respond_state == RespondState::Sending;
                    let button = |label: &'static str, answer: Rsvp, word: &'static str| {
                        let current = detail.response == word;
                        h_flex()
                            .id(label)
                            .h(px(30.))
                            .px(px(12.))
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::border_strong())
                            .cursor_pointer()
                            .text_size(px(13.))
                            .when(current, |button| {
                                button
                                    .bg(theme::color(BLUE_FILL))
                                    .border_color(theme::color(BLUE_FILL))
                                    .text_color(white())
                            })
                            .when(!current, |button| {
                                button.hover(|button| button.bg(theme::row_hover()))
                            })
                            .when(sending, |button| button.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| this.respond(answer, cx)))
                            .child(label)
                    };
                    content = content.child(
                        h_flex()
                            .mt(px(4.))
                            .gap(px(8.))
                            .child(button("Accept", Rsvp::Accept, "Accepted"))
                            .child(button("Tentative", Rsvp::Tentative, "Tentative"))
                            .child(button("Decline", Rsvp::Decline, "Declined")),
                    );
                    if let RespondState::Failed(error) = &self.respond_state {
                        content = content.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::color(0xd13438))
                                .child(format!("Could not send the answer: {error}")),
                        );
                    }
                }
                if let Some(link) = detail.link.clone() {
                    content = content.child(
                        h_flex()
                            .id("event-join")
                            .mt(px(4.))
                            .h(px(32.))
                            .px(px(14.))
                            .gap(px(8.))
                            .items_center()
                            .self_start()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .bg(theme::color(BLUE_FILL))
                            .text_color(white())
                            .hover(|button| button.opacity(0.9))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                app_base::open_link::open_url(cx, &link)
                            }))
                            .child(ic(IconName::Calendar, 16., white()))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Join online meeting"),
                            ),
                    );
                }
                if !detail.attendees.is_empty() {
                    content = content.child(
                        div()
                            .mt(px(8.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child(format!("Attendees ({})", detail.attendees.len())),
                    );
                    for invitee in detail.attendees.iter().take(ATTENDEES_SHOWN) {
                        let name = if invitee.optional {
                            format!("{} (optional)", invitee.name)
                        } else {
                            invitee.name.clone()
                        };
                        content = content.child(
                            h_flex()
                                .gap(px(8.))
                                .text_size(px(13.))
                                .child(div().flex_1().min_w_0().truncate().child(name))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(theme::text_muted())
                                        .child(invitee.response),
                                ),
                        );
                    }
                    if detail.attendees.len() > ATTENDEES_SHOWN {
                        content = content.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child(format!(
                                    "and {} more",
                                    detail.attendees.len() - ATTENDEES_SHOWN
                                )),
                        );
                    }
                }
                // Deleting needs a second click, and only a calendar that takes edits has it.
                if self
                    .calendars
                    .get(event.calendar)
                    .is_none_or(|entry| entry.can_edit)
                {
                    let confirm = self.delete_state == DeleteState::Confirm;
                    let sending = self.delete_state == DeleteState::Sending;
                    let red = theme::color(0xd13438);
                    let in_series = event.series.is_some();
                    // Only an event of the owner's, at set times, can be changed from here.
                    let can_edit = !detail.can_respond && !event.cancelled;
                    let edit = h_flex()
                        .id("event-edit")
                        .h(px(30.))
                        .px(px(12.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border_strong())
                        .text_size(px(13.))
                        .cursor_pointer()
                        .hover(|button| button.bg(theme::row_hover()))
                        .on_click(cx.listener(|this, _, window, cx| this.edit_selected(window, cx)))
                        .child("Edit");
                    let mut controls = h_flex()
                        .mt(px(8.))
                        .gap(px(8.))
                        .items_center()
                        .when(can_edit, |row| row.child(edit))
                        .child(
                            h_flex()
                                .id("event-delete")
                                .h(px(30.))
                                .px(px(12.))
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(red)
                                .text_size(px(13.))
                                .when(!confirm, |button| button.text_color(red))
                                .when(confirm, |button| button.bg(red).text_color(white()))
                                .when(sending, |button| button.opacity(0.5))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx)))
                                .child(if sending {
                                    "Deleting…"
                                } else if confirm && in_series {
                                    "Yes, this one"
                                } else if confirm {
                                    "Yes, delete"
                                } else {
                                    "Delete"
                                }),
                        );
                    if confirm && in_series {
                        controls = controls.child(
                            h_flex()
                                .id("event-delete-series")
                                .h(px(30.))
                                .px(px(12.))
                                .items_center()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(red)
                                .bg(red)
                                .text_color(white())
                                .text_size(px(13.))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.delete_series(cx)))
                                .child("The whole series"),
                        );
                    }
                    if confirm {
                        controls = controls.child(
                            h_flex()
                                .id("event-keep")
                                .h(px(30.))
                                .px(px(12.))
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_size(px(13.))
                                .hover(|button| button.bg(theme::row_hover()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.delete_state = DeleteState::Idle;
                                    cx.notify();
                                }))
                                .child("Keep"),
                        );
                    }
                    content = content.child(controls);
                    if confirm && detail.notifies {
                        content = content.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child("The people invited get a cancellation."),
                        );
                    }
                    if let DeleteState::Failed(error) = &self.delete_state {
                        content = content.child(
                            div()
                                .text_size(px(12.))
                                .text_color(red)
                                .child(format!("Could not delete the event: {error}")),
                        );
                    }
                }
                if !detail.body.is_empty() {
                    content = content.child(
                        div()
                            .mt(px(8.))
                            .pt(px(8.))
                            .border_t_1()
                            .border_color(theme::border())
                            .text_size(px(13.))
                            .text_color(theme::text_soft())
                            .child(detail.body.clone()),
                    );
                }
            }
        }
        div()
            .absolute()
            .top(px(44.))
            .bottom(px(8.))
            .right(px(8.))
            .w(px(PANEL_WIDTH))
            .rounded(px(10.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::surface_raised())
            .overflow_hidden()
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .flex_none()
                            .items_start()
                            .gap(px(8.))
                            .p(px(16.))
                            .border_l_4()
                            .border_color(theme::color(edge))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(event.title.clone()),
                            )
                            .child(
                                div()
                                    .id("event-close")
                                    .size(px(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|button| button.bg(theme::row_hover()))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected_event = None;
                                        this.respond_state = RespondState::Idle;
                                        this.delete_state = DeleteState::Idle;
                                        cx.notify();
                                    }))
                                    .child(ic(IconName::X, 14., theme::text_muted())),
                            ),
                    )
                    .child(
                        div()
                            .id("event-scroll")
                            .flex_1()
                            .min_h_0()
                            .px(px(16.))
                            .pb(px(16.))
                            .overflow_y_scrollbar()
                            .child(content),
                    ),
            )
    }
}

/// "Thu 17 Dec · 09:00 – 10:30", with the end day when the event runs past midnight.
fn event_when(event: &Event) -> String {
    let day = |time: chrono::NaiveDateTime| time.format("%a %-d %b").to_string();
    if event.all_day {
        let mut last = event.end.date();
        if event.end.time() == chrono::NaiveTime::MIN {
            last -= Duration::days(1);
        }
        if last > event.start.date() {
            format!(
                "{} – {} · All day",
                day(event.start),
                last.format("%a %-d %b")
            )
        } else {
            format!("{} · All day", day(event.start))
        }
    } else if event.end.date() == event.start.date() {
        format!(
            "{} · {} – {}",
            day(event.start),
            event.start.format("%H:%M"),
            event.end.format("%H:%M")
        )
    } else {
        format!(
            "{} {} – {} {}",
            day(event.start),
            event.start.format("%H:%M"),
            day(event.end),
            event.end.format("%H:%M")
        )
    }
}

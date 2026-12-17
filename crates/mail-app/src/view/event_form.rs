//! The form of a new event, over the right of the Calendar tab.

use chrono::{Local, NaiveDate};
use graph::NewEvent;

use super::*;
use crate::calendar::{self, Event, FormText, ShowAs};
use crate::sync::Request;

/// The event being written. It takes the place of the detail panel.
pub(super) struct EventForm {
    pub(super) title: Entity<InputState>,
    pub(super) date: Entity<InputState>,
    pub(super) start: Entity<InputState>,
    pub(super) end: Entity<InputState>,
    pub(super) location: Entity<InputState>,
    pub(super) attendees: Entity<InputState>,
    pub(super) body: Entity<TextareaState>,
    /// The request is out; the form waits for the answer.
    pub(super) sending: bool,
    /// The week the new event is in, to show it once it exists.
    pub(super) monday: NaiveDate,
    /// The calendar it goes to (index into the list of calendars).
    pub(super) calendar: usize,
    pub(super) error: Option<String>,
}

impl MailView {
    pub(super) fn open_event_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = Local::now().naive_local();
        // The week on screen: today when it holds today, else its Monday.
        let day = if calendar::monday_of(now.date()) == self.week {
            now.date()
        } else {
            self.week
        };
        let (date, start, end) = calendar::form_defaults(now, day);
        let input = |text: String,
                     placeholder: &'static str,
                     cx: &mut Context<Self>,
                     window: &mut Window| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |input, cx| input.set_value(text, window, cx));
            input
        };
        let title = input(String::new(), "Add a title", cx, window);
        let date = input(date, "2026-12-18", cx, window);
        let start = input(start, "09:00", cx, window);
        let end = input(end, "10:00", cx, window);
        let location = input(String::new(), "Optional", cx, window);
        let attendees = input(String::new(), "Optional: name@example.com, …", cx, window);
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(4, 10)
                .placeholder("Add a description")
        });
        title.update(cx, |input, cx| input.focus(window, cx));
        self.selected_event = None;
        // The first calendar that shows and takes events, else the first that takes events.
        let writable = |checked: bool| {
            self.calendars
                .iter()
                .position(|entry| entry.can_edit && (entry.checked || !checked))
        };
        let calendar = writable(true).or(writable(false)).unwrap_or(0);
        self.event_form = Some(EventForm {
            title,
            date,
            start,
            end,
            location,
            attendees,
            body,
            sending: false,
            monday: self.week,
            calendar,
            error: None,
        });
        cx.notify();
    }

    fn form_event(&self, cx: &Context<Self>) -> Result<NewEvent, String> {
        let form = self.event_form.as_ref().ok_or("nothing to save")?;
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let (title, date, start, end) = (
            text(&form.title),
            text(&form.date),
            text(&form.start),
            text(&form.end),
        );
        let (location, attendees) = (text(&form.location), text(&form.attendees));
        let body = form.body.read(cx).value().to_string();
        calendar::new_event(&FormText {
            title: &title,
            date: &date,
            start: &start,
            end: &end,
            location: &location,
            attendees: &attendees,
            body: &body,
        })
    }

    pub(super) fn save_event_form(&mut self, cx: &mut Context<Self>) {
        if self.event_form.as_ref().is_none_or(|form| form.sending) {
            return;
        }
        let event = match self.form_event(cx) {
            Ok(event) => event,
            Err(error) => {
                if let Some(form) = &mut self.event_form {
                    form.error = Some(error);
                }
                cx.notify();
                return;
            }
        };
        let monday = calendar::monday_of(event.start.with_timezone(&Local).date_naive());
        let index = self.event_form.as_ref().map_or(0, |form| form.calendar);
        let Some(entry) = self.calendars.get(index).filter(|entry| entry.can_edit) else {
            if let Some(form) = &mut self.event_form {
                form.error = Some("Pick a calendar that takes events".into());
            }
            cx.notify();
            return;
        };
        let source = entry.source.clone();
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::CreateEvent(event, source)).is_ok()
                    && let Some(form) = &mut self.event_form
                {
                    form.sending = true;
                    form.monday = monday;
                    form.error = None;
                }
            }
            // Demo mode has no server: the event shows in its week at once.
            None => {
                self.event_form = None;
                self.week = monday;
                self.calendars[index].checked = true;
                self.load_week();
                self.events.push(Event {
                    id: format!("demo-new-{}", event.start.timestamp()),
                    title: event.subject,
                    start: event.start.with_timezone(&Local).naive_local(),
                    end: event.end.with_timezone(&Local).naive_local(),
                    all_day: false,
                    location: event.location,
                    show_as: ShowAs::Busy,
                    calendar: index,
                });
            }
        }
        cx.notify();
    }

    /// The server answered the request of the form.
    pub(super) fn event_created(&mut self, result: Result<String, String>) {
        let Some(form) = &mut self.event_form else {
            return;
        };
        match result {
            Ok(_) => {
                // The week of the new event is read again; it holds the event, so its calendar
                // shows.
                if let Some(entry) = self.calendars.get_mut(form.calendar) {
                    entry.checked = true;
                }
                self.week = form.monday;
                self.event_form = None;
                self.calendar_state = CalendarState::Loading;
                self.load_week();
            }
            Err(error) => {
                form.sending = false;
                form.error = Some(error);
            }
        }
    }

    pub(super) fn event_form_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let form = self.event_form.as_ref()?;
        let field = |label: &'static str, input: AnyElement| {
            h_flex()
                .gap(px(12.))
                .items_center()
                .pb(px(4.))
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(theme::text_muted())
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(input))
        };
        let plain = |input: &Entity<InputState>| {
            Input::new(input)
                .appearance(false)
                .bordered(false)
                .into_any_element()
        };
        let invites = !form.attendees.read(cx).value().trim().is_empty();
        let sending = form.sending;
        let save = h_flex()
            .id("event-save")
            .h(px(32.))
            .px(px(14.))
            .items_center()
            .rounded(px(6.))
            .bg(theme::color(BLUE_FILL))
            .text_color(white())
            .when(sending, |button| button.opacity(0.6))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.opacity(0.9))
                    .on_click(cx.listener(|this, _, _, cx| this.save_event_form(cx)))
            })
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if sending {
                        "Saving…"
                    } else if invites {
                        "Send invitations"
                    } else {
                        "Save"
                    }),
            );
        let discard = h_flex()
            .id("event-discard")
            .h(px(32.))
            .px(px(12.))
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(theme::row_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.event_form = None;
                        cx.notify();
                    }))
            })
            .child("Discard");
        Some(
            div()
                .absolute()
                .top(px(44.))
                .bottom(px(8.))
                .right(px(8.))
                .w(px(super::calendar_pane::PANEL_WIDTH))
                .rounded(px(10.))
                .border_1()
                .border_color(theme::border_strong())
                .bg(theme::surface_raised())
                .overflow_hidden()
                .child(
                    v_flex()
                        .size_full()
                        .gap(px(8.))
                        .p(px(16.))
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::BOLD)
                                .child("New event"),
                        )
                        .child(field("Title", plain(&form.title)))
                        .child(field("Calendar", self.calendar_choice(form.calendar, cx)))
                        .child(field("Date", plain(&form.date)))
                        .child(field("From", plain(&form.start)))
                        .child(field("To", plain(&form.end)))
                        .child(field("Where", plain(&form.location)))
                        .child(field("Invite", plain(&form.attendees)))
                        .child(
                            div()
                                .id("event-body")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .child(Textarea::new(&form.body).appearance(false).bordered(false)),
                        )
                        .children(form.error.clone().map(|error| {
                            div()
                                .text_size(px(12.))
                                .text_color(theme::color(0xd13438))
                                .child(error)
                        }))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .justify_end()
                                .child(discard)
                                .child(save),
                        ),
                ),
        )
    }

    /// The calendars that take events, one chip each; the picked one is filled.
    fn calendar_choice(&self, picked: usize, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .flex_wrap()
            .gap(px(6.))
            .py(px(2.))
            .children(
                self.calendars
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| entry.can_edit)
                    .map(|(index, entry)| {
                        let color = theme::color(entry.color);
                        h_flex()
                            .id(format!("event-calendar-{index}"))
                            .h(px(24.))
                            .max_w(px(150.))
                            .px(px(8.))
                            .items_center()
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color)
                            .cursor_pointer()
                            .text_size(px(12.))
                            .when(index == picked, |chip| chip.bg(color).text_color(white()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(form) = &mut this.event_form {
                                    form.calendar = index;
                                    cx.notify();
                                }
                            }))
                            .child(div().truncate().child(entry.name.clone()))
                    }),
            )
            .into_any_element()
    }
}

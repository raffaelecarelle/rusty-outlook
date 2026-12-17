//! The form of a new event, over the right of the Calendar tab.

use chrono::{Local, NaiveDate, NaiveTime};
use gpui_kit::component::date_picker::{DatePicker, DatePickerState};
use gpui_kit::component::time_field::{TimeField, TimeFieldState};
use graph::{Guest, NewEvent};

use super::*;
use crate::calendar::{self, Event, FormText, ShowAs};
use crate::sync::Request;

/// The reminders a new event can have, in minutes before it starts, as the form lists them.
const REMINDERS: [Option<u32>; 5] = [None, Some(5), Some(15), Some(30), Some(60)];

/// The event being written. It takes the place of the detail panel.
pub(super) struct EventForm {
    pub(super) title: Entity<InputState>,
    pub(super) date: Entity<DatePickerState>,
    /// A whole-day event: only `date` and `until` count and the times are hidden.
    pub(super) all_day: bool,
    /// The last day of a whole-day event.
    pub(super) until: Entity<DatePickerState>,
    /// A new event that comes back: how often, whether it stops on a day, and that day.
    pub(super) repeat: Option<graph::Every>,
    pub(super) repeat_ends: bool,
    pub(super) repeat_until: Entity<DatePickerState>,
    /// Minutes before the start of the reminder of a new event.
    pub(super) reminder: Option<u32>,
    pub(super) start: Entity<TimeFieldState>,
    pub(super) end: Entity<TimeFieldState>,
    pub(super) location: Entity<InputState>,
    pub(super) attendees: Entity<InputState>,
    pub(super) body: Entity<TextareaState>,
    /// The description when the form opened; it goes to the server only when it changes.
    pub(super) body_initial: String,
    /// The description of the event can be edited (it is whole and holds no meeting link).
    pub(super) body_editable: bool,
    /// The request is out; the form waits for the answer.
    pub(super) sending: bool,
    /// The week the new event is in, to show it once it exists.
    pub(super) monday: NaiveDate,
    /// The calendar it goes to (index into the list of calendars).
    pub(super) calendar: usize,
    pub(super) error: Option<String>,
    /// The id of the event being changed; `None` for a new one.
    pub(super) editing: Option<String>,
    /// The guests the event had when the form opened; the list goes only if the field changes it.
    pub(super) guests: Vec<Guest>,
}

impl EventForm {
    /// Sets the day and the two times of the form.
    #[cfg(test)]
    pub(super) fn set_when(
        &self,
        day: NaiveDate,
        from: NaiveTime,
        to: NaiveTime,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.date
            .update(cx, |picker, cx| picker.set_date(day, window, cx));
        self.start
            .update(cx, |field, cx| field.set_time(from, window, cx));
        self.end
            .update(cx, |field, cx| field.set_time(to, window, cx));
    }
}

impl MailView {
    pub(super) fn open_event_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_form(None, window, cx);
    }

    /// The form over the event on show, with its title, times and place.
    pub(super) fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let event = self
            .selected_event
            .and_then(|index| self.events.get(index))
            .cloned();
        // The guests come with the event in full; the form waits for it.
        let DetailState::Ready(detail) = &self.event_detail else {
            return;
        };
        let guests: Vec<Guest> = detail
            .attendees
            .iter()
            .filter(|invitee| !invitee.address.is_empty())
            .map(|invitee| Guest {
                address: invitee.address.clone(),
                kind: invitee.kind.clone(),
            })
            .collect();
        if let Some(event) = event {
            self.open_form(Some((event, guests)), window, cx);
        }
    }

    fn open_form(
        &mut self,
        edit: Option<(Event, Vec<Guest>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Local::now().naive_local();
        // The week on screen: today when it holds today, else its Monday.
        let day = if self.calendar_view == CalendarView::Day {
            self.focus
        } else if calendar::monday_of(now.date()) == self.week {
            now.date()
        } else {
            self.week
        };
        let (date, start, end) = match &edit {
            Some((event, _)) => (
                event.start.format("%Y-%m-%d").to_string(),
                event.start.format("%H:%M").to_string(),
                event.end.format("%H:%M").to_string(),
            ),
            None => calendar::form_defaults(now, day),
        };
        let input = |text: String,
                     placeholder: &'static str,
                     cx: &mut Context<Self>,
                     window: &mut Window| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |input, cx| input.set_value(text, window, cx));
            input
        };
        let title_text = edit
            .as_ref()
            .map(|(event, _)| event.title.clone())
            .unwrap_or_default();
        let place = edit
            .as_ref()
            .map(|(event, _)| event.location.clone())
            .unwrap_or_default();
        let invited = edit
            .as_ref()
            .map(|(_, guests)| {
                guests
                    .iter()
                    .map(|guest| guest.address.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let title = input(title_text, "Add a title", cx, window);
        let (day, from, to) = (
            NaiveDate::parse_from_str(&date, "%Y-%m-%d").unwrap_or(day),
            NaiveTime::parse_from_str(&start, "%H:%M").unwrap_or_default(),
            NaiveTime::parse_from_str(&end, "%H:%M").unwrap_or_default(),
        );
        // A whole-day event ends at the midnight after its last day.
        let last = match &edit {
            Some((event, _)) if event.all_day => {
                (event.end - chrono::Duration::days(1)).date().max(day)
            }
            _ => day,
        };
        let picker = |value: NaiveDate, cx: &mut Context<Self>, window: &mut Window| {
            cx.new(|cx| {
                let mut picker = DatePickerState::new(window, cx).date_format("%Y-%m-%d");
                picker.set_date(value, window, cx);
                picker
            })
        };
        let date = picker(day, cx, window);
        let until = picker(last, cx, window);
        // A series that stops starts with a day a month on.
        let repeat_until = picker(day + chrono::Duration::days(30), cx, window);
        let time_field = |time: NaiveTime, cx: &mut Context<Self>, window: &mut Window| {
            cx.new(|cx| {
                let mut field = TimeFieldState::new(window, cx);
                field.set_time(time, window, cx);
                field
            })
        };
        let start = time_field(from, cx, window);
        let end = time_field(to, cx, window);
        let location = input(place, "Optional", cx, window);
        let attendees = input(invited, "Optional: name@example.com, …", cx, window);
        // An event in edit has its description in the detail that is on show.
        let (body_initial, body_editable) = match (&edit, &self.event_detail) {
            (Some(_), DetailState::Ready(detail)) => (detail.body.clone(), detail.body_editable),
            _ => (String::new(), true),
        };
        let body = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(4, 10)
                .placeholder("Add a description");
            state.set_value(body_initial.clone(), window, cx);
            state
        });
        title.update(cx, |input, cx| input.focus(window, cx));
        self.selected_event = None;
        // The first calendar that shows and takes events, else the first that takes events.
        let writable = |checked: bool| {
            self.calendars
                .iter()
                .position(|entry| entry.can_edit && (entry.checked || !checked))
        };
        let calendar = match &edit {
            Some((event, _)) => event.calendar,
            None => writable(true).or(writable(false)).unwrap_or(0),
        };
        self.event_form = Some(EventForm {
            title,
            date,
            all_day: edit.as_ref().is_some_and(|(event, _)| event.all_day),
            until,
            repeat: None,
            repeat_ends: false,
            repeat_until,
            reminder: Some(15),
            start,
            end,
            location,
            attendees,
            body,
            body_initial,
            body_editable,
            sending: false,
            monday: self.week,
            calendar,
            error: None,
            editing: edit.as_ref().map(|(event, _)| event.id.clone()),
            guests: edit.map(|(_, guests)| guests).unwrap_or_default(),
        });
        cx.notify();
    }

    pub(super) fn form_event(&self, cx: &Context<Self>) -> Result<NewEvent, String> {
        let form = self.event_form.as_ref().ok_or("nothing to save")?;
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        // The pickers hold a date and times; the form turns them into the text the parser reads.
        let date = form
            .date
            .read(cx)
            .date()
            .start()
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let clock =
            |field: &Entity<TimeFieldState>| field.read(cx).time().format("%H:%M").to_string();
        let until = form
            .until
            .read(cx)
            .date()
            .start()
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let repeat_until = form
            .repeat_until
            .read(cx)
            .date()
            .start()
            .map(|date| date.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let (title, start, end) = (text(&form.title), clock(&form.start), clock(&form.end));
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
            all_day: form.all_day,
            until: &until,
            repeat: form.repeat,
            repeat_until: form.repeat_ends.then_some(repeat_until.as_str()),
            reminder: form.reminder,
        })
        .map(|mut event| {
            // ponytail: a changed description goes as plain text; a formatted one is flattened.
            event.body_changed = form.editing.is_some() && body.trim() != form.body_initial.trim();
            event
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
        if let Some(id) = self
            .event_form
            .as_ref()
            .and_then(|form| form.editing.clone())
        {
            let before = self
                .event_form
                .as_ref()
                .map_or(&[][..], |form| &form.guests[..]);
            let guests = calendar::guest_changes(before, &event.attendees);
            self.save_edit(id, event, guests, monday, cx);
            return;
        }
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
                    all_day: event.all_day,
                    location: event.location,
                    show_as: ShowAs::Busy,
                    calendar: index,
                    cancelled: false,
                    series: None,
                    reminder: None,
                });
            }
        }
        cx.notify();
    }

    /// Sends the changes of an event, or applies them at once in demo mode.
    fn save_edit(
        &mut self,
        id: String,
        event: NewEvent,
        guests: Option<Vec<Guest>>,
        monday: NaiveDate,
        cx: &mut Context<Self>,
    ) {
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::UpdateEvent(id, event, guests)).is_ok()
                    && let Some(form) = &mut self.event_form
                {
                    form.sending = true;
                    form.monday = monday;
                    form.error = None;
                }
            }
            // Demo mode has no server: the event changes in place.
            None => {
                self.event_form = None;
                self.week = monday;
                self.load_week();
                if let Some(demo) = self.events.iter_mut().find(|other| other.id == id) {
                    demo.title = event.subject;
                    demo.start = event.start.with_timezone(&Local).naive_local();
                    demo.end = event.end.with_timezone(&Local).naive_local();
                    demo.all_day = event.all_day;
                    demo.location = event.location;
                }
                self.selected_event = None;
            }
        }
        cx.notify();
    }

    /// The server answered an edit of `id`.
    pub(super) fn event_updated(&mut self, id: &str, result: Result<(), String>) {
        // The answer to a drag: nothing to read again unless the server refused (a read right after
        // a write may still return the old times).
        if self.moving.as_deref() == Some(id) {
            self.moving = None;
            if let Err(error) = result {
                self.move_failed = Some(error);
                self.calendar_state = CalendarState::Loading;
                self.load_week();
            }
            return;
        }
        let Some(form) = &mut self.event_form else {
            return;
        };
        if form.editing.as_deref() != Some(id) {
            return;
        }
        match result {
            Ok(()) => {
                // The week of the event is read again; it holds the changes.
                self.week = form.monday;
                self.event_form = None;
                self.selected_event = None;
                self.calendar_state = CalendarState::Loading;
                self.load_week();
            }
            Err(error) => {
                form.sending = false;
                form.error = Some(error);
            }
        }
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
        let editing = form.editing.is_some();
        let typed = form.attendees.read(cx).value().to_string();
        let invites = if editing {
            // An edit tells people only when the guest list changes.
            crate::compose::optional_recipients(&typed)
                .is_ok_and(|list| calendar::guest_changes(&form.guests, &list).is_some())
        } else {
            !typed.trim().is_empty()
        };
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
                    } else if invites && editing {
                        "Send updates"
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
                                .child(if editing { "Edit event" } else { "New event" }),
                        )
                        .child(field("Title", plain(&form.title)))
                        .when(!editing, |panel| {
                            panel.child(field("Calendar", self.calendar_choice(form.calendar, cx)))
                        })
                        .child(field("All day", self.all_day_choice(form.all_day, cx)))
                        .child(field(
                            "Date",
                            DatePicker::new(&form.date)
                                .cleanable(false)
                                .appearance(false)
                                .into_any_element(),
                        ))
                        .when(form.all_day, |panel| {
                            panel.child(field(
                                "Until",
                                DatePicker::new(&form.until)
                                    .cleanable(false)
                                    .appearance(false)
                                    .into_any_element(),
                            ))
                        })
                        .when(!form.all_day, |panel| {
                            panel
                                .child(field(
                                    "From",
                                    TimeField::new(&form.start).into_any_element(),
                                ))
                                .child(field("To", TimeField::new(&form.end).into_any_element()))
                        })
                        .when(!editing, |panel| {
                            panel
                                .child(field(
                                    "Repeat",
                                    self.chip_row(
                                        "event-repeat",
                                        &["No", "Daily", "Weekly", "Monthly", "Yearly"],
                                        match form.repeat {
                                            None => 0,
                                            Some(graph::Every::Day) => 1,
                                            Some(graph::Every::Week) => 2,
                                            Some(graph::Every::Month) => 3,
                                            Some(graph::Every::Year) => 4,
                                        },
                                        |form, pick| {
                                            form.repeat = [
                                                None,
                                                Some(graph::Every::Day),
                                                Some(graph::Every::Week),
                                                Some(graph::Every::Month),
                                                Some(graph::Every::Year),
                                            ][pick]
                                        },
                                        cx,
                                    ),
                                ))
                                .when(form.repeat.is_some(), |panel| {
                                    panel
                                        .child(field(
                                            "Ends",
                                            self.chip_row(
                                                "event-ends",
                                                &["Never", "On a day"],
                                                form.repeat_ends as usize,
                                                |form, pick| form.repeat_ends = pick == 1,
                                                cx,
                                            ),
                                        ))
                                        .when(form.repeat_ends, |panel| {
                                            panel.child(field(
                                                "Until",
                                                DatePicker::new(&form.repeat_until)
                                                    .cleanable(false)
                                                    .appearance(false)
                                                    .into_any_element(),
                                            ))
                                        })
                                })
                                .child(field(
                                    "Reminder",
                                    self.chip_row(
                                        "event-reminder",
                                        &["No", "5 min", "15 min", "30 min", "1 hour"],
                                        REMINDERS
                                            .iter()
                                            .position(|minutes| *minutes == form.reminder)
                                            .unwrap_or(0),
                                        |form, pick| form.reminder = REMINDERS[pick],
                                        cx,
                                    ),
                                ))
                        })
                        .child(field("Where", plain(&form.location)))
                        .child(field("Invite", plain(&form.attendees)))
                        .when(!editing || form.body_editable, |panel| {
                            panel.child(
                                div()
                                    .id("event-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scrollbar()
                                    .child(
                                        Textarea::new(&form.body).appearance(false).bordered(false),
                                    ),
                            )
                        })
                        .when(editing && !form.body_editable, |panel| {
                            panel.child(div().flex_1())
                        })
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

    /// The switch between a timed and a whole-day event.
    fn all_day_choice(&self, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let color = theme::color(BLUE_FILL);
        h_flex()
            .py(px(2.))
            .child(
                h_flex()
                    .id("event-all-day")
                    .h(px(24.))
                    .px(px(10.))
                    .items_center()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(color)
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(on, |chip| chip.bg(color).text_color(white()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(form) = &mut this.event_form {
                            form.all_day = !form.all_day;
                            cx.notify();
                        }
                    }))
                    .child(if on { "On" } else { "Off" }),
            )
            .into_any_element()
    }

    /// A row of chips, one of them picked; a click calls `pick` with the number of the chip.
    fn chip_row(
        &self,
        id: &'static str,
        labels: &[&'static str],
        picked: usize,
        pick: fn(&mut EventForm, usize),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = theme::color(BLUE_FILL);
        h_flex()
            .flex_wrap()
            .gap(px(6.))
            .py(px(2.))
            .children(labels.iter().enumerate().map(|(index, label)| {
                h_flex()
                    .id((id, index))
                    .h(px(24.))
                    .px(px(10.))
                    .items_center()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(color)
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(index == picked, |chip| chip.bg(color).text_color(white()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.event_form {
                            pick(form, index);
                            cx.notify();
                        }
                    }))
                    .child(*label)
            }))
            .into_any_element()
    }
}

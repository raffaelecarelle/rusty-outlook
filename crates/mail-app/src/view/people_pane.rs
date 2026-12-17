//! The People tab: the contacts of the mailbox, searchable, with one open on the right.

use super::*;
use crate::people;

/// Width of the list of contacts.
const LIST_WIDTH: f32 = 360.;

impl MailView {
    /// Opens the tab; the contacts are read the first time.
    pub(super) fn open_people(&mut self, cx: &mut Context<Self>) {
        self.section = Section::People;
        if self.people_state == CalendarState::Idle {
            match &self.wanted {
                Some(wanted) => {
                    if wanted.send(Request::Contacts).is_ok() {
                        self.people_state = CalendarState::Loading;
                    }
                }
                // Demo mode has no server.
                None => {
                    self.people = crate::demo::contacts();
                    self.people_state = CalendarState::Ready;
                }
            }
        }
        cx.notify();
    }

    /// The server answered the read of the contacts.
    pub(super) fn contacts_read(&mut self, result: Result<(Vec<graph::Contact>, bool), String>) {
        match result {
            Ok((list, more)) => {
                self.people = list;
                self.people_more = more;
                self.people_state = CalendarState::Ready;
            }
            Err(error) => self.people_state = CalendarState::Failed(error),
        }
    }

    /// A new message to `address`: the Mail tab opens its composer.
    pub(super) fn write_to(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.section = Section::Mail;
        if self.compose.is_none() {
            self.start_compose(
                Start {
                    title: "New message",
                    to: address.to_owned(),
                    cc: String::new(),
                    bcc: String::new(),
                    subject: String::new(),
                    text: String::new(),
                    thread: None,
                    draft_id: None,
                },
                ComposeKind::Blank,
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn people_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.people_search.read(cx).value().to_string();
        let found = people::matching(&self.people, &query);
        let selected = self
            .selected_person
            .as_ref()
            .and_then(|id| self.people.iter().find(|person| &person.id == id));
        let status = match &self.people_state {
            CalendarState::Loading => "Loading…".to_owned(),
            CalendarState::Failed(error) => format!("Could not read the contacts: {error}"),
            CalendarState::Ready if self.people.is_empty() => "No contacts".to_owned(),
            CalendarState::Ready if found.is_empty() => "No contact matches".to_owned(),
            _ if self.people_more => {
                format!("The first {} contacts are shown", self.people.len())
            }
            _ => String::new(),
        };
        let mut rows = v_flex()
            .id("people-list")
            .flex_1()
            .min_h_0()
            .px(px(8.))
            .gap(px(2.))
            .overflow_y_scrollbar();
        for person in found.iter().take(people::SHOWN) {
            let id = person.id.clone();
            let active = selected.is_some_and(|chosen| chosen.id == person.id);
            let sub = if !person.company.is_empty() {
                person.company.clone()
            } else {
                person.emails.first().cloned().unwrap_or_default()
            };
            rows = rows.child(
                h_flex()
                    .id(format!("person-{}", person.id))
                    .h(px(52.))
                    .flex_none()
                    .px(px(8.))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme::surface_raised()))
                    .when(!active, |row| row.hover(|row| row.bg(theme::row_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_person = Some(id.clone());
                        this.contact_delete = DeleteState::Idle;
                        this.contact_form = None;
                        cx.notify();
                    }))
                    .child(avatar(&person.name, 32.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(person.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child(sub),
                            ),
                    ),
            );
        }
        if found.len() > people::SHOWN {
            rows = rows.child(
                div()
                    .px(px(8.))
                    .py(px(8.))
                    .text_size(px(12.))
                    .text_color(theme::text_muted())
                    .child(format!(
                        "{} more: narrow the search",
                        found.len() - people::SHOWN
                    )),
            );
        }
        let list =
            v_flex()
                .w(px(LIST_WIDTH))
                .h_full()
                .flex_none()
                .child(
                    h_flex()
                        .flex_none()
                        .px(px(16.))
                        .pt(px(12.))
                        .pb(px(4.))
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(18.))
                                .font_weight(FontWeight::BOLD)
                                .child("People"),
                        )
                        .child(
                            h_flex()
                                .id("contact-new")
                                .h(px(28.))
                                .px(px(12.))
                                .items_center()
                                .rounded(px(6.))
                                .bg(theme::color(BLUE_FILL))
                                .text_color(white())
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(|button| button.opacity(0.9))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_new_contact(window, cx)
                                }))
                                .child("New contact"),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .px(px(16.))
                        .h(px(18.))
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(status),
                )
                .child(rows);
        h_flex()
            .flex_1()
            .h_full()
            .min_w_0()
            .min_h_0()
            .mr(px(8.))
            .mb(px(8.))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme::surface())
            .child(list)
            .child(div().w(px(1.)).h_full().bg(theme::border()))
            .child(match self.contact_form_panel(cx) {
                Some(form) => form,
                None => self.person_detail(selected, cx).into_any_element(),
            })
            .into_any_element()
    }

    fn person_detail(
        &self,
        person: Option<&graph::Contact>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(person) = person else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(theme::text_muted())
                .child("Select a contact")
                .into_any_element();
        };
        let label = |text: &'static str| {
            div()
                .w(px(72.))
                .flex_none()
                .text_size(px(13.))
                .text_color(theme::text_muted())
                .child(text)
        };
        let mut detail = v_flex()
            .id("person-detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(24.))
            .gap(px(8.))
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .gap(px(16.))
                    .items_center()
                    .pb(px(8.))
                    .child(avatar(&person.name, 64.))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(person.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme::text_muted())
                                    .child(
                                        [person.job_title.as_str(), person.company.as_str()]
                                            .iter()
                                            .filter(|part| !part.is_empty())
                                            .copied()
                                            .collect::<Vec<_>>()
                                            .join(" · "),
                                    ),
                            ),
                    ),
            );
        let red = theme::color(0xd13438);
        let confirm = self.contact_delete == DeleteState::Confirm;
        let sending = self.contact_delete == DeleteState::Sending;
        detail = detail.child(
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(
                    h_flex()
                        .id("contact-edit")
                        .h(px(30.))
                        .px(px(12.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border_strong())
                        .text_size(px(13.))
                        .cursor_pointer()
                        .hover(|button| button.bg(theme::row_hover()))
                        .on_click(cx.listener(|this, _, window, cx| this.edit_person(window, cx)))
                        .child("Edit"),
                )
                .child(
                    h_flex()
                        .id("contact-delete")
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
                        .on_click(cx.listener(|this, _, _, cx| this.delete_person(cx)))
                        .child(if sending {
                            "Deleting…"
                        } else if confirm {
                            "Yes, delete"
                        } else {
                            "Delete"
                        }),
                )
                .when(confirm, |row| {
                    row.child(
                        h_flex()
                            .id("contact-keep")
                            .h(px(30.))
                            .px(px(12.))
                            .items_center()
                            .rounded(px(6.))
                            .text_size(px(13.))
                            .cursor_pointer()
                            .hover(|button| button.bg(theme::row_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.contact_delete = DeleteState::Idle;
                                cx.notify();
                            }))
                            .child("Keep"),
                    )
                }),
        );
        if let DeleteState::Failed(error) = &self.contact_delete {
            detail = detail.child(
                div()
                    .text_size(px(12.))
                    .text_color(red)
                    .child(format!("Could not delete the contact: {error}")),
            );
        }
        for (index, address) in person.emails.iter().enumerate() {
            let to = address.clone();
            detail = detail.child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .child(label("Email"))
                    .child(div().flex_1().min_w_0().truncate().child(address.clone()))
                    .child(
                        h_flex()
                            .id(format!("person-mail-{index}"))
                            .h(px(28.))
                            .px(px(10.))
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::border_strong())
                            .text_size(px(12.))
                            .cursor_pointer()
                            .hover(|button| button.bg(theme::row_hover()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.write_to(&to, window, cx)
                            }))
                            .child("New message"),
                    ),
            );
        }
        for (name, number) in &person.phones {
            detail = detail.child(
                h_flex()
                    .gap(px(12.))
                    .items_center()
                    .child(label(name))
                    .child(div().flex_1().min_w_0().truncate().child(number.clone())),
            );
        }
        detail.into_any_element()
    }
}

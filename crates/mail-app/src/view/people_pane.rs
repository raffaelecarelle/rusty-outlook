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

    /// The text of the search box changed: the directory hits of the old text no longer answer it.
    pub(super) fn people_text_changed(&mut self, cx: &mut Context<Self>) {
        self.directory.clear();
        self.directory_query.clear();
        self.directory_state = CalendarState::Idle;
        cx.notify();
    }

    /// Enter in the search box: asks the directory of the organization for the same text.
    pub(super) fn search_directory(&mut self, cx: &mut Context<Self>) {
        if self.section != Section::People {
            return;
        }
        let query = self.people_search.read(cx).value().trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.directory_query = query.clone();
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::SearchPeople(query)).is_ok() {
                    self.directory_state = CalendarState::Loading;
                }
            }
            // Demo mode has no server: the made-up directory is filtered like the contacts.
            None => {
                let all = crate::demo::directory();
                self.directory = people::matching(&all, &query)
                    .into_iter()
                    .cloned()
                    .collect();
                self.directory_state = CalendarState::Ready;
            }
        }
        cx.notify();
    }

    /// The directory answered the search of `query`; an answer for older text is dropped.
    pub(super) fn directory_read(
        &mut self,
        query: &str,
        result: Result<Vec<graph::Contact>, String>,
    ) {
        // Typing again forgets the query, so an older answer does not match it.
        if query != self.directory_query {
            return;
        }
        match result {
            Ok(list) => {
                // What is already a contact is not shown twice.
                self.directory = list
                    .into_iter()
                    .filter(|person| {
                        !self.people.iter().any(|contact| {
                            !person.emails.is_empty()
                                && contact.emails.iter().any(|email| {
                                    person
                                        .emails
                                        .iter()
                                        .any(|other| other.eq_ignore_ascii_case(email))
                                })
                        })
                    })
                    .collect();
                self.directory_state = CalendarState::Ready;
            }
            Err(error) => self.directory_state = CalendarState::Failed(error),
        }
    }

    /// Adds the person of the directory on show to the contacts.
    pub(super) fn add_directory_person(&mut self, cx: &mut Context<Self>) {
        let Some(person) = self
            .selected_person
            .as_ref()
            .and_then(|id| self.directory.iter().find(|person| &person.id == id))
            .cloned()
        else {
            return;
        };
        let phone = |label: &str| {
            person
                .phones
                .iter()
                .filter(|(name, _)| *name == label)
                .map(|(_, number)| number.clone())
                .collect::<Vec<_>>()
        };
        let contact = graph::NewContact {
            name: person.name.clone(),
            company: person.company.clone(),
            job_title: person.job_title.clone(),
            emails: person.emails.clone(),
            work_phones: phone("Work"),
            mobile_phone: phone("Mobile").into_iter().next().unwrap_or_default(),
            home_phones: phone("Home"),
        };
        match &self.wanted {
            Some(wanted) => {
                if self.directory_adding.is_none()
                    && wanted.send(Request::CreateContact(contact.clone())).is_ok()
                {
                    self.directory_adding = Some(contact);
                }
            }
            None => {
                let id = format!("demo-added-{}", self.people.len());
                self.contact_saved(id, contact);
            }
        }
        cx.notify();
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
        let selected = self.selected_person.as_ref().and_then(|id| {
            self.people
                .iter()
                .chain(&self.directory)
                .find(|person| &person.id == id)
        });
        let status = match &self.people_state {
            CalendarState::Loading => "Loading…".to_owned(),
            CalendarState::Failed(error) => format!("Could not read the contacts: {error}"),
            CalendarState::Ready if self.people.is_empty() => "No contacts".to_owned(),
            _ if self.directory_state == CalendarState::Loading => {
                "Searching the directory…".to_owned()
            }
            _ if matches!(self.directory_state, CalendarState::Failed(_)) => {
                match &self.directory_state {
                    CalendarState::Failed(error) => format!("Directory: {error}"),
                    _ => String::new(),
                }
            }
            CalendarState::Ready
                if found.is_empty() && self.directory_state == CalendarState::Idle =>
            {
                if query.trim().is_empty() {
                    "No contact matches".to_owned()
                } else {
                    "No contact matches. Press Enter to search the directory".to_owned()
                }
            }
            CalendarState::Ready
                if self.directory_state == CalendarState::Ready && self.directory.is_empty() =>
            {
                "Nobody in the directory matches".to_owned()
            }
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
        let shown: Vec<&graph::Contact> = found.iter().copied().take(people::SHOWN).collect();
        let mut row_list: Vec<(&graph::Contact, bool)> =
            shown.into_iter().map(|person| (person, false)).collect();
        row_list.extend(self.directory.iter().map(|person| (person, true)));
        let first_directory = row_list
            .iter()
            .position(|(_, from_directory)| *from_directory);
        for (at, (person, _)) in row_list.iter().enumerate() {
            if Some(at) == first_directory {
                rows = rows.child(
                    div()
                        .px(px(8.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child("Directory"),
                );
            }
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
        let from_directory = person.id.starts_with("people-");
        if from_directory {
            detail = detail.child(
                h_flex().child(
                    h_flex()
                        .id("contact-add")
                        .h(px(30.))
                        .px(px(12.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border_strong())
                        .text_size(px(13.))
                        .cursor_pointer()
                        .hover(|button| button.bg(theme::row_hover()))
                        .on_click(cx.listener(|this, _, _, cx| this.add_directory_person(cx)))
                        .child("Add to contacts"),
                ),
            );
        }
        detail = detail.when(!from_directory, |detail| {
            detail.child(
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
                            .on_click(
                                cx.listener(|this, _, window, cx| this.edit_person(window, cx)),
                            )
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
            )
        });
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

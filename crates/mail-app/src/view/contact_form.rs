//! The form of a contact (new or changed) and the deletion of one, in the People tab.

use graph::{Contact, NewContact};

use super::*;
use crate::sync::Request;

/// The contact being written. It takes the place of the detail on the right.
pub(super) struct ContactForm {
    pub(super) name: Entity<InputState>,
    pub(super) company: Entity<InputState>,
    pub(super) job_title: Entity<InputState>,
    /// Addresses, separated by commas.
    pub(super) emails: Entity<InputState>,
    /// Phone numbers, separated by commas.
    pub(super) work: Entity<InputState>,
    pub(super) mobile: Entity<InputState>,
    pub(super) home: Entity<InputState>,
    /// The id of the contact being changed; `None` for a new one.
    pub(super) editing: Option<String>,
    /// The request is out; the form waits for the answer.
    pub(super) sending: bool,
    pub(super) error: Option<String>,
    /// What went out, to show it once the server says yes (a read right after a write can still
    /// return the old book, so the list is changed here and not read again).
    pub(super) pending: Option<NewContact>,
}

/// The numbers of `phones` with this label, as one text.
fn numbers(person: &Contact, label: &str) -> String {
    person
        .phones
        .iter()
        .filter(|(name, _)| *name == label)
        .map(|(_, number)| number.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Splits what was typed at commas; empty parts go.
fn list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The contact a form's text makes, or what is wrong with it.
pub(super) fn new_contact(
    name: &str,
    company: &str,
    job_title: &str,
    emails: &str,
    work: &str,
    mobile: &str,
    home: &str,
) -> Result<NewContact, String> {
    let emails = compose::optional_recipients(emails)?;
    let mut name = name.trim().to_owned();
    if name.is_empty() {
        // Like Outlook, a contact with only an address is named after it.
        name = emails
            .first()
            .cloned()
            .or_else(|| Some(company.trim().to_owned()).filter(|company| !company.is_empty()))
            .ok_or("Add a name")?;
    }
    Ok(NewContact {
        name,
        company: company.trim().to_owned(),
        job_title: job_title.trim().to_owned(),
        emails,
        work_phones: list(work),
        mobile_phone: mobile.trim().to_owned(),
        home_phones: list(home),
    })
}

impl MailView {
    pub(super) fn open_new_contact(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_contact_form(None, window, cx);
    }

    pub(super) fn edit_person(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let person = self
            .selected_person
            .as_ref()
            .and_then(|id| self.people.iter().find(|person| &person.id == id))
            .cloned();
        if let Some(person) = person {
            self.open_contact_form(Some(person), window, cx);
        }
    }

    fn open_contact_form(
        &mut self,
        person: Option<Contact>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let person = person.unwrap_or_default();
        let editing = (!person.id.is_empty()).then(|| person.id.clone());
        let input = |text: String,
                     placeholder: &'static str,
                     cx: &mut Context<Self>,
                     window: &mut Window| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            input.update(cx, |input, cx| input.set_value(text, window, cx));
            input
        };
        let name = input(person.name.clone(), "Name", cx, window);
        let company = input(person.company.clone(), "Optional", cx, window);
        let job_title = input(person.job_title.clone(), "Optional", cx, window);
        let emails = input(person.emails.join(", "), "name@example.com, …", cx, window);
        let work = input(numbers(&person, "Work"), "Optional", cx, window);
        let mobile = input(numbers(&person, "Mobile"), "Optional", cx, window);
        let home = input(numbers(&person, "Home"), "Optional", cx, window);
        name.update(cx, |input, cx| input.focus(window, cx));
        self.contact_delete = DeleteState::Idle;
        self.contact_form = Some(ContactForm {
            name,
            company,
            job_title,
            emails,
            work,
            mobile,
            home,
            editing,
            sending: false,
            error: None,
            pending: None,
        });
        cx.notify();
    }

    fn contact_from_form(&self, cx: &Context<Self>) -> Result<NewContact, String> {
        let form = self.contact_form.as_ref().ok_or("nothing to save")?;
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        new_contact(
            &text(&form.name),
            &text(&form.company),
            &text(&form.job_title),
            &text(&form.emails),
            &text(&form.work),
            &text(&form.mobile),
            &text(&form.home),
        )
    }

    pub(super) fn save_contact(&mut self, cx: &mut Context<Self>) {
        if self.contact_form.as_ref().is_none_or(|form| form.sending) {
            return;
        }
        let contact = match self.contact_from_form(cx) {
            Ok(contact) => contact,
            Err(error) => {
                if let Some(form) = &mut self.contact_form {
                    form.error = Some(error);
                }
                cx.notify();
                return;
            }
        };
        let editing = self.contact_form.as_ref().and_then(|f| f.editing.clone());
        match &self.wanted {
            Some(wanted) => {
                let request = match &editing {
                    Some(id) => Request::UpdateContact(id.clone(), contact.clone()),
                    None => Request::CreateContact(contact.clone()),
                };
                if wanted.send(request).is_ok()
                    && let Some(form) = &mut self.contact_form
                {
                    form.sending = true;
                    form.error = None;
                    form.pending = Some(contact);
                }
            }
            // Demo mode has no server: the book changes in place.
            None => {
                let id = editing.unwrap_or_else(|| format!("demo-new-{}", self.people.len()));
                self.contact_saved(id, contact);
            }
        }
        cx.notify();
    }

    /// The contact is in the book (new or changed): the list shows it, sorted, and it opens.
    pub(super) fn contact_saved(&mut self, id: String, contact: NewContact) {
        let saved = contact.into_contact(id.clone());
        match self.people.iter_mut().find(|person| person.id == id) {
            Some(person) => *person = saved,
            None => self.people.push(saved),
        }
        self.people.sort_by_key(|person| person.name.to_lowercase());
        self.selected_person = Some(id);
        self.contact_form = None;
    }

    /// The answer to the creation of the contact of the form.
    pub(super) fn contact_created(&mut self, result: Result<String, String>) {
        // A person of the directory added from the detail: no form is open.
        if self.contact_form.is_none() {
            if let (Some(contact), Ok(id)) = (self.directory_adding.take(), result) {
                self.contact_saved(id, contact);
            }
            return;
        }
        let Some(form) = &mut self.contact_form else {
            return;
        };
        match (result, form.pending.take()) {
            (Ok(id), Some(contact)) => self.contact_saved(id, contact),
            (Err(error), pending) => {
                form.sending = false;
                form.pending = pending;
                form.error = Some(error);
            }
            // The form was closed or is not the one that asked: nothing to show.
            (Ok(_), None) => {}
        }
    }

    /// The answer to the change of contact `id`.
    pub(super) fn contact_updated(&mut self, id: &str, result: Result<(), String>) {
        let Some(form) = &mut self.contact_form else {
            return;
        };
        if form.editing.as_deref() != Some(id) {
            return;
        }
        match (result, form.pending.take()) {
            (Ok(()), Some(contact)) => self.contact_saved(id.to_owned(), contact),
            (Err(error), pending) => {
                form.sending = false;
                form.pending = pending;
                form.error = Some(error);
            }
            (Ok(()), None) => {}
        }
    }

    /// The first click on Delete asks to confirm; the second deletes the contact on show.
    pub(super) fn delete_person(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_person.clone() else {
            return;
        };
        match self.contact_delete {
            DeleteState::Sending => return,
            DeleteState::Idle | DeleteState::Failed(_) => {
                self.contact_delete = DeleteState::Confirm;
                cx.notify();
                return;
            }
            DeleteState::Confirm => {}
        }
        match &self.wanted {
            Some(wanted) => {
                if wanted.send(Request::DeleteContact(id)).is_ok() {
                    self.contact_delete = DeleteState::Sending;
                }
            }
            None => self.contact_removed(&id),
        }
        cx.notify();
    }

    fn contact_removed(&mut self, id: &str) {
        self.people.retain(|person| person.id != id);
        if self.selected_person.as_deref() == Some(id) {
            self.selected_person = None;
        }
        self.contact_delete = DeleteState::Idle;
    }

    /// The answer to the deletion of contact `id`.
    pub(super) fn contact_deleted(&mut self, id: &str, result: Result<(), String>) {
        match result {
            Ok(()) => self.contact_removed(id),
            Err(error) if self.selected_person.as_deref() == Some(id) => {
                self.contact_delete = DeleteState::Failed(error)
            }
            Err(_) => {}
        }
    }

    pub(super) fn contact_form_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.contact_form.as_ref()?;
        let field = |label: &'static str, input: &Entity<InputState>| {
            h_flex()
                .gap(px(12.))
                .items_center()
                .pb(px(4.))
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .w(px(88.))
                        .flex_none()
                        .text_size(px(13.))
                        .text_color(theme::text_muted())
                        .child(label),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(input)
                            .appearance(false)
                            .bordered(false)
                            .into_any_element(),
                    ),
                )
        };
        let sending = form.sending;
        let save = h_flex()
            .id("contact-save")
            .h(px(32.))
            .px(px(14.))
            .items_center()
            .rounded(px(6.))
            .bg(theme::color(BLUE_FILL))
            .text_color(white())
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(sending, |button| button.opacity(0.5))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.save_contact(cx)))
            .child(if sending { "Saving…" } else { "Save" });
        let discard = h_flex()
            .id("contact-discard")
            .h(px(32.))
            .px(px(14.))
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .cursor_pointer()
            .hover(|button| button.bg(theme::row_hover()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.contact_form = None;
                cx.notify();
            }))
            .child("Discard");
        Some(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .p(px(24.))
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::BOLD)
                        .child(if form.editing.is_some() {
                            "Edit contact"
                        } else {
                            "New contact"
                        }),
                )
                .child(field("Name", &form.name))
                .child(field("Company", &form.company))
                .child(field("Job title", &form.job_title))
                .child(field("Email", &form.emails))
                .child(field("Work", &form.work))
                .child(field("Mobile", &form.mobile))
                .child(field("Home", &form.home))
                .child(div().flex_1())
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
                )
                .into_any_element(),
        )
    }
}

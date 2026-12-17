//! Folders of the owner's own (new, rename, delete) and the categories of the open message.

use super::*;
use crate::sync::Request;

/// The categories of the open message and all the ones there are.
pub(super) struct MessageCategories {
    pub(super) message: String,
    pub(super) all: Vec<String>,
    pub(super) mine: Vec<String>,
}

/// Whether the mailbox made this folder itself. Those cannot be renamed or deleted.
// ponytail: matched by name in English and Italian; the server refuses the rest, and the answer
// shows in the status line.
pub(super) fn is_system_folder(name: &str) -> bool {
    const NAMES: &[&str] = &[
        "inbox",
        "posta in arrivo",
        "drafts",
        "bozze",
        "sent items",
        "posta inviata",
        "elementi inviati",
        "deleted items",
        "posta eliminata",
        "elementi eliminati",
        "junk email",
        "posta indesiderata",
        "archive",
        "archivio",
        "outbox",
        "posta in uscita",
        "conversation history",
        "cronologia conversazioni",
        "notes",
        "note",
        "rss feeds",
    ];
    NAMES.contains(&name.trim().to_lowercase().as_str())
}

/// `categories` with `name` taken out if it is there, put in if it is not.
pub(super) fn toggled(categories: &[String], name: &str) -> Vec<String> {
    if categories.iter().any(|category| category == name) {
        categories
            .iter()
            .filter(|category| *category != name)
            .cloned()
            .collect()
    } else {
        categories
            .iter()
            .cloned()
            .chain(std::iter::once(name.to_owned()))
            .collect()
    }
}

impl MailView {
    fn say(&self, text: &str) {
        if let Ok(mut status) = self.status.lock() {
            *status = text.to_owned();
        }
    }

    /// The name typed in the folder box, if it is one.
    fn typed_folder_name(&self, cx: &App) -> Option<String> {
        let name = self.folder_name.read(cx).value().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    pub(super) fn create_folder(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.typed_folder_name(cx) else {
            return;
        };
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::NewFolder(name));
            }
            None => self.say("Folders cannot be changed in the demo"),
        }
        cx.notify();
    }

    pub(super) fn rename_folder(&mut self, cx: &mut Context<Self>) {
        let (Some(name), Some(id)) = (self.typed_folder_name(cx), self.own_folder()) else {
            return;
        };
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::RenameFolder(id, name));
            }
            None => self.say("Folders cannot be changed in the demo"),
        }
        cx.notify();
    }

    /// The first click asks to confirm, the second one deletes the open folder.
    pub(super) fn delete_folder(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.own_folder() else {
            return;
        };
        if self.folder_delete != DeleteState::Confirm {
            self.folder_delete = DeleteState::Confirm;
            cx.notify();
            return;
        }
        self.folder_delete = DeleteState::Idle;
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::DeleteFolder(id));
            }
            None => self.say("Folders cannot be changed in the demo"),
        }
        cx.notify();
    }

    /// The id of the open folder when it is one the owner made.
    fn own_folder(&self) -> Option<String> {
        self.folders
            .iter()
            .find(|folder| Some(&folder.id) == self.folder.as_ref())
            .filter(|folder| !is_system_folder(&folder.name))
            .map(|folder| folder.id.clone())
    }

    /// The box and the buttons under the list of folders.
    pub(super) fn folder_tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let own = self.own_folder().is_some();
        let confirm = self.folder_delete == DeleteState::Confirm && own;
        let button = |id: &'static str, label: &'static str| {
            h_flex()
                .id(id)
                .h(px(28.))
                .px(px(10.))
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::border_strong())
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|button| button.bg(theme::row_hover()))
                .child(label)
        };
        v_flex()
            .gap(px(6.))
            .px(px(4.))
            .pt(px(8.))
            .child(Input::new(&self.folder_name))
            .child(
                h_flex()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        button("folder-new", "New")
                            .on_click(cx.listener(|this, _, _, cx| this.create_folder(cx))),
                    )
                    .when(own, |row| {
                        row.child(
                            button("folder-rename", "Rename")
                                .on_click(cx.listener(|this, _, _, cx| this.rename_folder(cx))),
                        )
                        .child(
                            button(
                                "folder-delete",
                                if confirm { "Yes, delete" } else { "Delete" },
                            )
                            .when(confirm, |button| button.text_color(theme::color(0xd13438)))
                            .on_click(cx.listener(|this, _, _, cx| this.delete_folder(cx))),
                        )
                    })
                    .when(confirm, |row| {
                        row.child(button("folder-keep", "Keep").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.folder_delete = DeleteState::Idle;
                                cx.notify();
                            },
                        )))
                    }),
            )
    }

    /// Turns desktop notifications on or off, and keeps the choice in the settings file.
    pub(super) fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        self.notifications = !self.notifications;
        crate::settings::Settings {
            notifications: self.notifications,
        }
        .save();
        cx.notify();
    }

    /// The setting under the folders.
    pub(super) fn settings_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex().px(px(4.)).pt(px(12.)).child(
            h_flex()
                .id("notifications")
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(theme::text_soft())
                .cursor_pointer()
                .hover(|row| row.bg(theme::row_hover()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_notifications(cx)))
                .child(ic(IconName::Bell, 14., theme::text_soft()))
                .child(if self.notifications {
                    "Notifications: on"
                } else {
                    "Notifications: off"
                }),
        )
    }

    /// Asks for the categories of the message just opened.
    pub(super) fn load_categories(&mut self, id: &str) {
        self.categories = None;
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::Categories(id.to_owned()));
            }
            None => {
                self.categories = Some(MessageCategories {
                    message: id.to_owned(),
                    all: ["Red category", "Blue category", "Work"]
                        .map(str::to_owned)
                        .to_vec(),
                    mine: Vec::new(),
                })
            }
        }
    }

    pub(super) fn categories_read(
        &mut self,
        id: &str,
        result: Result<(Vec<String>, Vec<String>), String>,
    ) {
        if self.selected.as_deref() != Some(id) {
            return;
        }
        // A message without categories set up shows no row; a failure only hides it.
        self.categories = result.ok().map(|(all, mine)| MessageCategories {
            message: id.to_owned(),
            all,
            mine,
        });
    }

    pub(super) fn categories_set(&mut self, id: &str, result: Result<(), String>) {
        if let Err(error) = result {
            self.say(&format!("Could not change the categories: {error}"));
            // What the server holds is what the row shows again.
            if self.selected.as_deref() == Some(id) {
                self.load_categories(id);
            }
        }
    }

    /// A click on a category of the open message: on if it was off, off if it was on.
    pub(super) fn toggle_category(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(categories) = &mut self.categories else {
            return;
        };
        categories.mine = toggled(&categories.mine, name);
        if let Some(wanted) = &self.wanted {
            let _ = wanted.send(Request::SetCategories(
                categories.message.clone(),
                categories.mine.clone(),
            ));
        }
        cx.notify();
    }

    /// One chip per category, lit for those on the message. Nothing when none is set up.
    pub(super) fn categories_row(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let categories = self.categories.as_ref().filter(|c| c.message == id)?;
        let mut names = categories.all.clone();
        // A category the message has and the list does not: still shown, so it can be removed.
        names.extend(
            categories
                .mine
                .iter()
                .filter(|name| !categories.all.contains(name))
                .cloned(),
        );
        if names.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .gap(px(6.))
                .flex_wrap()
                .items_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child("Categories"),
                )
                .children(names.into_iter().enumerate().map(|(at, name)| {
                    let on = categories.mine.contains(&name);
                    let clicked = name.clone();
                    div()
                        .id(ElementId::Name(format!("category-{at}").into()))
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(on, |chip| {
                            chip.bg(theme::color(BLUE_FILL)).text_color(white())
                        })
                        .when(!on, |chip| {
                            chip.bg(theme::surface_raised())
                                .hover(|chip| chip.bg(theme::border_strong()))
                        })
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_category(&clicked, cx)),
                        )
                        .child(name)
                })),
        )
    }
}

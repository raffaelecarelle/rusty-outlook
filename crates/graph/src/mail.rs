//! Outlook mail over Microsoft Graph: folders, message pages, delta sync, read flag, send.
//!
//! Which token carries `Mail.*` depends on the Outlook web page's MSAL cache and is not
//! verified yet (see OUTLOOK-PORT.md, section 4). Only the Graph scopes are named here.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use session::{GRAPH, Method, Scope};

use crate::client::Graph;
use crate::error::Result;
use crate::page::Page;
use crate::urls::segment;

const READ_SCOPE: &str = "Mail.ReadWrite";
const SEND_SCOPE: &str = "Mail.Send";
/// Fields the list needs; the body is fetched with the single message.
const LIST_FIELDS: &str = "id,subject,bodyPreview,from,toRecipients,receivedDateTime,isRead,hasAttachments,importance,conversationId,parentFolderId,flag";
pub const MAIL_PAGE_SIZE: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailFolder {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub unread_item_count: u32,
    #[serde(default)]
    pub total_item_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MailAddress {
    pub name: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MailRecipient {
    #[serde(rename = "emailAddress")]
    pub email: MailAddress,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MailBody {
    /// `html` or `text`.
    #[serde(rename = "contentType")]
    pub content_type: String,
    pub content: String,
}

/// A message as listed or opened. Under delta, a removed message carries only `id` and
/// `@removed`, so every other field is optional.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailMessage {
    pub id: String,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub body_preview: Option<String>,
    #[serde(default)]
    pub from: Option<MailRecipient>,
    #[serde(default)]
    pub to_recipients: Vec<MailRecipient>,
    #[serde(default)]
    pub received_date_time: Option<DateTime<Utc>>,
    #[serde(default)]
    pub is_read: Option<bool>,
    #[serde(default)]
    pub has_attachments: Option<bool>,
    #[serde(default)]
    pub importance: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub body: Option<MailBody>,
    #[serde(default, rename = "@removed")]
    pub removed: Option<Value>,
}

impl MailMessage {
    /// Delta tells a deletion or a move out of the folder with `@removed`.
    pub fn is_removed(&self) -> bool {
        self.removed.is_some()
    }
}

/// A message to send. `html` picks the body type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewMail {
    pub subject: String,
    pub body: String,
    pub html: bool,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub save_to_sent: bool,
}

pub(crate) fn folders_url() -> String {
    format!("{GRAPH}/v1.0/me/mailFolders?$top=100")
}

pub(crate) fn messages_url(folder: &str, top: usize) -> String {
    format!(
        "{GRAPH}/v1.0/me/mailFolders/{}/messages?$select={LIST_FIELDS}&$orderby=receivedDateTime%20desc&$top={}",
        segment(folder),
        top.clamp(1, MAIL_PAGE_SIZE)
    )
}

pub(crate) fn delta_url(folder: &str) -> String {
    format!(
        "{GRAPH}/v1.0/me/mailFolders/{}/messages/delta?$select={LIST_FIELDS}",
        segment(folder)
    )
}

pub(crate) fn message_url(id: &str) -> String {
    format!("{GRAPH}/v1.0/me/messages/{}", segment(id))
}

pub(crate) fn send_url() -> String {
    format!("{GRAPH}/v1.0/me/sendMail")
}

fn recipients(addresses: &[String]) -> Vec<Value> {
    addresses
        .iter()
        .map(|address| json!({ "emailAddress": { "address": address } }))
        .collect()
}

pub fn send_mail_body(mail: &NewMail) -> Value {
    json!({
        "message": {
            "subject": mail.subject,
            "body": {
                "contentType": if mail.html { "html" } else { "text" },
                "content": mail.body,
            },
            "toRecipients": recipients(&mail.to),
            "ccRecipients": recipients(&mail.cc),
        },
        "saveToSentItems": mail.save_to_sent,
    })
}

impl Graph {
    pub async fn mail_folders(&self) -> Result<Vec<MailFolder>> {
        self.get_all(&folders_url(), Scope::graph(READ_SCOPE)).await
    }

    /// Newest first. `folder` is an id or a well-known name (`inbox`, `sentitems`, ...).
    pub async fn mail_messages(&self, folder: &str, top: usize) -> Result<Page<MailMessage>> {
        self.get_page(&messages_url(folder, top), Scope::graph(READ_SCOPE))
            .await
    }

    /// First delta round of a folder. Follow `next_link` with [`Graph::mail_delta_at`] until a
    /// page carries `delta_link`, keep that link, and use it for the next round.
    pub async fn mail_delta(&self, folder: &str) -> Result<Page<MailMessage>> {
        self.mail_delta_at(&delta_url(folder)).await
    }

    pub async fn mail_delta_at(&self, link: &str) -> Result<Page<MailMessage>> {
        self.get_page(link, Scope::graph(READ_SCOPE)).await
    }

    /// The message with its body.
    pub async fn mail_message(&self, id: &str) -> Result<MailMessage> {
        let body = self
            .get(&message_url(id), &Scope::graph(READ_SCOPE))
            .await?;
        Ok(serde_json::from_value(body)?)
    }

    pub async fn mark_mail_read(&self, id: &str, read: bool) -> Result<()> {
        self.session()
            .request(
                Method::Patch,
                &message_url(id),
                &Scope::graph(READ_SCOPE),
                Some(json!({ "isRead": read })),
            )
            .await?;
        Ok(())
    }

    pub async fn send_mail(&self, mail: &NewMail) -> Result<()> {
        self.session()
            .request(
                Method::Post,
                &send_url(),
                &Scope::graph(SEND_SCOPE),
                Some(send_mail_body(mail)),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic shapes of the documented Graph answers, no real mailbox data.
    #[test]
    fn parses_a_folder_listing() {
        let page: Page<MailFolder> = Page::parse(
            json!({"value": [
                {"id": "f1", "displayName": "Inbox", "parentFolderId": "root",
                 "unreadItemCount": 3, "totalItemCount": 12},
                {"id": "f2", "displayName": "Archive"}
            ]}),
            Scope::graph(READ_SCOPE),
        )
        .unwrap();
        assert_eq!(page.items[0].unread_item_count, 3);
        assert_eq!(page.items[1].total_item_count, 0);
        assert_eq!(page.items[1].parent_folder_id, None);
    }

    #[test]
    fn parses_messages_and_delta_removals() {
        let page: Page<MailMessage> = Page::parse(
            json!({
                "value": [
                    {"id": "m1", "subject": "Hello", "bodyPreview": "Hi there",
                     "from": {"emailAddress": {"name": "Ann", "address": "ann@example.test"}},
                     "toRecipients": [{"emailAddress": {"address": "me@example.test"}}],
                     "receivedDateTime": "2026-12-16T09:30:00Z",
                     "isRead": false, "hasAttachments": true, "importance": "normal",
                     "body": {"contentType": "html", "content": "<p>Hi</p>"}},
                    {"id": "m2", "@removed": {"reason": "deleted"}}
                ],
                "@odata.nextLink": "https://graph.microsoft.com/v1.0/me/x?$skiptoken=a",
                "@odata.deltaLink": null
            }),
            Scope::graph(READ_SCOPE),
        )
        .unwrap();
        let first = &page.items[0];
        assert_eq!(
            first.from.as_ref().unwrap().email.name.as_deref(),
            Some("Ann")
        );
        assert_eq!(first.is_read, Some(false));
        assert_eq!(first.body.as_ref().unwrap().content_type, "html");
        assert!(!first.is_removed());
        assert!(page.items[1].is_removed());
        assert_eq!(page.items[1].subject, None);
        assert!(page.next_link.is_some() && page.delta_link.is_none());
    }

    #[test]
    fn urls_encode_ids_and_clamp_the_page_size() {
        assert!(messages_url("inbox", 500).ends_with("&$top=50"));
        assert!(messages_url("inbox", 0).ends_with("&$top=1"));
        assert!(messages_url("AAMk/=x", 10).contains("/mailFolders/AAMk%2F%3Dx/messages?"));
        assert!(delta_url("inbox").contains("/mailFolders/inbox/messages/delta?"));
        assert_eq!(
            message_url("a b"),
            format!("{GRAPH}/v1.0/me/messages/a%20b")
        );
        crate::client::ensure_graph_url(&folders_url()).unwrap();
    }

    #[test]
    fn send_body_names_body_type_and_recipients() {
        let body = send_mail_body(&NewMail {
            subject: "Hi".into(),
            body: "<b>x</b>".into(),
            html: true,
            to: vec!["a@example.test".into()],
            cc: vec![],
            save_to_sent: true,
        });
        assert_eq!(body["message"]["body"]["contentType"], "html");
        assert_eq!(
            body["message"]["toRecipients"][0]["emailAddress"]["address"],
            "a@example.test"
        );
        assert_eq!(body["message"]["ccRecipients"], json!([]));
        assert_eq!(body["saveToSentItems"], true);
    }
}

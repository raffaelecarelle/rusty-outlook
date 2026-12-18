//! Outlook mail over the Outlook REST API (`outlook.office.com/api/v2.0`).
//!
//! Not Microsoft Graph: the Outlook web page's MSAL cache holds tokens for the audience
//! `https://outlook.office.com` (Mail.ReadWrite, Mail.Send, ...) and none for
//! `graph.microsoft.com`, which refuses `Mail.ReadWrite` for that client (checked 2026-12-16
//! with `teams-probe scopes` and `mail-folders`). Property names are PascalCase.
//!
//! Verified against a real mailbox: folder list, message page, message body, delta with
//! `Prefer: odata.track-changes`, `send`, `mark_read`. Not verified: the shape of a delta deletion.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use session::{Method, Request, Scope, Session};
use url::Url;

use crate::error::{Error, Result};

pub(crate) const RESOURCE: &str = "https://outlook.office.com";
pub(crate) const API: &str = "https://outlook.office.com/api/v2.0";
pub(crate) const READ_SCOPE: &str = "Mail.ReadWrite";
pub(crate) const CALENDAR_SCOPE: &str = "Calendars.ReadWrite";
pub(crate) const CONTACTS_SCOPE: &str = "Contacts.ReadWrite";
/// The people the owner works with and the directory (`/me/people`).
// ponytail: the scope is the documented one; no test account has shown that the borrowed token
// carries it, so the first search says what the server answers.
pub(crate) const PEOPLE_SCOPE: &str = "People.Read";
const SEND_SCOPE: &str = "Mail.Send";
/// Delta needs `track-changes`; the page size is `maxpagesize` (`$top` is ignored by delta).
const PREFER_DELTA: &str = "odata.track-changes, odata.maxpagesize=100";
const LIST_FIELDS: &str = "Id,Subject,BodyPreview,From,ToRecipients,ReceivedDateTime,IsRead,HasAttachments,Importance,ConversationId,ParentFolderId,Flag,IsDraft";
pub const MAIL_PAGE_SIZE: usize = 50;
/// Pages of a server search followed at most.
const SEARCH_PAGES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailFolder {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub unread_item_count: u32,
    #[serde(default)]
    pub total_item_count: u32,
    #[serde(default)]
    pub child_folder_count: u32,
    #[serde(default)]
    pub is_hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailAddress {
    pub name: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailRecipient {
    pub email_address: MailAddress,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailBody {
    /// `HTML` or `Text`.
    pub content_type: String,
    pub content: String,
}

/// Follow-up flag of a message: `NotFlagged`, `Flagged` or `Complete`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailFlag {
    #[serde(default)]
    pub flag_status: String,
}

/// A message as listed or opened. In a delta round a deleted message carries little more than
/// its id, so every other field is optional.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailMessage {
    #[serde(alias = "id")]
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
    pub flag: Option<MailFlag>,
    #[serde(default)]
    pub is_draft: Option<bool>,
    /// The names of the categories set on the message.
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub cc_recipients: Vec<MailRecipient>,
    #[serde(default)]
    pub bcc_recipients: Vec<MailRecipient>,
    #[serde(default)]
    pub body: Option<MailBody>,
    /// Delta deletion marker, Graph style. Unverified for the REST API, see the module note.
    #[serde(default, rename = "@removed")]
    pub removed: Option<Value>,
    /// Delta deletion marker, REST style (`"reason": "deleted"`). Unverified.
    #[serde(default, rename = "reason")]
    pub reason: Option<String>,
}

impl MailMessage {
    pub fn is_draft(&self) -> bool {
        self.is_draft == Some(true)
    }

    pub fn is_flagged(&self) -> bool {
        self.flag
            .as_ref()
            .is_some_and(|flag| flag.flag_status == "Flagged")
    }

    /// The id to look the message up by. A deleted item in a delta round carries it as an OData
    /// key, `Messages('<id>')` (checked live 2026-12-17), which names no cached row.
    pub fn bare_id(&self) -> &str {
        self.id
            .strip_prefix("Messages('")
            .and_then(|rest| rest.strip_suffix("')"))
            .unwrap_or(&self.id)
    }

    pub fn is_removed(&self) -> bool {
        self.removed.is_some() || self.reason.is_some()
    }
}

#[derive(Debug, Clone)]
pub struct MailPage<T> {
    pub items: Vec<T>,
    pub next_link: Option<String>,
    pub delta_link: Option<String>,
}

#[derive(Deserialize)]
struct RawPage<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    delta_link: Option<String>,
}

impl<T: DeserializeOwned> MailPage<T> {
    pub(crate) fn parse(body: Value) -> Result<Self> {
        let raw: RawPage<T> = serde_json::from_value(body)?;
        Ok(MailPage {
            items: raw.value,
            next_link: raw.next_link,
            delta_link: raw.delta_link,
        })
    }
}

/// An attachment as listed, without its content.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MailAttachment {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub size: u64,
    /// Shown inside the body (a picture in a signature), not as a file.
    #[serde(default)]
    pub is_inline: bool,
    /// `#Microsoft.OutlookServices.FileAttachment`, or an item or a reference attachment.
    #[serde(default, rename = "@odata.type")]
    pub kind: Option<String>,
}

impl MailAttachment {
    /// Only file attachments carry bytes that can be saved.
    pub fn is_file(&self) -> bool {
        self.kind
            .as_deref()
            .is_none_or(|kind| kind.ends_with(".FileAttachment"))
    }
}

/// A file to send with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachment {
    pub name: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Whether a new message answers or forwards another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadKind {
    Reply,
    Forward,
}

/// The message a new one continues. The server makes the draft, so the conversation and the
/// `In-Reply-To` and `References` headers are right, and a forward keeps the original's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub kind: ThreadKind,
    pub message_id: String,
}

/// A message to send. `html` picks the body type. With a `thread` it goes through a server-made
/// draft (always saved in Sent Items, so `save_to_sent` does not apply).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewMail {
    pub subject: String,
    pub body: String,
    pub html: bool,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub attachments: Vec<NewAttachment>,
    pub thread: Option<Thread>,
    /// A draft of the mailbox to update and send, instead of making a new message.
    pub draft_id: Option<String>,
    pub save_to_sent: bool,
}

pub(crate) fn encode(value: &str) -> String {
    crate::urls::segment(value)
}

pub(crate) fn folders_url() -> String {
    format!("{API}/me/mailfolders?$top=100")
}

pub(crate) fn child_folders_url(folder: &str) -> String {
    format!(
        "{API}/me/mailfolders/{}/childfolders?$top=100",
        encode(folder)
    )
}

/// The most folders one mailbox is read for: a guard against a server that never stops.
const MAX_FOLDERS: usize = 1000;

/// `top` and, under each folder that says it has children, what `children` gives for its id,
/// parents first, depth first. A folder seen twice is kept once, so a server that repeats one
/// cannot loop the walk.
async fn with_children<F, Fut>(top: Vec<MailFolder>, mut children: F) -> Result<Vec<MailFolder>>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<MailFolder>>>,
{
    let mut all = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack: Vec<MailFolder> = top.into_iter().rev().collect();
    while let Some(folder) = stack.pop() {
        if all.len() >= MAX_FOLDERS || !seen.insert(folder.id.clone()) {
            continue;
        }
        let (id, count) = (folder.id.clone(), folder.child_folder_count);
        all.push(folder);
        if count > 0 {
            stack.extend(children(id).await?.into_iter().rev());
        }
    }
    Ok(all)
}

pub(crate) fn messages_url(folder: &str, top: usize) -> String {
    format!(
        "{API}/me/mailfolders/{}/messages?$select={LIST_FIELDS}&$orderby=ReceivedDateTime%20desc&$top={}",
        encode(folder),
        top.clamp(1, MAIL_PAGE_SIZE)
    )
}

/// All folders at once. `$search` takes a quoted phrase and cannot be combined with `$orderby`.
pub(crate) fn search_url(query: &str) -> String {
    let words = query.replace('"', " ");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "{API}/me/messages?$search=%22{}%22&$select={LIST_FIELDS}&$top={MAIL_PAGE_SIZE}",
        encode(&words)
    )
}

pub(crate) fn delta_url(folder: &str) -> String {
    format!(
        "{API}/me/mailfolders/{}/messages?$select={LIST_FIELDS}",
        encode(folder)
    )
}

pub(crate) fn message_url(id: &str) -> String {
    format!("{API}/me/messages/{}", encode(id))
}

pub(crate) fn move_url(id: &str) -> String {
    format!("{}/move", message_url(id))
}

pub(crate) fn attachments_url(message: &str) -> String {
    format!(
        "{}/attachments?$select=Id,Name,ContentType,Size,IsInline",
        message_url(message)
    )
}

pub(crate) fn attachment_url(message: &str, attachment: &str) -> String {
    format!(
        "{}/attachments/{}",
        message_url(message),
        encode(attachment)
    )
}

pub(crate) fn drafts_url() -> String {
    format!("{API}/me/messages")
}

pub(crate) fn create_draft_url(message: &str, kind: ThreadKind) -> String {
    let action = match kind {
        ThreadKind::Reply => "createreply",
        ThreadKind::Forward => "createforward",
    };
    format!("{}/{action}", message_url(message))
}

pub(crate) fn send_draft_url(draft: &str) -> String {
    format!("{}/send", message_url(draft))
}

pub(crate) fn send_url() -> String {
    format!("{API}/me/sendmail")
}

/// Links in answers are followed only on the Outlook REST host, so a token never leaves it.
pub(crate) fn ensure_outlook_url(link: &str) -> Result<()> {
    let ok = Url::parse(link).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("outlook.office.com")
            && url.username().is_empty()
            && url.port().is_none()
            && url.path().starts_with("/api/")
    });
    if ok {
        Ok(())
    } else {
        Err(Error::ForeignNextLink)
    }
}

fn recipients(addresses: &[String]) -> Vec<Value> {
    addresses
        .iter()
        .map(|address| json!({ "EmailAddress": { "Address": address } }))
        .collect()
}

fn attachment_json(file: &NewAttachment) -> Value {
    json!({
        "@odata.type": "#Microsoft.OutlookServices.FileAttachment",
        "Name": file.name,
        "ContentType": file.content_type,
        "ContentBytes": STANDARD.encode(&file.bytes),
    })
}

/// The editable fields of a message, as `sendmail` takes them and as a draft is patched.
fn message_json(mail: &NewMail) -> Value {
    json!({
        "Subject": mail.subject,
        "Body": {
            "ContentType": if mail.html { "HTML" } else { "Text" },
            "Content": mail.body,
        },
        "ToRecipients": recipients(&mail.to),
        "CcRecipients": recipients(&mail.cc),
        "BccRecipients": recipients(&mail.bcc),
    })
}

pub fn send_mail_body(mail: &NewMail) -> Value {
    let mut message = message_json(mail);
    message["Attachments"] = mail.attachments.iter().map(attachment_json).collect();
    json!({ "Message": message, "SaveToSentItems": mail.save_to_sent })
}

/// What to patch into the draft the server made for a reply or forward. Attachments are
/// posted one by one; the draft keeps the ones the server put there.
pub fn draft_patch_body(mail: &NewMail) -> Value {
    message_json(mail)
}

/// Outlook mail for one signed-in Outlook web session (`SessionConfig::for_outlook`).
pub struct OutlookMail {
    pub(crate) session: Session,
}

impl OutlookMail {
    pub fn new(session: Session) -> Self {
        OutlookMail { session }
    }

    async fn get_page<T: DeserializeOwned>(
        &self,
        url: &str,
        prefer: Option<&str>,
    ) -> Result<MailPage<T>> {
        self.get_page_with(url, prefer, READ_SCOPE).await
    }

    /// A page of any Outlook REST collection, read with a token that carries `scope`.
    pub(crate) async fn get_page_with<T: DeserializeOwned>(
        &self,
        url: &str,
        prefer: Option<&str>,
        scope: &'static str,
    ) -> Result<MailPage<T>> {
        ensure_outlook_url(url)?;
        let mut request = Request::get(url.to_owned());
        if let Some(prefer) = prefer {
            request
                .headers
                .push(("Prefer".to_owned(), prefer.to_owned()));
        }
        let answer = self
            .session
            .send(request, &Scope::new(RESOURCE, scope))
            .await?;
        MailPage::parse(answer.body)
    }

    /// The mailbox's own address.
    pub async fn my_address(&self) -> Result<String> {
        let answer = self
            .session
            .request(
                Method::Get,
                &format!("{API}/me"),
                &Scope::new(RESOURCE, READ_SCOPE),
                None,
            )
            .await?;
        answer.body["EmailAddress"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Decode("no EmailAddress in /me".into()))
    }

    /// Id of the Inbox, which has no marker in the folder list.
    pub async fn inbox_id(&self) -> Result<String> {
        let answer = self
            .session
            .request(
                Method::Get,
                &format!("{API}/me/mailfolders/inbox?$select=Id"),
                &Scope::new(RESOURCE, READ_SCOPE),
                None,
            )
            .await?;
        answer.body["Id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Decode("no Id for the inbox".into()))
    }

    /// Every folder of the mailbox, the subfolders too (the server lists only the top ones
    /// at `/me/mailfolders`): parents first, each followed by what is under it.
    pub async fn folders(&self) -> Result<Vec<MailFolder>> {
        let top = self.folder_pages(&folders_url()).await?;
        with_children(top, |id| async move {
            self.folder_pages(&child_folders_url(&id)).await
        })
        .await
    }

    async fn folder_pages(&self, url: &str) -> Result<Vec<MailFolder>> {
        let mut page: MailPage<MailFolder> = self.get_page(url, None).await?;
        let mut items = std::mem::take(&mut page.items);
        while let Some(link) = page.next_link.take() {
            page = self.get_page(&link, None).await?;
            items.append(&mut page.items);
        }
        Ok(items)
    }

    /// Newest first. `folder` is an id or a well-known name (`inbox`, `sentitems`, ...).
    pub async fn messages(&self, folder: &str, top: usize) -> Result<MailPage<MailMessage>> {
        self.get_page(&messages_url(folder, top), None).await
    }

    /// Messages of every folder that match `query` on the server (subject, body, people…): the
    /// first `SEARCH_PAGES` pages of 50, following `next_link`.
    // ponytail: 250 hits at most; a search that wide wants a narrower query.
    pub async fn search(&self, query: &str) -> Result<Vec<MailMessage>> {
        let mut hits = Vec::new();
        let mut link = search_url(query);
        for _ in 0..SEARCH_PAGES {
            let page = self.get_page(&link, None).await?;
            hits.extend(page.items);
            match page.next_link {
                Some(next) => link = next,
                None => break,
            }
        }
        Ok(hits)
    }

    pub async fn messages_at(&self, next_link: &str) -> Result<MailPage<MailMessage>> {
        self.get_page(next_link, None).await
    }

    /// First delta round of a folder. The REST API pages oddly (checked live): the first page
    /// carries a `delta_link` that is really the continuation, later pages carry `next_link`,
    /// and the round is over only at a page with no items, whose `delta_link` is the one to keep.
    /// `mail-sync` implements that loop.
    pub async fn delta(&self, folder: &str) -> Result<MailPage<MailMessage>> {
        self.delta_at(&delta_url(folder)).await
    }

    pub async fn delta_at(&self, link: &str) -> Result<MailPage<MailMessage>> {
        self.get_page(link, Some(PREFER_DELTA)).await
    }

    /// Like [`Self::delta_at`] but the items stay raw JSON, to look at their real shape.
    pub async fn delta_values(&self, link: &str) -> Result<MailPage<Value>> {
        self.get_page(link, Some(PREFER_DELTA)).await
    }

    /// The message with its body.
    pub async fn message(&self, id: &str) -> Result<MailMessage> {
        let url = message_url(id);
        ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(Method::Get, &url, &Scope::new(RESOURCE, READ_SCOPE), None)
            .await?;
        Ok(serde_json::from_value(answer.body)?)
    }

    /// The `InternetMessageId` of a message and its internet headers (name, value), where the
    /// thread headers (`In-Reply-To`, `References`) show.
    pub async fn headers(&self, id: &str) -> Result<(Option<String>, Vec<(String, String)>)> {
        let url = format!(
            "{}?$select=InternetMessageId,InternetMessageHeaders",
            message_url(id)
        );
        ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(Method::Get, &url, &Scope::new(RESOURCE, READ_SCOPE), None)
            .await?;
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let headers = answer.body["InternetMessageHeaders"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|header| Some((text(&header["Name"])?, text(&header["Value"])?)))
            .collect();
        Ok((text(&answer.body["InternetMessageId"]), headers))
    }

    /// The attachments of a message, without their bytes.
    pub async fn attachments(&self, message: &str) -> Result<Vec<MailAttachment>> {
        let mut page: MailPage<MailAttachment> =
            self.get_page(&attachments_url(message), None).await?;
        let mut items = std::mem::take(&mut page.items);
        while let Some(link) = page.next_link.take() {
            page = self.get_page(&link, None).await?;
            items.append(&mut page.items);
        }
        Ok(items)
    }

    /// The bytes of a file attachment. The REST API sends them as base64 inside the JSON, so
    /// the whole file is in memory twice or more: callers cap the size first.
    pub async fn attachment_bytes(&self, message: &str, attachment: &str) -> Result<Vec<u8>> {
        Ok(self.attachment_file(message, attachment).await?.1)
    }

    /// A file attachment's `ContentId` (what a `cid:` picture in the HTML body points at; the
    /// list does not carry it) and its bytes.
    pub async fn attachment_file(
        &self,
        message: &str,
        attachment: &str,
    ) -> Result<(Option<String>, Vec<u8>)> {
        let url = attachment_url(message, attachment);
        ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(Method::Get, &url, &Scope::new(RESOURCE, READ_SCOPE), None)
            .await?;
        let text = answer.body["ContentBytes"]
            .as_str()
            .ok_or_else(|| Error::Decode("the attachment has no ContentBytes".into()))?;
        let bytes = STANDARD
            .decode(text)
            .map_err(|error| Error::Decode(format!("attachment is not base64: {error}")))?;
        let id = answer.body["ContentId"].as_str().map(str::to_owned);
        Ok((id, bytes))
    }

    /// Moves a message to a folder given by id or well-known name (`DeletedItems`, `Archive`).
    /// The moved message gets a new id (returned when the server says it); the delta round of the
    /// target folder brings it in.
    pub async fn move_to(&self, id: &str, destination: &str) -> Result<Option<String>> {
        let url = move_url(id);
        ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(
                Method::Post,
                &url,
                &Scope::new(RESOURCE, READ_SCOPE),
                Some(json!({ "DestinationId": destination })),
            )
            .await?;
        Ok(answer.body["Id"].as_str().map(str::to_owned))
    }

    pub async fn mark_read(&self, id: &str, read: bool) -> Result<()> {
        self.session
            .request(
                Method::Patch,
                &message_url(id),
                &Scope::new(RESOURCE, READ_SCOPE),
                Some(json!({ "IsRead": read })),
            )
            .await?;
        Ok(())
    }

    /// Reply or forward: the server makes the draft of the original message, then the draft takes
    /// the text, recipients and files of `mail` and is sent. A failure after the draft exists
    /// deletes it, so nothing is left in Drafts.
    async fn send_in_thread(&self, mail: &NewMail, thread: &Thread) -> Result<()> {
        let url = create_draft_url(&thread.message_id, thread.kind);
        ensure_outlook_url(&url)?;
        let read = Scope::new(RESOURCE, READ_SCOPE);
        let draft = self
            .session
            .request(Method::Post, &url, &read, Some(json!({})))
            .await?;
        let id = draft.body["Id"]
            .as_str()
            .ok_or_else(|| Error::Decode("no Id for the draft".into()))?
            .to_owned();
        let outcome = self.send_draft(mail, &id).await;
        if outcome.is_err() {
            let _ = self
                .session
                .request(Method::Delete, &message_url(&id), &read, None)
                .await;
        }
        outcome
    }

    /// The draft takes the text, recipients and new files of `mail`, then goes out. A failure
    /// leaves the draft as it is.
    async fn send_draft(&self, mail: &NewMail, id: &str) -> Result<()> {
        let read = Scope::new(RESOURCE, READ_SCOPE);
        self.session
            .request(
                Method::Patch,
                &message_url(id),
                &read,
                Some(draft_patch_body(mail)),
            )
            .await?;
        for file in &mail.attachments {
            self.session
                .request(
                    Method::Post,
                    &format!("{}/attachments", message_url(id)),
                    &read,
                    Some(attachment_json(file)),
                )
                .await?;
        }
        self.session
            .request(
                Method::Post,
                &send_draft_url(id),
                &Scope::new(RESOURCE, SEND_SCOPE),
                Some(json!({})),
            )
            .await?;
        Ok(())
    }

    /// Saves `mail` as a draft: a new one, or the one named by `draft_id`, whose text and
    /// recipients are replaced. Returns the draft's id.
    // ponytail: the files of `mail` go with a new draft only; an existing draft keeps the ones it
    // has and takes no more until it is sent.
    pub async fn save_draft(&self, mail: &NewMail) -> Result<String> {
        let read = Scope::new(RESOURCE, READ_SCOPE);
        if let Some(id) = &mail.draft_id {
            self.session
                .request(
                    Method::Patch,
                    &message_url(id),
                    &read,
                    Some(draft_patch_body(mail)),
                )
                .await?;
            return Ok(id.clone());
        }
        let mut message = message_json(mail);
        message["Attachments"] = mail.attachments.iter().map(attachment_json).collect();
        let answer = self
            .session
            .request(Method::Post, &drafts_url(), &read, Some(message))
            .await?;
        answer.body["Id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Decode("no Id for the new draft".into()))
    }

    /// Flags a message for follow-up, or clears the flag.
    pub async fn set_flag(&self, id: &str, flagged: bool) -> Result<()> {
        let status = if flagged { "Flagged" } else { "NotFlagged" };
        self.session
            .request(
                Method::Patch,
                &message_url(id),
                &Scope::new(RESOURCE, READ_SCOPE),
                Some(json!({ "Flag": { "FlagStatus": status } })),
            )
            .await?;
        Ok(())
    }

    /// Verified: the mail arrives (`SaveToSentItems` false keeps it out of Sent Items).
    pub async fn send(&self, mail: &NewMail) -> Result<()> {
        if let Some(id) = &mail.draft_id {
            return self.send_draft(mail, id).await;
        }
        if let Some(thread) = &mail.thread {
            return self.send_in_thread(mail, thread).await;
        }
        self.session
            .request(
                Method::Post,
                &send_url(),
                &Scope::new(RESOURCE, SEND_SCOPE),
                Some(send_mail_body(mail)),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic data in the shape the real API returned (keys checked with teams-probe).
    #[test]
    fn parses_a_folder_listing() {
        let page: MailPage<MailFolder> = MailPage::parse(json!({"value": [
            {"@odata.id": "x", "Id": "f1", "DisplayName": "Inbox", "ParentFolderId": "root",
             "UnreadItemCount": 3, "TotalItemCount": 12, "ChildFolderCount": 1,
             "IsHidden": false, "SizeInBytes": 100},
            {"Id": "f2", "DisplayName": "Archive"}
        ]}))
        .unwrap();
        assert_eq!(page.items[0].unread_item_count, 3);
        assert_eq!(page.items[1].total_item_count, 0);
        assert_eq!(page.items[1].parent_folder_id, None);
    }

    #[test]
    fn parses_messages_and_a_removed_item() {
        let page: MailPage<MailMessage> = MailPage::parse(json!({
            "value": [
                {"@odata.etag": "W/\"a\"", "Id": "m1", "Subject": "Hello", "BodyPreview": "Hi",
                 "From": {"EmailAddress": {"Name": "Ann", "Address": "ann@example.test"}},
                 "ToRecipients": [{"EmailAddress": {"Address": "me@example.test"}}],
                 "ReceivedDateTime": "2026-12-16T09:30:00Z", "IsRead": false,
                 "HasAttachments": true, "Importance": "Normal",
                 "Flag": {"FlagStatus": "Flagged"},
                 "Body": {"ContentType": "HTML", "Content": "<p>Hi</p>"}},
                {"@odata.context": "x", "id": "Messages('m2')", "reason": "deleted"}
            ],
            "@odata.nextLink": "https://outlook.office.com/api/v2.0/me/x?$skip=50"
        }))
        .unwrap();
        let first = &page.items[0];
        assert_eq!(
            first.from.as_ref().unwrap().email_address.name.as_deref(),
            Some("Ann")
        );
        assert_eq!(first.is_read, Some(false));
        assert_eq!(first.body.as_ref().unwrap().content_type, "HTML");
        assert!(first.is_flagged() && !page.items[1].is_flagged());
        assert!(!first.is_draft());
        assert!(!first.is_removed());
        assert!(page.items[1].is_removed());
        // The real shape of a deleted item: the id is an OData key.
        assert_eq!(
            (page.items[0].bare_id(), page.items[1].bare_id()),
            ("m1", "m2")
        );
        assert!(page.next_link.is_some() && page.delta_link.is_none());
    }

    #[test]
    fn urls_encode_ids_and_clamp_the_page_size() {
        assert!(messages_url("inbox", 500).ends_with("&$top=50"));
        assert!(messages_url("inbox", 0).ends_with("&$top=1"));
        assert!(messages_url("AAMk/=x", 10).contains("/mailfolders/AAMk%2F%3Dx/messages?"));
        assert!(delta_url("inbox").contains("/mailfolders/inbox/messages?"));
        assert_eq!(message_url("a b"), format!("{API}/me/messages/a%20b"));
        assert_eq!(move_url("a b"), format!("{API}/me/messages/a%20b/move"));
        ensure_outlook_url(&folders_url()).unwrap();
    }

    fn folder(id: &str, children: u32) -> MailFolder {
        serde_json::from_value(serde_json::json!({
            "Id": id, "DisplayName": id, "ChildFolderCount": children
        }))
        .unwrap()
    }

    #[test]
    fn child_folders_have_their_own_url() {
        assert_eq!(
            child_folders_url("A b"),
            format!("{API}/me/mailfolders/A%20b/childfolders?$top=100")
        );
        ensure_outlook_url(&child_folders_url("x")).unwrap();
    }

    #[tokio::test]
    async fn the_folder_tree_comes_out_parents_first_and_only_children_are_asked_for() {
        let asked = std::cell::RefCell::new(Vec::new());
        let children = |id: String| {
            asked.borrow_mut().push(id.clone());
            let answer = match id.as_str() {
                "A" => vec![folder("A1", 0), folder("A2", 1)],
                "A2" => vec![folder("A2a", 0)],
                _ => vec![],
            };
            std::future::ready(Ok(answer))
        };
        let top = vec![folder("A", 2), folder("B", 0)];
        let all = with_children(top, children).await.unwrap();
        let ids: Vec<&str> = all.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["A", "A1", "A2", "A2a", "B"]);
        // B has no children: the server is not asked.
        assert_eq!(asked.into_inner(), ["A", "A2"]);
    }

    #[tokio::test]
    async fn a_server_that_repeats_a_folder_does_not_loop_the_walk() {
        let children = |_: String| std::future::ready(Ok(vec![folder("A", 1)]));
        let all = with_children(vec![folder("A", 1)], children).await.unwrap();
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn links_must_stay_on_the_outlook_rest_host() {
        for link in [
            "https://outlook.office.com/api/v2.0/me/messages?$skip=50",
            "https://outlook.office.com/api/beta/me/messages",
        ] {
            assert!(ensure_outlook_url(link).is_ok(), "{link}");
        }
        for link in [
            "https://outlook.office.com.evil.example/api/v2.0/me",
            "https://evil.example/api/v2.0/me",
            "http://outlook.office.com/api/v2.0/me",
            "https://user@outlook.office.com/api/v2.0/me",
            "https://outlook.office.com/owa/x",
            "https://graph.microsoft.com/v1.0/me",
        ] {
            assert!(ensure_outlook_url(link).is_err(), "{link}");
        }
    }

    #[test]
    fn send_body_names_body_type_and_recipients() {
        let body = send_mail_body(&NewMail {
            subject: "Hi".into(),
            body: "<b>x</b>".into(),
            html: true,
            to: vec!["a@example.test".into()],
            cc: vec!["c@example.test".into()],
            bcc: vec!["b@example.test".into()],
            attachments: vec![NewAttachment {
                name: "a.txt".into(),
                content_type: "text/plain".into(),
                bytes: b"hi".to_vec(),
            }],
            thread: None,
            draft_id: None,
            save_to_sent: true,
        });
        assert_eq!(body["Message"]["Body"]["ContentType"], "HTML");
        assert_eq!(
            body["Message"]["ToRecipients"][0]["EmailAddress"]["Address"],
            "a@example.test"
        );
        assert_eq!(
            body["Message"]["CcRecipients"][0]["EmailAddress"]["Address"],
            "c@example.test"
        );
        assert_eq!(
            body["Message"]["BccRecipients"][0]["EmailAddress"]["Address"],
            "b@example.test"
        );
        let file = &body["Message"]["Attachments"][0];
        assert_eq!(
            file["@odata.type"],
            "#Microsoft.OutlookServices.FileAttachment"
        );
        assert_eq!(
            (file["Name"].as_str(), file["ContentBytes"].as_str()),
            (Some("a.txt"), Some("aGk="))
        );
        assert_eq!(body["SaveToSentItems"], true);
    }

    #[test]
    fn attachments_parse_and_only_files_can_be_saved() {
        let page: MailPage<MailAttachment> = MailPage::parse(json!({"value": [
            {"@odata.type": "#Microsoft.OutlookServices.FileAttachment", "Id": "a1",
             "Name": "plan.pdf", "ContentType": "application/pdf", "Size": 2048, "IsInline": false},
            {"@odata.type": "#Microsoft.OutlookServices.ItemAttachment", "Id": "a2",
             "Name": "Forwarded mail", "Size": 10, "IsInline": false},
            {"Id": "a3", "Name": "logo.png", "IsInline": true}
        ]}))
        .unwrap();
        let files: Vec<_> = page.items.iter().map(MailAttachment::is_file).collect();
        assert_eq!(files, [true, false, true]);
        assert_eq!((page.items[0].size, page.items[2].is_inline), (2048, true));
        assert_eq!(
            attachment_url("m/1", "a=="),
            format!(
                "{API}/me/messages/{}/attachments/{}",
                encode("m/1"),
                encode("a==")
            )
        );
    }

    #[test]
    fn a_thread_goes_through_a_draft_of_the_original() {
        assert_eq!(
            create_draft_url("m/1", ThreadKind::Reply),
            format!("{API}/me/messages/{}/createreply", encode("m/1"))
        );
        assert!(create_draft_url("m1", ThreadKind::Forward).ends_with("/m1/createforward"));
        assert!(send_draft_url("d1").ends_with("/messages/d1/send"));
        let patch = draft_patch_body(&NewMail {
            subject: "Re: Hi".into(),
            body: "text".into(),
            to: vec!["a@example.test".into()],
            bcc: vec!["b@example.test".into()],
            attachments: vec![NewAttachment {
                name: "a.txt".into(),
                content_type: "text/plain".into(),
                bytes: vec![],
            }],
            ..Default::default()
        });
        assert_eq!(patch["Subject"], "Re: Hi");
        assert_eq!(patch["Body"]["ContentType"], "Text");
        assert_eq!(
            patch["ToRecipients"][0]["EmailAddress"]["Address"],
            "a@example.test"
        );
        assert_eq!(
            patch["BccRecipients"][0]["EmailAddress"]["Address"],
            "b@example.test"
        );
        // Files are posted to the draft one by one, not patched in.
        assert!(patch.get("Attachments").is_none());
    }

    #[test]
    fn a_search_is_one_quoted_phrase_in_every_folder() {
        let url = search_url("  hello \"big\"   world ");
        assert!(url.starts_with(&format!(
            "{API}/me/messages?$search=%22hello%20big%20world%22&"
        )));
        assert!(url.ends_with("&$top=50"));
        assert!(!url.contains("mailfolders"));
    }
}

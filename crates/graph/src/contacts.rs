//! The contacts of the mailbox owner: read, create, change and delete.

use serde::Deserialize;
use serde_json::json;
use session::Method;

use crate::error::Result;
use crate::mail::{API, CONTACTS_SCOPE, OutlookMail, PEOPLE_SCOPE, encode};

/// Pages of 100 contacts read at most; a bigger address book shows its first part.
const PAGES: usize = 30;

/// One contact as the People tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Contact {
    pub id: String,
    /// The display name, else the first address, else the company.
    pub name: String,
    pub company: String,
    pub job_title: String,
    pub emails: Vec<String>,
    /// Label and number: work, mobile, home.
    pub phones: Vec<(&'static str, String)>,
}

/// What the contact form writes. Every list is the whole list: a change replaces it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewContact {
    pub name: String,
    pub company: String,
    pub job_title: String,
    pub emails: Vec<String>,
    pub work_phones: Vec<String>,
    pub mobile_phone: String,
    pub home_phones: Vec<String>,
}

impl NewContact {
    /// The contact as it shows once saved, with the id the server gave it.
    pub fn into_contact(self, id: String) -> Contact {
        let mut phones: Vec<(&'static str, String)> = Vec::new();
        phones.extend(self.work_phones.into_iter().map(|n| ("Work", n)));
        if !self.mobile_phone.is_empty() {
            phones.push(("Mobile", self.mobile_phone));
        }
        phones.extend(self.home_phones.into_iter().map(|n| ("Home", n)));
        Contact {
            id,
            name: self.name,
            company: self.company,
            job_title: self.job_title,
            emails: self.emails,
            phones,
        }
    }
}

/// The body of a create or a change. `DisplayName` is always there: the server may replace one it
/// computed from other fields. An empty field is sent empty, so that a change can clear it.
pub(crate) fn contact_body(contact: &NewContact) -> serde_json::Value {
    json!({
        "DisplayName": contact.name,
        "CompanyName": contact.company,
        "JobTitle": contact.job_title,
        "EmailAddresses": contact
            .emails
            .iter()
            .map(|address| json!({ "Address": address, "Name": address }))
            .collect::<Vec<_>>(),
        "BusinessPhones": contact.work_phones,
        "HomePhones": contact.home_phones,
        "MobilePhone1": contact.mobile_phone,
    })
}

/// One entry of `/me/people`: someone the owner works with, from the contacts or the directory.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPerson {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    company_name: Option<String>,
    #[serde(default)]
    job_title: Option<String>,
    #[serde(default)]
    scored_email_addresses: Vec<RawScoredEmail>,
    #[serde(default)]
    phones: Vec<RawPhone>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawScoredEmail {
    #[serde(default)]
    address: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPhone {
    /// `Business`, `Mobile`, `Home`, …
    #[serde(default, rename = "Type")]
    kind: Option<String>,
    #[serde(default)]
    number: Option<String>,
}

impl Contact {
    fn from_person(raw: RawPerson) -> Contact {
        let emails: Vec<String> = raw
            .scored_email_addresses
            .into_iter()
            .filter_map(|email| email.address)
            .map(|address| address.trim().to_owned())
            .filter(|address| !address.is_empty())
            .collect();
        let text = |value: Option<String>| value.map(|v| v.trim().to_owned()).unwrap_or_default();
        let name = text(raw.display_name);
        Contact {
            // Prefixed, so that an entry of the directory never takes the id of a contact.
            id: format!("people-{}", raw.id),
            name: if name.is_empty() {
                emails.first().cloned().unwrap_or_default()
            } else {
                name
            },
            company: text(raw.company_name),
            job_title: text(raw.job_title),
            emails,
            phones: raw
                .phones
                .into_iter()
                .filter_map(|phone| {
                    let number = phone.number?.trim().to_owned();
                    let label = match phone.kind.as_deref() {
                        Some("Mobile") => "Mobile",
                        Some("Home") => "Home",
                        _ => "Work",
                    };
                    (!number.is_empty()).then_some((label, number))
                })
                .collect(),
        }
    }
}

/// The people that match `query`, the most relevant first.
pub(crate) fn people_url(query: &str) -> String {
    format!(
        "{API}/me/people?$search={}&$top=25&$select=Id,DisplayName,CompanyName,JobTitle,ScoredEmailAddresses,Phones",
        encode(&format!("\"{}\"", query.replace('"', " ")))
    )
}

pub(crate) fn contact_url(id: &str) -> String {
    format!("{API}/me/contacts/{}", encode(id))
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawContact {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    company_name: Option<String>,
    #[serde(default)]
    job_title: Option<String>,
    #[serde(default)]
    email_addresses: Vec<RawEmail>,
    #[serde(default)]
    business_phones: Vec<String>,
    #[serde(default)]
    home_phones: Vec<String>,
    #[serde(default)]
    mobile_phone1: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEmail {
    #[serde(default)]
    address: Option<String>,
}

impl Contact {
    fn from_raw(raw: RawContact) -> Contact {
        let text = |value: Option<String>| value.map(|v| v.trim().to_owned()).unwrap_or_default();
        let emails: Vec<String> = raw
            .email_addresses
            .into_iter()
            .filter_map(|email| email.address)
            .map(|address| address.trim().to_owned())
            .filter(|address| !address.is_empty())
            .collect();
        let company = text(raw.company_name);
        let name = text(raw.display_name);
        let name = if !name.is_empty() {
            name
        } else if let Some(first) = emails.first() {
            first.clone()
        } else {
            company.clone()
        };
        let mut phones = Vec::new();
        let mut phone = |label: &'static str, number: &str| {
            let number = number.trim();
            if !number.is_empty() {
                phones.push((label, number.to_owned()));
            }
        };
        raw.business_phones.iter().for_each(|n| phone("Work", n));
        phone("Mobile", raw.mobile_phone1.as_deref().unwrap_or_default());
        raw.home_phones.iter().for_each(|n| phone("Home", n));
        Contact {
            id: raw.id,
            name,
            company,
            job_title: text(raw.job_title),
            emails,
            phones,
        }
    }
}

pub(crate) fn contacts_url() -> String {
    format!(
        "{API}/me/contacts?$top=100&$orderby=DisplayName&$select=Id,DisplayName,CompanyName,JobTitle,EmailAddresses,BusinessPhones,HomePhones,MobilePhone1"
    )
}

impl OutlookMail {
    /// Creates a contact and returns its id.
    pub async fn create_contact(&self, contact: &NewContact) -> Result<String> {
        let url = format!("{API}/me/contacts");
        crate::mail::ensure_outlook_url(&url)?;
        let answer = self
            .session
            .request(
                Method::Post,
                &url,
                &session::Scope::new("https://outlook.office.com", CONTACTS_SCOPE),
                Some(contact_body(contact)),
            )
            .await?;
        answer.body["Id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| crate::error::Error::Decode("the new contact has no Id".into()))
    }

    /// Changes a contact: the fields of `contact` replace those it had.
    pub async fn update_contact(&self, id: &str, contact: &NewContact) -> Result<()> {
        let url = contact_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Patch,
                &url,
                &session::Scope::new("https://outlook.office.com", CONTACTS_SCOPE),
                Some(contact_body(contact)),
            )
            .await?;
        Ok(())
    }

    /// Deletes a contact.
    pub async fn delete_contact(&self, id: &str) -> Result<()> {
        let url = contact_url(id);
        crate::mail::ensure_outlook_url(&url)?;
        self.session
            .request(
                Method::Delete,
                &url,
                &session::Scope::new("https://outlook.office.com", CONTACTS_SCOPE),
                None,
            )
            .await?;
        Ok(())
    }

    /// The people that match `query` among those the owner works with and the directory of the
    /// organization (`/me/people`), the most relevant first. Entries have `people-` ids.
    pub async fn search_people(&self, query: &str) -> Result<Vec<Contact>> {
        let page = self
            .get_page_with::<RawPerson>(&people_url(query), None, PEOPLE_SCOPE)
            .await?;
        Ok(page
            .items
            .into_iter()
            .map(Contact::from_person)
            .filter(|person| !person.name.is_empty())
            .collect())
    }

    /// The owner's contacts by name, and whether the book was longer than what was read.
    pub async fn contacts(&self) -> Result<(Vec<Contact>, bool)> {
        let mut contacts = Vec::new();
        let mut link = contacts_url();
        for _ in 0..PAGES {
            let page = self
                .get_page_with::<RawContact>(&link, None, CONTACTS_SCOPE)
                .await?;
            contacts.extend(page.items.into_iter().map(Contact::from_raw));
            match page.next_link {
                Some(next) => link = next,
                None => return Ok((contacts, false)),
            }
        }
        Ok((contacts, true))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::mail::MailPage;

    #[test]
    fn a_contact_falls_back_to_its_address_then_its_company_and_drops_empty_fields() {
        let page = MailPage::<RawContact>::parse(json!({"value": [
            {"Id": "1", "DisplayName": " Ann Example ", "CompanyName": "Example Ltd",
             "JobTitle": "Buyer", "BusinessPhones": ["+39 02 000", " "], "MobilePhone1": "+39 333 000",
             "HomePhones": [], "EmailAddresses": [{"Name": "Ann", "Address": "ann@example.test"}, {"Address": ""}]},
            {"Id": "2", "DisplayName": "", "EmailAddresses": [{"Address": "bob@example.test"}]},
            {"Id": "3", "CompanyName": "Only Co"},
        ]}))
        .unwrap();
        let list: Vec<Contact> = page.items.into_iter().map(Contact::from_raw).collect();
        assert_eq!(list[0].name, "Ann Example");
        assert_eq!(list[0].emails, ["ann@example.test"]);
        assert_eq!(
            list[0].phones,
            [
                ("Work", "+39 02 000".to_owned()),
                ("Mobile", "+39 333 000".to_owned())
            ]
        );
        assert_eq!(
            (list[0].company.as_str(), list[0].job_title.as_str()),
            ("Example Ltd", "Buyer")
        );
        assert_eq!(list[1].name, "bob@example.test");
        assert_eq!(list[2].name, "Only Co");
        assert!(list[2].emails.is_empty() && list[2].phones.is_empty());
    }

    #[test]
    fn a_contact_goes_out_whole_and_comes_back_as_the_one_the_list_shows() {
        let new = NewContact {
            name: "Ann Example".into(),
            company: "Example Ltd".into(),
            job_title: String::new(),
            emails: vec!["ann@example.test".into()],
            work_phones: vec!["+39 02 000".into()],
            mobile_phone: "+39 333 000".into(),
            home_phones: Vec::new(),
        };
        let body = contact_body(&new);
        assert_eq!(body["DisplayName"], "Ann Example");
        // An empty field goes empty, so that a change clears it.
        assert_eq!(body["JobTitle"], "");
        assert_eq!(body["HomePhones"], json!([]));
        assert_eq!(
            body["EmailAddresses"],
            json!([{"Address": "ann@example.test", "Name": "ann@example.test"}])
        );
        assert_eq!(body["BusinessPhones"], json!(["+39 02 000"]));
        let shown = new.into_contact("c1".into());
        assert_eq!(shown.id, "c1");
        assert_eq!(
            shown.phones,
            [
                ("Work", "+39 02 000".to_owned()),
                ("Mobile", "+39 333 000".to_owned())
            ]
        );
        let url = contact_url("a/b=");
        assert!(crate::mail::ensure_outlook_url(&url).is_ok(), "{url}");
        assert!(url.starts_with("https://outlook.office.com/api/v2.0/me/contacts/"));
        assert!(!url["https://outlook.office.com/api/v2.0/me/contacts/".len()..].contains('/'));
    }

    #[test]
    fn a_person_of_the_directory_has_a_prefixed_id_and_typed_phones() {
        let page = MailPage::<RawPerson>::parse(json!({"value": [
            {"Id": "p1", "DisplayName": " Ann Example ", "CompanyName": "Example Ltd",
             "JobTitle": "Buyer",
             "ScoredEmailAddresses": [{"Address": "ann@example.test", "RelevanceScore": 9}, {"Address": " "}],
             "Phones": [{"Type": "Mobile", "Number": "+39 333"}, {"Type": "Business", "Number": "+39 02"},
                        {"Type": "Home", "Number": ""}]},
            {"Id": "p2", "ScoredEmailAddresses": [{"Address": "bob@example.test"}]},
        ]}))
        .unwrap();
        let list: Vec<Contact> = page.items.into_iter().map(Contact::from_person).collect();
        assert_eq!(list[0].id, "people-p1");
        assert_eq!(list[0].emails, ["ann@example.test"]);
        assert_eq!(
            list[0].phones,
            [
                ("Mobile", "+39 333".to_owned()),
                ("Work", "+39 02".to_owned())
            ]
        );
        assert_eq!(list[1].name, "bob@example.test");
        let url = people_url("ann \"x\"");
        assert!(crate::mail::ensure_outlook_url(&url).is_ok(), "{url}");
        assert!(url.contains("$search=%22ann%20%20x%20%22"), "{url}");
    }

    #[test]
    fn the_contacts_url_is_an_outlook_url_that_asks_for_names_in_order() {
        let url = contacts_url();
        assert!(crate::mail::ensure_outlook_url(&url).is_ok(), "{url}");
        assert!(url.starts_with("https://outlook.office.com/api/v2.0/me/contacts?"));
        assert!(url.contains("$orderby=DisplayName"));
    }
}

//! Mail folders of the owner's own (create, rename, delete) and the categories of a message.
//!
//! Unverified against a server: the shapes below are the documented ones of the REST API v2.0.

use serde_json::{Value, json};
use session::{Method, Scope};

use crate::error::Result;
use crate::mail::{API, OutlookMail, READ_SCOPE, RESOURCE, encode, ensure_outlook_url};

pub(crate) fn folder_url(id: &str) -> String {
    format!("{API}/me/mailfolders/{}", encode(id))
}

pub(crate) fn master_categories_url() -> String {
    format!("{API}/me/MasterCategories?$top=100")
}

/// The body that sets the categories of a message (the whole list, as the server replaces it).
pub(crate) fn categories_body(categories: &[String]) -> Value {
    json!({ "Categories": categories })
}

impl OutlookMail {
    async fn write(&self, method: Method, url: &str, body: Option<Value>) -> Result<Value> {
        ensure_outlook_url(url)?;
        Ok(self
            .session
            .request(method, url, &Scope::new(RESOURCE, READ_SCOPE), body)
            .await?
            .body)
    }

    /// Creates a folder under the root of the mailbox, or inside `parent`; returns its id.
    pub async fn create_folder(&self, name: &str, parent: Option<&str>) -> Result<String> {
        let url = match parent {
            Some(parent) => format!("{}/childfolders", folder_url(parent)),
            None => format!("{API}/me/mailfolders"),
        };
        let answer = self
            .write(Method::Post, &url, Some(json!({ "DisplayName": name })))
            .await?;
        Ok(answer["Id"].as_str().unwrap_or_default().to_owned())
    }

    /// Gives a folder a new name. The server refuses it for the folders it made itself.
    pub async fn rename_folder(&self, id: &str, name: &str) -> Result<()> {
        self.write(
            Method::Patch,
            &folder_url(id),
            Some(json!({ "DisplayName": name })),
        )
        .await?;
        Ok(())
    }

    /// Deletes a folder with what is in it (the server moves it to Deleted Items).
    pub async fn delete_folder(&self, id: &str) -> Result<()> {
        self.write(Method::Delete, &folder_url(id), None).await?;
        Ok(())
    }

    /// The names of the categories the owner has set up.
    pub async fn master_categories(&self) -> Result<Vec<String>> {
        let page = self
            .get_page_with::<Value>(&master_categories_url(), None, READ_SCOPE)
            .await?;
        Ok(page
            .items
            .into_iter()
            .filter_map(|category| category["DisplayName"].as_str().map(str::to_owned))
            .collect())
    }

    /// Sets the categories of a message to exactly these.
    pub async fn set_categories(&self, id: &str, categories: &[String]) -> Result<()> {
        self.write(
            Method::Patch,
            &crate::mail::message_url(id),
            Some(categories_body(categories)),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_and_category_requests_stay_on_outlook_and_send_whole_lists() {
        assert!(folder_url("AAMk/=x").ends_with("/me/mailfolders/AAMk%2F%3Dx"));
        ensure_outlook_url(&folder_url("a")).unwrap();
        ensure_outlook_url(&master_categories_url()).unwrap();
        assert_eq!(
            categories_body(&["Red".into(), "Work".into()]),
            json!({"Categories": ["Red", "Work"]})
        );
        assert_eq!(categories_body(&[]), json!({"Categories": []}));
    }
}

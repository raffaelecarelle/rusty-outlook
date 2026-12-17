//! The pictures of an HTML mail. The renderer never loads a picture by itself: they are fetched
//! here and handed over as data URLs, so only what passes these checks is ever drawn.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use graph::{MailAttachment, OutlookMail};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Largest picture kept, in bytes.
const MAX_BYTES: usize = 1_500_000;
/// All the pictures of one message must be in by then; the rest is left out.
const BUDGET: Duration = Duration::from_secs(20);
/// Web pictures fetched at the same time.
const AT_ONCE: usize = 6;

fn cid_of(src: &str) -> Option<&str> {
    let head = src.get(..4)?;
    head.eq_ignore_ascii_case("cid:")
        .then(|| src[4..].trim_matches(['<', '>']))
}

/// `data:` URLs for the pictures in `wanted` (the `src` values from `body::image_sources`),
/// by `src`. A picture that fails, is too big or is not PNG, JPEG, GIF or WebP is left out.
pub async fn load(
    mail: &OutlookMail,
    message: &str,
    wanted: &[String],
    files: &[MailAttachment],
) -> HashMap<String, String> {
    let deadline = tokio::time::Instant::now() + BUDGET;
    let web = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .ok();
    let permits = Arc::new(Semaphore::new(AT_ONCE));
    let mut fetching = JoinSet::new();
    for src in wanted.iter().filter(|src| cid_of(src).is_none()) {
        let (web, src, permits) = (web.clone(), src.clone(), permits.clone());
        fetching.spawn(async move {
            let _turn = permits.acquire().await.ok()?;
            let bytes = fetch(web.as_ref()?, &src).await?;
            Some((src, data_url(&bytes)?))
        });
    }
    let mut found = HashMap::new();
    // Pictures sent along: the list has no ContentId, so each inline file is read until the
    // wanted one turns up.
    let mut inline = files.iter().filter(|file| {
        file.is_file()
            && file.size as usize <= MAX_BYTES
            && (file.is_inline
                || file
                    .content_type
                    .as_deref()
                    .is_some_and(|t| t.starts_with("image/")))
    });
    let mut read: HashMap<String, Vec<u8>> = HashMap::new();
    for src in wanted {
        let Some(cid) = cid_of(src) else { continue };
        while !read.contains_key(cid) && tokio::time::Instant::now() < deadline {
            let Some(file) = inline.next() else { break };
            if let Ok((Some(id), bytes)) = mail.attachment_file(message, &file.id).await {
                read.insert(id.trim_matches(['<', '>']).to_owned(), bytes);
            }
        }
        if let Some(url) = read.get(cid).and_then(|bytes| data_url(bytes)) {
            found.insert(src.clone(), url);
        }
    }
    while let Ok(Some(done)) = tokio::time::timeout_at(deadline, fetching.join_next()).await {
        if let Ok(Some((src, url))) = done {
            found.insert(src, url);
        }
    }
    found
}

/// Plain GET: no cookies, no referrer, nothing of the account.
async fn fetch(web: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let answer = web.get(url).send().await.ok()?.error_for_status().ok()?;
    if answer
        .content_length()
        .is_some_and(|n| n as usize > MAX_BYTES)
    {
        return None;
    }
    let bytes = answer.bytes().await.ok()?;
    (bytes.len() <= MAX_BYTES).then(|| bytes.to_vec())
}

/// The type is read from the bytes, not from what the server says.
fn data_url(bytes: &[u8]) -> Option<String> {
    let kind = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "jpeg"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else {
        return None;
    };
    Some(format!(
        "data:image/{kind};base64,{}",
        STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::{data_url, fetch};

    /// Needs the network: `cargo test -p mail-app -- --ignored fetches_a_picture_over_https`.
    #[tokio::test]
    #[ignore]
    async fn fetches_a_picture_over_https() {
        let web = reqwest::Client::new();
        let bytes = fetch(&web, "https://www.rust-lang.org/logos/rust-logo-32x32.png").await;
        assert!(bytes.as_deref().and_then(data_url).is_some());
    }

    #[test]
    fn only_picture_bytes_become_a_data_url() {
        assert!(
            data_url(b"\x89PNG\r\n\x1a\n....")
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        assert!(
            data_url(&[0xff, 0xd8, 0xff])
                .unwrap()
                .starts_with("data:image/jpeg;")
        );
        assert_eq!(data_url(b"<svg onload=x>"), None);
        assert_eq!(data_url(b"<html>"), None);
    }
}

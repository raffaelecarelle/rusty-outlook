//! The pictures of an HTML mail. The renderer never loads a picture by itself: they are fetched
//! here and handed over as data URLs, so only what passes these checks is ever drawn.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use graph::{MailAttachment, OutlookMail};

/// Largest picture kept, in bytes.
const MAX_BYTES: usize = 1_500_000;
/// All the pictures of one message must be in by then; the rest is left out.
const BUDGET: Duration = Duration::from_secs(12);

/// `data:` URLs for the pictures in `wanted` (the `src` values from `body::image_sources`),
/// by `src`. A picture that fails, is too big or is not PNG, JPEG, GIF or WebP is left out.
// ponytail: one by one; fetch in parallel if a mail with many pictures feels slow.
pub async fn load(
    mail: &OutlookMail,
    message: &str,
    wanted: &[String],
    files: &[MailAttachment],
) -> HashMap<String, String> {
    let started = Instant::now();
    let web = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .ok();
    let mut found = HashMap::new();
    for src in wanted {
        if started.elapsed() > BUDGET {
            break;
        }
        let bytes = if let Some(cid) = src
            .get(..4)
            .filter(|p| p.eq_ignore_ascii_case("cid:"))
            .map(|_| &src[4..])
        {
            let cid = cid.trim_matches(['<', '>']);
            let Some(file) = files.iter().find(|file| {
                file.is_file()
                    && file.size as usize <= MAX_BYTES
                    && file
                        .content_id
                        .as_deref()
                        .map(|id| id.trim_matches(['<', '>']))
                        == Some(cid)
            }) else {
                continue;
            };
            mail.attachment_bytes(message, &file.id).await.ok()
        } else if let Some(web) = &web {
            fetch(web, src).await
        } else {
            None
        };
        if let Some(url) = bytes.and_then(|bytes| data_url(&bytes)) {
            found.insert(src.clone(), url);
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

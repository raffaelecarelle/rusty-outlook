//! The pictures of an HTML mail. The renderer never loads a picture by itself: they are fetched
//! here and handed over as data URLs, so only what passes these checks is ever drawn.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use graph::{MailAttachment, OutlookMail};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Largest picture kept, in bytes.
const MAX_BYTES: usize = 1_500_000;
/// Web pictures fetched at the same time.
const AT_ONCE: usize = 6;

fn cid_of(src: &str) -> Option<&str> {
    let head = src.get(..4)?;
    head.eq_ignore_ascii_case("cid:")
        .then(|| src[4..].trim_matches(['<', '>']))
}

/// Something that can fetch a web picture; faked in the tests.
trait Fetch: Send + Sync + 'static {
    fn get(&self, url: &str) -> impl Future<Output = Option<Vec<u8>>> + Send;
}

struct Web(Option<reqwest::Client>);

impl Fetch for Web {
    async fn get(&self, url: &str) -> Option<Vec<u8>> {
        fetch(self.0.as_ref()?, url).await
    }
}

/// `data:` URLs for the pictures in `wanted` (the `src` values from `body::image_sources`),
/// by `src`. A picture that fails, is too big or is not PNG, JPEG, GIF or WebP is left out.
/// `on_first` runs once, when `first` has passed or everything is in, with what has arrived;
/// the pictures still missing are waited for up to `total`.
pub async fn load(
    mail: &OutlookMail,
    message: &str,
    wanted: &[String],
    files: &[MailAttachment],
    first: Duration,
    total: Duration,
    on_first: impl FnOnce(&HashMap<String, String>),
) -> HashMap<String, String> {
    let web = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .ok();
    let urls = wanted
        .iter()
        .filter(|src| cid_of(src).is_none())
        .cloned()
        .collect();
    collect(
        Arc::new(Web(web)),
        urls,
        load_cid(mail, message, wanted, files),
        first,
        total,
        on_first,
    )
    .await
}

async fn collect<F: Fetch>(
    web: Arc<F>,
    urls: Vec<String>,
    cid: impl Future<Output = HashMap<String, String>>,
    first: Duration,
    total: Duration,
    on_first: impl FnOnce(&HashMap<String, String>),
) -> HashMap<String, String> {
    let start = tokio::time::Instant::now();
    let permits = Arc::new(Semaphore::new(AT_ONCE));
    let mut fetching = JoinSet::new();
    for src in urls {
        let (web, permits) = (web.clone(), permits.clone());
        fetching.spawn(async move {
            let _turn = permits.acquire().await.ok()?;
            let bytes = web.get(&src).await?;
            (bytes.len() <= MAX_BYTES).then_some(())?;
            Some((src, data_url(&bytes)?))
        });
    }
    let mut found = HashMap::new();
    let mut on_first = Some(on_first);
    let mut cid_done = false;
    tokio::pin!(cid);
    while !(cid_done && fetching.is_empty()) {
        tokio::select! {
            read = &mut cid, if !cid_done => {
                found.extend(read);
                cid_done = true;
            }
            Some(done) = fetching.join_next(), if !fetching.is_empty() => {
                if let Ok(Some((src, url))) = done {
                    found.insert(src, url);
                }
            }
            _ = tokio::time::sleep_until(start + first), if on_first.is_some() => {
                if let Some(call) = on_first.take() {
                    call(&found);
                }
            }
            _ = tokio::time::sleep_until(start + total) => break,
        }
    }
    if let Some(call) = on_first.take() {
        call(&found);
    }
    found
}

/// The pictures sent along with the mail (`cid:`), by `src`: no web access, so it is safe to
/// do for a mail nobody has opened. The attachment list has no ContentId, so each inline file
/// is read until the wanted one turns up.
// ponytail: one file at a time, nothing is shown until all are read; parallel reads if slow.
pub async fn load_cid(
    mail: &OutlookMail,
    message: &str,
    wanted: &[String],
    files: &[MailAttachment],
) -> HashMap<String, String> {
    let mut found = HashMap::new();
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
        while !read.contains_key(cid) {
            let Some(file) = inline.next() else { break };
            if let Ok((Some(id), bytes)) = mail.attachment_file(message, &file.id).await {
                read.insert(id.trim_matches(['<', '>']).to_owned(), bytes);
            }
        }
        if let Some(url) = read.get(cid).and_then(|bytes| data_url(bytes)) {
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
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{Fetch, collect, data_url, fetch};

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

    /// Answers each address after its own delay.
    struct Fake(HashMap<String, (u64, Vec<u8>)>);

    impl Fetch for Fake {
        async fn get(&self, url: &str) -> Option<Vec<u8>> {
            let (delay, bytes) = self.0.get(url)?.clone();
            tokio::time::sleep(Duration::from_millis(delay)).await;
            Some(bytes)
        }
    }

    fn png() -> Vec<u8> {
        b"\x89PNG\r\n\x1a\n....".to_vec()
    }

    fn fake(entries: &[(&str, u64, Vec<u8>)]) -> Arc<Fake> {
        Arc::new(Fake(
            entries
                .iter()
                .map(|(url, delay, bytes)| (url.to_string(), (*delay, bytes.clone())))
                .collect(),
        ))
    }

    fn urls(list: &[&str]) -> Vec<String> {
        list.iter().map(|url| url.to_string()).collect()
    }

    #[tokio::test]
    async fn on_first_runs_once_after_the_first_budget() {
        let web = fake(&[("https://a", 0, png()), ("https://b", 600, png())]);
        let seen = RefCell::new(vec![]);
        let all = collect(
            web,
            urls(&["https://a", "https://b"]),
            async { HashMap::new() },
            Duration::from_millis(150),
            Duration::from_secs(3),
            |found| seen.borrow_mut().push(found.len()),
        )
        .await;
        assert_eq!(*seen.borrow(), [1]);
        assert_eq!(all.len(), 2);
    }

    #[tokio::test]
    async fn on_first_runs_early_when_everything_arrived() {
        let web = fake(&[("https://a", 0, png()), ("https://b", 10, png())]);
        let seen = RefCell::new(vec![]);
        let started = Instant::now();
        collect(
            web,
            urls(&["https://a", "https://b"]),
            async {
                HashMap::from([("cid:x".to_owned(), "data:image/png;base64,QQ==".to_owned())])
            },
            Duration::from_secs(5),
            Duration::from_secs(10),
            |found| seen.borrow_mut().push(found.len()),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(*seen.borrow(), [3]);
    }

    #[tokio::test]
    async fn the_total_budget_cuts_what_is_still_missing() {
        let web = fake(&[("https://a", 0, png()), ("https://slow", 5_000, png())]);
        let started = Instant::now();
        let all = collect(
            web,
            urls(&["https://a", "https://slow"]),
            async { HashMap::new() },
            Duration::from_millis(50),
            Duration::from_millis(300),
            |_| {},
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(all.keys().collect::<Vec<_>>(), ["https://a"]);
    }

    #[tokio::test]
    async fn a_picture_over_the_limit_or_not_an_image_is_left_out() {
        let mut big = png();
        big.resize(super::MAX_BYTES + 1, 0);
        let web = fake(&[
            ("https://big", 0, big),
            ("https://page", 0, b"<html>".to_vec()),
            ("https://ok", 0, png()),
        ]);
        let all = collect(
            web,
            urls(&["https://big", "https://page", "https://ok"]),
            async { HashMap::new() },
            Duration::from_secs(1),
            Duration::from_secs(2),
            |_| {},
        )
        .await;
        assert_eq!(all.keys().collect::<Vec<_>>(), ["https://ok"]);
    }
}

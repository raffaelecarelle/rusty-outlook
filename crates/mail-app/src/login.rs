//! The browser the mailbox is read through, started and signed in by the app.
//!
//! The app owns a Chromium profile of its own (never the user's browser). It starts headless; when
//! that profile holds no Outlook sign-in, a visible window opens on Outlook for the user to sign
//! in, and the browser goes back to headless once the mailbox answers.
// ponytail: the sign-in happens before the app window opens, and the wait is a poll of the
// mailbox address; a status screen in the window and a push signal would replace both.

use std::time::{Duration, Instant};

use browser::{Browser, Config, OUTLOOK_APPS};
use graph::OutlookMail;
use session::{Session, SessionConfig};

/// A port of its own: 9222 is where Teams (and users' own debugging) look.
const PORT: u16 = 9335;
/// Name of the profile folder, next to (not inside) the folder of the mail cache.
const PROFILE: &str = "rusty-outlook-browser";
/// How long the user has to sign in.
const SIGN_IN_TIME: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_secs(3);
/// One look at the mailbox; a page that is not signed in never answers.
const LOOK: Duration = Duration::from_secs(20);

/// The managed browser, not started yet.
pub fn browser() -> Result<Browser, String> {
    let mut config = Config::detect().map_err(|error| error.to_string())?;
    config.port = PORT;
    Ok(Browser::with_apps(
        config.with_profile_name(PROFILE),
        &OUTLOOK_APPS,
    ))
}

fn endpoint() -> String {
    format!("http://127.0.0.1:{PORT}")
}

/// The mailbox, and its address, when the browser's Outlook page is signed in.
async fn look() -> Option<(OutlookMail, String)> {
    let attempt = async {
        let session = Session::connect_with(&endpoint(), SessionConfig::for_outlook())
            .await
            .ok()?;
        let mail = OutlookMail::new(session);
        let address = mail.my_address().await.ok()?;
        Some((mail, address))
    };
    tokio::time::timeout(LOOK, attempt).await.ok().flatten()
}

/// Starts the browser and returns the signed-in mailbox, asking for a sign-in when needed.
/// `say` reports what the user has to do.
pub async fn sign_in(
    browser: &Browser,
    say: impl Fn(&str),
) -> Result<(OutlookMail, String), String> {
    say("Starting the browser…");
    browser
        .headless()
        .await
        .map_err(|error| format!("cannot start the browser: {error}"))?;
    say("Looking for your Rusty Outlook sign-in…");
    // A page that was just opened needs a moment before its tokens exist.
    for _ in 0..4 {
        if let Some(found) = look().await {
            return Ok(found);
        }
        tokio::time::sleep(POLL).await;
    }
    say(
        "Sign in to Rusty Outlook in the browser window that opened. This window goes on by itself afterwards.",
    );
    browser
        .login_window()
        .await
        .map_err(|error| format!("cannot open the sign-in window: {error}"))?;
    let started = Instant::now();
    while started.elapsed() < SIGN_IN_TIME {
        tokio::time::sleep(POLL).await;
        if look().await.is_some() {
            // The sign-in window goes away; the profile keeps the session.
            say("Signed in. Reading the mailbox…");
            browser
                .headless()
                .await
                .map_err(|error| format!("cannot hide the browser: {error}"))?;
            for _ in 0..10 {
                if let Some(found) = look().await {
                    return Ok(found);
                }
                tokio::time::sleep(POLL).await;
            }
            return Err("the mailbox did not answer after the sign-in".into());
        }
    }
    Err("no sign-in within 10 minutes".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_browser_has_a_port_and_profile_of_its_own() {
        let Ok(browser) = browser() else { return };
        let config = browser.config();
        assert_eq!(config.port, PORT);
        assert_ne!(config.port, browser::DEFAULT_PORT);
        assert!(config.profile.ends_with(PROFILE), "{}", config.profile);
        assert!(!config.profile.ends_with(browser::PROFILE_NAME));
    }
}

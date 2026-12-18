mod cache_commands;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use graph::Graph;
use session::{App, DEFAULT_ENDPOINT, Session, SessionConfig, UNSEAL_SCRIPT};

type BoxedResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(
    name = "teams-probe",
    about = "Read-only end-to-end check of the Teams session, Graph and cache layers"
)]
struct Arguments {
    #[arg(long, default_value = DEFAULT_ENDPOINT)]
    endpoint: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Me,
    /// Outlook: access tokens in the Outlook web page's cache (scopes only, never the token).
    Scopes,
    /// Outlook: mail folders with counts (names and numbers only).
    MailFolders,
    /// Outlook: send one mail to the mailbox itself, then toggle its read flag. Changes the mailbox.
    MailSelftest,
    /// Outlook: save a draft to the mailbox itself, change it, send it by its id, and check what is
    /// left in Drafts. Changes the mailbox: one mail to itself.
    MailDraftCheck,
    /// Outlook: send a mail with a file to the mailbox itself, then a reply and a forward of it in
    /// its thread, and check conversation, thread headers, forwarded file and leftover drafts.
    /// Changes the mailbox: three mails to itself.
    MailForwardCheck,
    /// Outlook: read the calendar for the next 14 days and print counts only (no titles).
    CalendarEvents,
    /// Outlook: finds an upcoming invitation the owner already ACCEPTED, accepts it again without
    /// telling the organizer (SendResponse false), reads it again and prints whether the answer
    /// is still Accepted. Changes nothing visible; never declines. Prints no names or text.
    CalendarRespondCheck,
    /// Outlook: creates ONE event WITHOUT attendees (so no mail goes out) two days from now at
    /// 03:00 UTC for 15 minutes, reads it back, deletes it and checks it is gone. Changes the
    /// calendar for a moment. Prints booleans only.
    CalendarCreateCheck {
        /// Create it in this calendar of the list (0 = first one the server gives) instead of the
        /// default one. Calendars of other people are shared: the event shows to them for a moment.
        #[arg(long)]
        calendar: Option<usize>,
        /// Also invite the mailbox itself as a guest, then remove it again. The server mails the
        /// invitation and the cancellation to the mailbox, nobody else.
        #[arg(long)]
        guests: bool,
    },
    /// Outlook: in the DEFAULT calendar and WITHOUT attendees (no mail goes out) creates test
    /// events days away: a whole-day one, a timed one with a reminder that is moved and given a
    /// description, and a weekly series of three whose one occurrence is deleted and then the
    /// whole series. Reads each back, deletes everything at the end whatever the checks say.
    /// Prints booleans and counts only.
    CalendarFeaturesCheck,
    /// Outlook: makes a test contact, a test folder and a test draft in the mailbox (nothing goes
    /// out and nobody else sees them), changes and reads each back, sets a category on the draft,
    /// then deletes all three. Prints booleans and counts only.
    OrganizeCheck,
    /// Outlook: saves ONE draft with a 3200-line body (subject `rusty-outlook selftest long`) in
    /// Drafts, to look at "Show more" in the app. Nothing is sent. With `--delete` it moves the
    /// drafts of that subject to Deleted Items instead. Prints counts only.
    MailLongDraft {
        #[arg(long)]
        delete: bool,
    },
    /// Outlook: to see the app notify about mail filed in a subfolder. Makes the folder
    /// `rusty-outlook selftest sub`, waits `--wait` seconds (so a running app records it), mails
    /// the mailbox itself, waits for it in the Inbox and moves it into the folder, as a server rule
    /// would. With `--delete` it deletes that folder instead. Prints booleans and counts only.
    MailSubfolderCheck {
        #[arg(long, default_value_t = 75)]
        wait: u64,
        #[arg(long)]
        delete: bool,
    },
    /// Outlook: reads the list of calendars (own, shared) and the Microsoft 365 groups joined, and
    /// tries a few ways to read the events of a group calendar. Read only; prints counts, flags and
    /// status codes, never names or addresses.
    CalendarList,
    /// Outlook: reads the contacts with `OutlookMail::contacts`. Read only; prints counts and how
    /// many have a name, an address, a company, a phone; never a name or an address.
    ContactsList,
    /// Outlook: searches `/me/people` (contacts and directory) for a word with
    /// `OutlookMail::search_people`. Read only; prints how many came back and how many have a
    /// name, an address, a company, a phone; never a name or an address.
    PeopleSearch {
        word: String,
    },
    /// Outlook: shows how the delta reports a deleted message. Reads one small folder to the end
    /// of a delta round, moves ONE of its `rusty-outlook selftest` mails to Deleted Items, reads
    /// the next round and prints the shape of what it brings (key names, never values).
    MailDeltaDeletion {
        folder: String,
        /// Well-known name or id of the folder the mail is moved to.
        #[arg(long, default_value = "DeletedItems")]
        to: String,
        /// First move the newest selftest mail of the Inbox into the folder, so there is one to move.
        #[arg(long)]
        seed_from_inbox: bool,
    },
    /// Outlook: search every folder on the server; counts only, no subjects or senders.
    MailSearch {
        query: String,
    },
    /// Outlook: sync one folder into an in-memory cache twice (full, then delta); counts only.
    MailSync {
        /// Part of the folder name, case-insensitive.
        folder: String,
        /// Allow folders over 5000 messages (the first round reads them all).
        #[arg(long)]
        allow_large: bool,
    },
    /// Outlook REST GET of a path under /api/v2.0: status and JSON structure only, no values.
    RestGet {
        path: String,
        /// Extra `Prefer` header, e.g. odata.track-changes.
        #[arg(long)]
        prefer: Option<String>,
        /// Follow the delta or next link this many more times, printing item counts only.
        #[arg(long, default_value_t = 0)]
        follow: usize,
        /// Token scope to ask for, e.g. Calendars.ReadWrite.
        #[arg(long, default_value = "Mail.ReadWrite")]
        scope: String,
    },
    /// Outlook: size of the first inbox page (counts only, no subjects).
    MailInbox,
    /// Outlook: how the images in the newest inbox messages are referenced (counts only).
    MailImageCheck,
    /// Outlook: writes the HTML body of the newest message (server search, every folder) whose subject or preview contains the text
    /// to a file, to reproduce a rendering problem on your own machine. Prints booleans only.
    MailHtmlDump {
        #[arg(long)]
        subject: String,
        #[arg(long)]
        out: std::path::PathBuf,
    },
    Chats {
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Refresh chats, teams and channels into the cache, then read them back from it.
    Sync {
        #[arg(long)]
        database: Option<PathBuf>,
        #[arg(long, default_value_t = 200)]
        chat_limit: usize,
    },
    /// Open a chat or channel by title substring and print counts and timings only.
    Open {
        title: String,
        #[arg(long)]
        database: Option<PathBuf>,
    },
}

async fn run(arguments: Arguments) -> BoxedResult<()> {
    let started = Instant::now();
    if matches!(
        arguments.command,
        Command::Scopes
            | Command::MailFolders
            | Command::MailInbox
            | Command::MailImageCheck
            | Command::MailHtmlDump { .. }
            | Command::RestGet { .. }
            | Command::MailSelftest
            | Command::MailDraftCheck
            | Command::MailForwardCheck
            | Command::CalendarEvents
            | Command::CalendarRespondCheck
            | Command::CalendarCreateCheck { .. }
            | Command::CalendarList
            | Command::ContactsList
            | Command::PeopleSearch { .. }
            | Command::CalendarFeaturesCheck
            | Command::OrganizeCheck
            | Command::MailLongDraft { .. }
            | Command::MailSubfolderCheck { .. }
            | Command::MailSearch { .. }
            | Command::MailDeltaDeletion { .. }
            | Command::MailSync { .. }
    ) {
        let session =
            Session::connect_with(&arguments.endpoint, SessionConfig::for_outlook()).await?;
        outlook_command(arguments.command, session).await?;
        eprintln!("done in {} ms", started.elapsed().as_millis());
        return Ok(());
    }
    let graph = Graph::new(Session::connect(&arguments.endpoint).await?);
    match arguments.command {
        Command::Scopes
        | Command::MailFolders
        | Command::MailInbox
        | Command::MailImageCheck
        | Command::MailHtmlDump { .. }
        | Command::RestGet { .. }
        | Command::MailSelftest
        | Command::MailDraftCheck
        | Command::MailForwardCheck
        | Command::CalendarEvents
        | Command::CalendarRespondCheck
        | Command::CalendarCreateCheck { .. }
        | Command::CalendarList
        | Command::ContactsList
        | Command::PeopleSearch { .. }
        | Command::CalendarFeaturesCheck
        | Command::OrganizeCheck
        | Command::MailLongDraft { .. }
        | Command::MailSubfolderCheck { .. }
        | Command::MailSearch { .. }
        | Command::MailDeltaDeletion { .. }
        | Command::MailSync { .. } => {
            unreachable!()
        }
        Command::Me => {
            let me = graph.me().await?;
            println!("{} ({})", me.display_name.as_deref().unwrap_or("?"), me.id);
        }
        Command::Chats { limit } => {
            let me = graph.me().await?;
            let chats = teams_core::native::NativeChats::new(graph.session())
                .first_page(limit)
                .await?
                .items;
            for chat in chats {
                let last = chat
                    .last_message_time()
                    .map(|time| time.format("%Y-%m-%d %H:%M UTC").to_string())
                    .unwrap_or_else(|| "-".to_owned());
                println!("{last}  {}", chat.title(&me.id));
            }
        }
        Command::Sync {
            database,
            chat_limit,
        } => cache_commands::sync(graph, database, chat_limit).await?,
        Command::Open { title, database } => cache_commands::open(graph, database, &title).await?,
    }
    eprintln!("done in {} ms", started.elapsed().as_millis());
    Ok(())
}

async fn outlook_command(command: Command, session: Session) -> BoxedResult<()> {
    match command {
        Command::Scopes => {
            let script = include_str!("../assets/scopes.js").replace("__UNSEAL__", UNSEAL_SCRIPT);
            let answer = session
                .run_page_script(App::Outlook, &script, &serde_json::json!({}))
                .await?;
            println!("sealed entries: {}", answer["sealed"]);
            let mut lines: Vec<String> = answer["tokens"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|token| {
                    format!(
                        "{}  {}",
                        token["clientId"].as_str().unwrap_or("?"),
                        token["target"].as_str().unwrap_or("")
                    )
                })
                .collect();
            lines.sort();
            lines.dedup();
            for line in lines {
                println!("{line}");
            }
        }
        Command::RestGet {
            path,
            prefer,
            follow,
            scope,
        } => {
            let mut request =
                session::Request::get(format!("https://outlook.office.com/api/v2.0{path}"));
            if let Some(prefer) = &prefer {
                request.headers.push(("Prefer".to_owned(), prefer.clone()));
            }
            let scope = session::Scope::new("https://outlook.office.com", scope);
            let answer = session.send(request, &scope).await?;
            let keys = |value: &serde_json::Value| {
                value
                    .as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>().join(", "))
                    .unwrap_or_default()
            };
            println!("status {}", answer.status);
            println!("top-level keys: {}", keys(&answer.body));
            if let Some(items) = answer.body["value"].as_array() {
                println!("items: {}", items.len());
                if let Some(first) = items.first() {
                    println!("first item keys: {}", keys(first));
                }
            }
            for link in ["@odata.nextLink", "@odata.deltaLink"] {
                println!("{link}: {}", answer.body.get(link).is_some());
            }
            let mut body = answer.body;
            for hop in 1..=follow {
                let Some(link) = body["@odata.nextLink"]
                    .as_str()
                    .or_else(|| body["@odata.deltaLink"].as_str())
                    .map(str::to_owned)
                else {
                    break;
                };
                let mut request = session::Request::get(link);
                if let Some(prefer) = &prefer {
                    request.headers.push(("Prefer".to_owned(), prefer.clone()));
                }
                body = session.send(request, &scope).await?.body;
                println!(
                    "hop {hop}: items {}, next {}, delta {}",
                    body["value"].as_array().map_or(0, Vec::len),
                    body.get("@odata.nextLink").is_some(),
                    body.get("@odata.deltaLink").is_some()
                );
            }
        }
        Command::MailDeltaDeletion {
            folder,
            to,
            seed_from_inbox,
        } => {
            let mail = graph::OutlookMail::new(session);
            let wanted = folder.to_lowercase();
            let target = mail
                .folders()
                .await?
                .into_iter()
                .find(|f| f.display_name.to_lowercase().contains(&wanted))
                .ok_or("no such folder")?;
            if target.total_item_count > 200 {
                return Err(format!(
                    "{} has too many messages for this probe",
                    target.display_name
                )
                .into());
            }
            if seed_from_inbox {
                let inbox = mail.inbox_id().await?;
                let seed = mail
                    .search("rusty-outlook selftest")
                    .await?
                    .into_iter()
                    .find(|m| {
                        m.parent_folder_id.as_deref() == Some(inbox.as_str())
                            && m.subject
                                .as_deref()
                                .is_some_and(|s| s.starts_with("rusty-outlook selftest"))
                    });
                match seed {
                    Some(seed) => {
                        mail.move_to(&seed.id, &target.id).await?;
                        println!("seeded: moved one selftest mail from the inbox into the folder");
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    }
                    None => return Err("no selftest mail in the inbox to seed with".into()),
                }
            }
            // A round ends only at an empty page (see `mail-sync`); collect what it carries.
            let round =
                async |first: Option<String>| -> graph::Result<(Vec<serde_json::Value>, String)> {
                    let mut page = match &first {
                    Some(link) => mail.delta_values(link).await?,
                    None => mail.delta_values(&format!(
                        "https://outlook.office.com/api/v2.0/me/mailfolders/{}/messages?$select=Id,Subject",
                        target.id
                    )).await?,
                };
                    let mut items = Vec::new();
                    loop {
                        let had = !page.items.is_empty();
                        items.append(&mut page.items);
                        if let Some(next) = page.next_link.take() {
                            page = mail.delta_values(&next).await?;
                        } else if let Some(link) = page.delta_link.take() {
                            if had {
                                page = mail.delta_values(&link).await?;
                            } else {
                                return Ok((items, link));
                            }
                        } else {
                            return Err(graph::Error::Decode("round without a link".into()));
                        }
                    }
                };
            let (items, link) = round(None).await?;
            println!("round 1: {} items", items.len());
            let victim = items.iter().find(|item| {
                item["Subject"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("rusty-outlook selftest"))
            });
            let Some(victim) = victim else {
                println!("no selftest message in this folder; nothing moved");
                return Ok(());
            };
            let id = victim["Id"].as_str().unwrap_or_default().to_owned();
            let new_id = mail.move_to(&id, &to).await?.unwrap_or_default();
            println!("moved one selftest message out of the folder");
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            let (items, _) = round(Some(link)).await?;
            println!("round 2: {} items", items.len());
            for item in &items {
                let mut keys: Vec<&String> = item
                    .as_object()
                    .map(|o| o.keys().collect())
                    .unwrap_or_default();
                keys.sort();
                println!("  keys: {keys:?}");
                for marker in ["reason", "@removed", "@odata.type"] {
                    if let Some(value) = item.get(marker) {
                        println!("  {marker} = {value}");
                    }
                }
                let same = item["Id"].as_str().or(item["id"].as_str()) == Some(id.as_str());
                println!("  is the moved message's id: {same}");
                let got = item["id"]
                    .as_str()
                    .or(item["Id"].as_str())
                    .unwrap_or_default();
                let bare = got
                    .strip_prefix("Messages('")
                    .and_then(|rest| rest.strip_suffix("')"))
                    .unwrap_or(got);
                println!(
                    "  the key's inner id equals the old list id: {}",
                    bare == id
                );
                let prefix = id
                    .chars()
                    .zip(got.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                let suffix = id
                    .chars()
                    .rev()
                    .zip(got.chars().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                println!(
                    "  deleted id equals the new id from the move answer: {}",
                    got == new_id
                );
                match mail.message(got).await {
                    Ok(found) => println!(
                        "  the deleted id still resolves to a message; its id equals the new id: {}",
                        found.id == new_id
                    ),
                    Err(error) => println!("  the deleted id does not resolve: {error}"),
                }
                match mail.message(&id).await {
                    Ok(_) => println!("  the old list id still resolves"),
                    Err(error) => println!("  the old list id does not resolve: {error}"),
                }
                println!(
                    "  id lengths {} vs {}, common prefix {prefix}, common suffix {suffix}, equal ignoring case: {}",
                    id.len(),
                    got.len(),
                    id.eq_ignore_ascii_case(got)
                );
            }
        }
        Command::MailSearch { query } => {
            let mail = graph::OutlookMail::new(session);
            let started = Instant::now();
            let hits = mail.search(&query).await?;
            let folders: std::collections::HashSet<_> = hits
                .iter()
                .filter_map(|m| m.parent_folder_id.as_deref())
                .collect();
            let newest_first = hits
                .windows(2)
                .all(|pair| pair[0].received_date_time >= pair[1].received_date_time);
            println!(
                "hits: {}, in {} folders, newest first: {newest_first}, {} ms",
                hits.len(),
                folders.len(),
                started.elapsed().as_millis()
            );
        }
        Command::MailSync {
            folder,
            allow_large,
        } => {
            let mail = graph::OutlookMail::new(session);
            let store = store::Store::open_in_memory()?;
            println!("folders: {}", mail_sync::sync_folders(&mail, &store).await?);
            let wanted = folder.to_lowercase();
            let target = store
                .mail_folders()?
                .into_iter()
                .find(|f| f.name.to_lowercase().contains(&wanted))
                .ok_or("no folder with that name")?;
            println!(
                "syncing '{}': server says {} messages",
                target.name, target.total
            );
            if target.total > 5000 && !allow_large {
                return Err("folder is large, pass --allow-large".into());
            }
            for round in 1..=2 {
                let started = Instant::now();
                let report = mail_sync::sync_folder(&mail, &store, &target.id).await?;
                println!(
                    "round {round}: {report:?} in {} ms, cached {}",
                    started.elapsed().as_millis(),
                    store.mail_message_count(&target.id)?
                );
            }
        }
        Command::CalendarEvents => {
            let mail = graph::OutlookMail::new(session);
            let from = chrono::Utc::now();
            let events = mail.events(from, from + chrono::Duration::days(14)).await?;
            let count = |keep: &dyn Fn(&graph::CalendarEvent) -> bool| {
                events.iter().filter(|event| keep(event)).count()
            };
            println!("events in the next 14 days: {}", events.len());
            println!("all-day: {}", count(&|e| e.is_all_day));
            println!("cancelled: {}", count(&|e| e.is_cancelled));
            println!(
                "with a location: {}",
                count(&|e| e
                    .location
                    .as_ref()
                    .is_some_and(|l| !l.display_name.is_empty()))
            );
            println!(
                "times that parse as UTC: {} of {}",
                count(&|e| e.start.utc().is_some() && e.end.utc().is_some()),
                events.len()
            );
            for show in ["Free", "Tentative", "Busy", "Oof", "WorkingElsewhere"] {
                println!(
                    "show as {show}: {}",
                    count(&|e| e.show_as.as_deref() == Some(show))
                );
            }
            let sorted = events
                .windows(2)
                .all(|pair| pair[0].start.utc() <= pair[1].start.utc());
            println!("oldest first: {sorted}");
            // The same events in full, a few at most: counts only, no names or text.
            let (mut read, mut with_attendees, mut with_body, mut with_link, mut with_answer) =
                (0, 0, 0, 0, 0);
            let mut failed = 0;
            for event in events.iter().take(5) {
                match mail.event(&event.id).await {
                    Ok(detail) => {
                        read += 1;
                        with_attendees += usize::from(!detail.attendees.is_empty());
                        with_body += usize::from(
                            detail.body.as_ref().is_some_and(|b| !b.content.is_empty()),
                        );
                        with_link += usize::from(detail.body.as_ref().is_some_and(|b| {
                            b.content.contains("teams.microsoft.com/l/meetup-join")
                                || b.content.contains("teams.microsoft.com/meet/")
                                || b.content.contains("zoom.us/j/")
                        }));
                        with_answer += usize::from(
                            detail
                                .response_status
                                .as_ref()
                                .is_some_and(|r| r.response.is_some()),
                        );
                    }
                    Err(_) => failed += 1,
                }
            }
            println!("events read in full: {read} (failed: {failed})");
            println!("with attendees: {with_attendees}");
            println!("with a body: {with_body}");
            println!("with a meeting link in the body: {with_link}");
            println!("with the owner's answer: {with_answer}");
        }
        Command::PeopleSearch { word } => {
            let mail = graph::OutlookMail::new(session);
            let list = mail.search_people(&word).await?;
            let count =
                |has: &dyn Fn(&graph::Contact) -> bool| list.iter().filter(|c| has(c)).count();
            println!("people found: {}", list.len());
            println!("with an address: {}", count(&|c| !c.emails.is_empty()));
            println!("with a company: {}", count(&|c| !c.company.is_empty()));
            println!("with a job title: {}", count(&|c| !c.job_title.is_empty()));
            println!("with a phone: {}", count(&|c| !c.phones.is_empty()));
        }
        Command::ContactsList => {
            let mail = graph::OutlookMail::new(session);
            let (list, more) = mail.contacts().await?;
            let count =
                |has: &dyn Fn(&graph::Contact) -> bool| list.iter().filter(|c| has(c)).count();
            println!("contacts read: {}", list.len());
            println!("book longer than what was read: {more}");
            println!("with an address: {}", count(&|c| !c.emails.is_empty()));
            println!("with several addresses: {}", count(&|c| c.emails.len() > 1));
            println!("with a company: {}", count(&|c| !c.company.is_empty()));
            println!("with a job title: {}", count(&|c| !c.job_title.is_empty()));
            println!("with a phone: {}", count(&|c| !c.phones.is_empty()));
            println!(
                "named after their address: {}",
                count(&|c| c.emails.first() == Some(&c.name))
            );
            let mut sorted = list
                .iter()
                .map(|c| c.name.to_lowercase())
                .collect::<Vec<_>>();
            let in_order = sorted.windows(2).all(|w| w[0] <= w[1]);
            sorted.dedup();
            println!("in name order: {in_order}");
            println!("distinct names: {}", sorted.len());
        }
        Command::CalendarList => {
            use serde_json::Value;

            let scope = session::Scope::new("https://outlook.office.com", "Calendars.ReadWrite");
            let get = |path: String| {
                let session = &session;
                let scope = &scope;
                async move {
                    let url = format!("https://outlook.office.com/api/v2.0{path}");
                    session
                        .send(session::Request::get(url), scope)
                        .await
                        .map(|answer| answer.body)
                        .map_err(|error| error.to_string())
                }
            };
            let me = get("/me".into()).await.unwrap_or(Value::Null);
            let mine = me["EmailAddress"].as_str().unwrap_or("").to_lowercase();
            let groups = get("/me/calendargroups".into())
                .await
                .unwrap_or(Value::Null);
            let group_names: std::collections::HashMap<String, String> = groups["value"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|group| {
                    let name = group["Name"].as_str().unwrap_or("").to_owned();
                    let known = ["My Calendars", "Other Calendars", "People's Calendars"];
                    let shown = if known.contains(&name.as_str()) {
                        name
                    } else {
                        "(custom name)".into()
                    };
                    (group["Id"].as_str().unwrap_or("").to_owned(), shown)
                })
                .collect();
            {
                let catalog = graph::OutlookMail::new(session.clone()).calendars().await?;
                for (index, calendar) in catalog.calendars.iter().enumerate() {
                    println!(
                        "catalog {index}: default {}; mine {}; can edit {}; colour {:?}",
                        calendar.is_default, calendar.mine, calendar.can_edit, calendar.color
                    );
                }
                println!("catalog groups: {}", catalog.groups.len());
            }
            let calendars = get("/me/calendars".into()).await?;
            let list = calendars["value"].as_array().cloned().unwrap_or_default();
            println!("calendars: {}", list.len());
            for calendar in &list {
                let group = calendar["CalendarGroupId"].as_str().unwrap_or("");
                let owner = calendar["Owner"]["Address"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase();
                println!(
                    "- group {:?}; default {}; owner is me {}; can edit {}; can share {}; removable {}; hex colour {}",
                    group_names.get(group).map(String::as_str).unwrap_or("?"),
                    calendar["IsDefaultCalendar"],
                    !mine.is_empty() && owner == mine,
                    calendar["CanEdit"],
                    calendar["CanShare"],
                    calendar["IsRemovable"],
                    calendar["HexColor"].as_str().is_some_and(|c| !c.is_empty()),
                );
            }
            // Events of a calendar that is not the default one.
            if let Some(other) = list
                .iter()
                .find(|c| c["IsDefaultCalendar"] != Value::Bool(true))
            {
                let id = other["Id"].as_str().unwrap_or("");
                let path = format!(
                    "/me/calendars/{}/calendarview?startDateTime=2026-12-01T00:00:00Z&endDateTime=2027-01-31T00:00:00Z&$top=50",
                    id.replace('/', "%2F").replace('=', "%3D")
                );
                match get(path).await {
                    Ok(body) => println!(
                        "events of a non-default calendar, 2 months: {}",
                        body["value"].as_array().map_or(0, Vec::len)
                    ),
                    Err(error) => println!(
                        "events of a non-default calendar: {}",
                        error.split(" (http").next().unwrap_or("")
                    ),
                }
            }
            let joined = get("/me/joinedgroups".into()).await?;
            let joined = joined["value"].as_array().cloned().unwrap_or_default();
            println!("joined groups: {}", joined.len());
            println!(
                "favourite: {}; public: {}; private: {}",
                joined
                    .iter()
                    .filter(|g| g["IsFavorite"] == Value::Bool(true))
                    .count(),
                joined
                    .iter()
                    .filter(|g| g["AccessType"].as_str() == Some("Public"))
                    .count(),
                joined
                    .iter()
                    .filter(|g| g["AccessType"].as_str() == Some("Private"))
                    .count(),
            );
            for (index, group) in joined.iter().enumerate() {
                let id = group["Id"].as_str().unwrap_or("");
                let window =
                    "startDateTime=2026-01-01T00:00:00Z&endDateTime=2027-12-31T00:00:00Z&$top=100";
                match get(format!("/groups/{id}/calendar/calendarview?{window}")).await {
                    Ok(body) => println!(
                        "group {index}: events in 2026-2027: {}",
                        body["value"].as_array().map_or(0, Vec::len)
                    ),
                    Err(error) => println!(
                        "group {index}: {}",
                        error.split(" (http").next().unwrap_or("")
                    ),
                }
            }
            if let Some(group) = joined.first() {
                let id = group["Id"].as_str().unwrap_or("");
                let window =
                    "startDateTime=2026-12-01T00:00:00Z&endDateTime=2027-01-31T00:00:00Z&$top=50";
                for path in [
                    format!("/groups/{id}/calendar"),
                    format!("/groups/{id}/calendarview?{window}"),
                    format!("/groups/{id}/calendar/calendarview?{window}"),
                    format!("/Groups('{id}')/Calendar/CalendarView?{window}"),
                    format!("/Groups('{id}')/Events?$top=5"),
                ] {
                    let label = path.replace(id, "<group>");
                    let label = label.split('?').next().unwrap_or("").to_owned();
                    match get(path).await {
                        Ok(body) => println!(
                            "{label}: ok, items {}",
                            body["value"]
                                .as_array()
                                .map_or_else(|| "n/a".to_owned(), |v| v.len().to_string())
                        ),
                        Err(error) => {
                            println!("{label}: {}", error.split(" (http").next().unwrap_or(""))
                        }
                    }
                }
            }
        }
        Command::CalendarCreateCheck { calendar, guests } => {
            use chrono::{Datelike, Duration, TimeZone};

            let mail = graph::OutlookMail::new(session);
            let source = match calendar {
                None => graph::CalendarSource::Default,
                Some(index) => {
                    let catalog = mail.calendars().await?;
                    let chosen = catalog.calendars.get(index).ok_or("no such calendar")?;
                    if !chosen.can_edit {
                        return Err("that calendar takes no events".into());
                    }
                    println!(
                        "target calendar: default {}; mine {}",
                        chosen.is_default, chosen.mine
                    );
                    if chosen.is_default {
                        graph::CalendarSource::Default
                    } else {
                        graph::CalendarSource::Calendar(chosen.id.clone())
                    }
                }
            };
            let day = chrono::Utc::now() + Duration::days(2);
            let start = chrono::Utc
                .with_ymd_and_hms(day.year(), day.month(), day.day(), 3, 0, 0)
                .single()
                .ok_or("no such time")?;
            let new = graph::NewEvent {
                subject: "rusty-outlook selftest event".into(),
                start,
                end: start + Duration::minutes(15),
                location: "Selftest room".into(),
                attendees: Vec::new(),
                body: "Created by the selftest. Safe to delete.".into(),
                all_day: false,
                body_changed: false,
                repeat: None,
                reminder: None,
            };
            let id = mail.create_event_in(&source, &new).await?;
            println!("created: ok");
            // Whatever the checks say, the event is deleted afterwards.
            let checks = async {
                let back = mail.event(&id).await?;
                println!(
                    "subject kept: {}",
                    back.subject.as_deref() == Some(new.subject.as_str())
                );
                println!(
                    "start kept (UTC): {}",
                    back.start.utc() == Some(new.start) && back.end.utc() == Some(new.end)
                );
                println!(
                    "location kept: {}",
                    back.location
                        .as_ref()
                        .is_some_and(|l| l.display_name == "Selftest room")
                );
                println!(
                    "body kept: {}",
                    back.body
                        .as_ref()
                        .is_some_and(|b| b.content.contains("Safe to delete"))
                );
                println!("is organizer: {}", back.is_organizer == Some(true));
                println!("attendees: {}", back.attendees.len());
                // The form's edit: new title, 30 minutes later, no place; the text stays.
                let changed = graph::NewEvent {
                    subject: "rusty-outlook selftest event, changed".into(),
                    start: new.start + Duration::minutes(30),
                    end: new.end + Duration::minutes(30),
                    location: String::new(),
                    attendees: Vec::new(),
                    body: String::new(),
                    all_day: false,
                    body_changed: false,
                    repeat: None,
                    reminder: None,
                };
                mail.update_event(&id, &changed, None).await?;
                // The server may answer a read right after a write with the old copy.
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                println!("updated: ok");
                let back = mail.event(&id).await?;
                println!(
                    "title changed: {}",
                    back.subject.as_deref() == Some(changed.subject.as_str())
                );
                println!(
                    "times moved (UTC): {}",
                    back.start.utc() == Some(changed.start) && back.end.utc() == Some(changed.end)
                );
                println!(
                    "place cleared: {}",
                    back.location
                        .as_ref()
                        .is_none_or(|l| l.display_name.is_empty())
                );
                println!(
                    "text kept: {}",
                    back.body
                        .as_ref()
                        .is_some_and(|b| b.content.contains("Safe to delete"))
                );
                if guests {
                    let me = mail.my_address().await?;
                    let guest = |kind: &str| graph::Guest {
                        address: me.clone(),
                        kind: kind.into(),
                    };
                    mail.update_event(&id, &changed, Some(&[guest("Optional")]))
                        .await?;
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    let back = mail.event(&id).await?;
                    println!("guest added: {}", back.attendees.len() == 1);
                    println!(
                        "guest kind kept: {}",
                        back.attendees
                            .first()
                            .is_some_and(|a| a.kind.as_deref() == Some("Optional"))
                    );
                    println!(
                        "title kept after the list: {}",
                        back.subject.as_deref() == Some(changed.subject.as_str())
                    );
                    mail.update_event(&id, &changed, Some(&[])).await?;
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    let back = mail.event(&id).await?;
                    println!("guest removed: {}", back.attendees.is_empty());
                }
                let week = mail
                    .events_in(
                        &source,
                        new.start - Duration::hours(1),
                        new.end + Duration::hours(2),
                    )
                    .await?;
                println!("in the calendar view: {}", week.iter().any(|e| e.id == id));
                Ok::<_, Box<dyn std::error::Error>>(())
            }
            .await;
            mail.delete_event(&id).await?;
            println!("deleted: ok");
            let week = mail
                .events_in(
                    &source,
                    new.start - Duration::hours(1),
                    new.end + Duration::hours(1),
                )
                .await?;
            println!(
                "gone from the calendar view: {}",
                !week.iter().any(|e| e.id == id)
            );
            checks?;
        }
        Command::CalendarFeaturesCheck => {
            use chrono::{Datelike, Duration, Local, TimeZone};

            let mail = graph::OutlookMail::new(session);
            let source = graph::CalendarSource::Default;
            let base = |days: i64, hour: u32| {
                let day = chrono::Utc::now() + Duration::days(days);
                chrono::Utc
                    .with_ymd_and_hms(day.year(), day.month(), day.day(), hour, 0, 0)
                    .single()
                    .ok_or("no such time")
            };
            let blank = |subject: &str, start, end| graph::NewEvent {
                subject: subject.into(),
                start,
                end,
                location: "Selftest room".into(),
                attendees: Vec::new(),
                body: "Created by the selftest. Safe to delete.".into(),
                all_day: false,
                body_changed: false,
                repeat: None,
                reminder: None,
            };
            let mut made: Vec<String> = Vec::new();
            let checks = async {
                // 1. A whole-day event: local midnights, as the form sends them.
                let first = Local::now().date_naive() + Duration::days(4);
                let midnight = |day: chrono::NaiveDate| {
                    Local
                        .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap())
                        .earliest()
                        .map(|t| t.with_timezone(&chrono::Utc))
                        .ok_or("no such midnight")
                };
                let mut whole = blank(
                    "rusty-outlook selftest whole day",
                    midnight(first)?,
                    midnight(first + Duration::days(1))?,
                );
                whole.all_day = true;
                let id = mail.create_event_in(&source, &whole).await?;
                made.push(id.clone());
                println!("whole day: created");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let list = mail
                    .events_in(
                        &source,
                        whole.start - Duration::days(1),
                        whole.end + Duration::days(1),
                    )
                    .await?;
                let back = list.iter().find(|e| e.id == id);
                println!(
                    "whole day: flag kept: {}",
                    back.is_some_and(|e| e.is_all_day)
                );
                println!(
                    "whole day: on one day only: {}",
                    back.is_some_and(|e| e.end.utc() == Some(whole.end))
                );
                if let Some(e) = back {
                    let hours = |a: Option<chrono::DateTime<chrono::Utc>>,
                                 b: chrono::DateTime<chrono::Utc>| {
                        a.map(|a| (a - b).num_minutes() as f64 / 60.0)
                    };
                    println!(
                        "whole day: start off by (hours): {:?}",
                        hours(e.start.utc(), whole.start)
                    );
                    println!(
                        "whole day: end off by (hours): {:?}",
                        hours(e.end.utc(), whole.end)
                    );
                    println!(
                        "whole day: length (hours): {:?}",
                        e.start
                            .utc()
                            .zip(e.end.utc())
                            .map(|(a, b)| (b - a).num_hours())
                    );
                }
                mail.delete_event(&id).await?;
                made.retain(|m| m != &id);
                println!("whole day: deleted");

                // 2. A timed event with a reminder; moved; described.
                let start = base(3, 3)?;
                let mut timed = blank(
                    "rusty-outlook selftest timed",
                    start,
                    start + Duration::minutes(30),
                );
                timed.reminder = Some(10);
                let id = mail.create_event_in(&source, &timed).await?;
                made.push(id.clone());
                println!("timed: created");
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let list = mail
                    .events_in(
                        &source,
                        start - Duration::hours(1),
                        start + Duration::hours(2),
                    )
                    .await?;
                let back = list.iter().find(|e| e.id == id);
                println!(
                    "timed: reminder kept: {}",
                    back.is_some_and(
                        |e| e.is_reminder_on && e.reminder_minutes_before_start == Some(10)
                    )
                );
                mail.reschedule_event(&id, start + Duration::hours(2), start + Duration::hours(3))
                    .await?;
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let detail = mail.event(&id).await?;
                println!(
                    "timed: moved (UTC): {}",
                    detail.start.utc() == Some(start + Duration::hours(2))
                        && detail.end.utc() == Some(start + Duration::hours(3))
                );
                println!(
                    "timed: title, place and text kept by the move: {}",
                    detail.subject.as_deref() == Some(timed.subject.as_str())
                        && detail
                            .location
                            .as_ref()
                            .is_some_and(|l| l.display_name == "Selftest room")
                        && detail
                            .body
                            .as_ref()
                            .is_some_and(|b| b.content.contains("Safe to delete"))
                );
                let mut described = blank(
                    "rusty-outlook selftest timed",
                    start + Duration::hours(2),
                    start + Duration::hours(3),
                );
                described.body = "New description from the selftest".into();
                described.body_changed = true;
                mail.update_event(&id, &described, None).await?;
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let detail = mail.event(&id).await?;
                println!(
                    "timed: description replaced: {}",
                    detail
                        .body
                        .as_ref()
                        .is_some_and(|b| b.content.contains("New description"))
                );
                mail.delete_event(&id).await?;
                made.retain(|m| m != &id);
                println!("timed: deleted");

                // 3. A weekly series of three, from the day after tomorrow.
                let start = base(5, 3)?;
                let mut series = blank(
                    "rusty-outlook selftest series",
                    start,
                    start + Duration::minutes(15),
                );
                series.reminder = Some(5);
                series.repeat = Some(graph::Repeat {
                    every: graph::Every::Week,
                    until: Some(
                        (start + Duration::days(14))
                            .with_timezone(&Local)
                            .date_naive(),
                    ),
                });
                let master = mail.create_event_in(&source, &series).await?;
                made.push(master.clone());
                println!("series: created");
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let (from, to) = (start - Duration::hours(2), start + Duration::days(16));
                let window = || mail.events_in(&source, from, to);
                let occurrences = |list: &[graph::CalendarEvent]| {
                    list.iter()
                        .filter(|e| e.series_master_id.as_deref() == Some(master.as_str()))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                let list = window().await?;
                let mine = occurrences(&list);
                println!("series: occurrences read: {}", mine.len());
                println!(
                    "series: reminder on every occurrence: {}",
                    !mine.is_empty() && mine.iter().all(|e| e.is_reminder_on)
                );
                if let Some(second) = mine.get(1) {
                    mail.delete_event(&second.id).await?;
                    println!("series: one occurrence deleted");
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    let left = occurrences(&window().await?).len();
                    println!("series: occurrences left: {left}");
                }
                mail.delete_event(&master).await?;
                made.retain(|m| m != &master);
                println!("series: whole series deleted by its master id");
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                println!(
                    "series: nothing left: {}",
                    occurrences(&window().await?).is_empty()
                );
                Ok::<_, Box<dyn std::error::Error>>(())
            }
            .await;
            // Whatever happened above, what is still around is deleted.
            for id in made {
                match mail.delete_event(&id).await {
                    Ok(()) => println!("cleanup: deleted a leftover"),
                    Err(error) => println!("cleanup: could not delete a leftover: {error}"),
                }
            }
            checks?;
        }
        Command::OrganizeCheck => {
            let mail = graph::OutlookMail::new(session);
            let wait = || tokio::time::sleep(std::time::Duration::from_secs(4));
            let mut contact_id = None;
            let mut folder_id = None;
            let mut draft_id = None;
            let checks = async {
                // Contacts.
                let mut new = graph::NewContact {
                    name: "rusty-outlook selftest contact".into(),
                    company: "Selftest Ltd".into(),
                    job_title: "Tester".into(),
                    emails: vec!["selftest.contact@example.test".into()],
                    work_phones: vec!["+39 02 000 0001".into()],
                    mobile_phone: "+39 333 000 0001".into(),
                    home_phones: Vec::new(),
                };
                let id = mail.create_contact(&new).await?;
                contact_id = Some(id.clone());
                println!("contact: created, id given: {}", !id.is_empty());
                wait().await;
                let (list, _) = mail.contacts().await?;
                let found = list.iter().find(|c| c.id == id);
                println!("contact: in the list: {}", found.is_some());
                println!(
                    "contact: fields kept: {}",
                    found.is_some_and(|c| c.company == "Selftest Ltd"
                        && c.job_title == "Tester"
                        && c.emails == ["selftest.contact@example.test"]
                        && c.phones.len() == 2)
                );
                new.name = "rusty-outlook selftest contact changed".into();
                new.mobile_phone = String::new();
                new.job_title = String::new();
                mail.update_contact(&id, &new).await?;
                println!("contact: updated");
                wait().await;
                let (list, _) = mail.contacts().await?;
                let found = list.iter().find(|c| c.id == id);
                println!(
                    "contact: name changed, mobile and job title cleared: {}",
                    found.is_some_and(|c| c.name.ends_with("changed")
                        && c.job_title.is_empty()
                        && c.phones.len() == 1)
                );
                mail.delete_contact(&id).await?;
                contact_id = None;
                wait().await;
                let (list, _) = mail.contacts().await?;
                println!("contact: gone: {}", !list.iter().any(|c| c.id == id));

                // Folders.
                let id = mail
                    .create_folder("rusty-outlook selftest folder", None)
                    .await?;
                folder_id = Some(id.clone());
                println!("folder: created, id given: {}", !id.is_empty());
                let folders = mail.folders().await?;
                println!(
                    "folder: in the list: {}",
                    folders
                        .iter()
                        .any(|f| f.id == id && f.display_name == "rusty-outlook selftest folder")
                );
                mail.rename_folder(&id, "rusty-outlook selftest folder renamed")
                    .await?;
                let folders = mail.folders().await?;
                println!(
                    "folder: renamed: {}",
                    folders
                        .iter()
                        .any(|f| f.id == id && f.display_name.ends_with("renamed"))
                );
                // The server's own folders are refused.
                let inbox = mail.inbox_id().await?;
                println!(
                    "folder: the Inbox refuses a rename: {}",
                    mail.rename_folder(&inbox, "x").await.is_err()
                );
                println!(
                    "folder: the Inbox refuses a delete: {}",
                    mail.delete_folder(&inbox).await.is_err()
                );
                mail.delete_folder(&id).await?;
                folder_id = None;
                let folders = mail.folders().await?;
                println!("folder: gone: {}", !folders.iter().any(|f| f.id == id));

                // Categories on a draft.
                let master = mail.master_categories().await?;
                println!("categories: set up by the owner: {}", master.len());
                let me = mail.my_address().await?;
                let draft = graph::NewMail {
                    subject: "rusty-outlook selftest categories".into(),
                    body: "Safe to delete.".into(),
                    html: false,
                    to: vec![me],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    attachments: Vec::new(),
                    thread: None,
                    draft_id: None,
                    save_to_sent: true,
                };
                let id = mail.save_draft(&draft).await?;
                draft_id = Some(id.clone());
                let names: Vec<String> = master
                    .iter()
                    .take(1)
                    .cloned()
                    .chain(["Selftest".to_owned()])
                    .collect();
                mail.set_categories(&id, &names).await?;
                wait().await;
                let back = mail.message(&id).await?;
                println!(
                    "categories: set and read back: {}",
                    back.categories == names
                );
                mail.set_categories(&id, &[]).await?;
                wait().await;
                let back = mail.message(&id).await?;
                println!("categories: cleared: {}", back.categories.is_empty());
                Ok::<_, Box<dyn std::error::Error>>(())
            }
            .await;
            if let Some(id) = contact_id {
                println!(
                    "cleanup: contact {}",
                    mail.delete_contact(&id).await.is_ok()
                );
            }
            if let Some(id) = folder_id {
                println!("cleanup: folder {}", mail.delete_folder(&id).await.is_ok());
            }
            if let Some(id) = draft_id {
                println!(
                    "cleanup: draft {}",
                    mail.move_to(&id, "DeletedItems").await.is_ok()
                );
            }
            checks?;
        }
        Command::MailLongDraft { delete } => {
            let mail = graph::OutlookMail::new(session);
            const SUBJECT: &str = "rusty-outlook selftest long";
            if delete {
                let page = mail.messages("drafts", 50).await?;
                let mut moved = 0;
                for message in page
                    .items
                    .iter()
                    .filter(|m| m.subject.as_deref() == Some(SUBJECT))
                {
                    mail.move_to(&message.id, "DeletedItems").await?;
                    moved += 1;
                }
                println!("drafts moved to Deleted Items: {moved}");
            } else {
                let me = mail.my_address().await?;
                let body = (1..=3200)
                    .map(|n| format!("line {n} of the long selftest body"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let draft = graph::NewMail {
                    subject: SUBJECT.into(),
                    body,
                    html: false,
                    to: vec![me],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    attachments: Vec::new(),
                    thread: None,
                    draft_id: None,
                    save_to_sent: true,
                };
                mail.save_draft(&draft).await?;
                println!("long draft saved: 3200 lines");
            }
        }
        Command::MailSubfolderCheck { wait, delete } => {
            let mail = graph::OutlookMail::new(session);
            const FOLDER: &str = "rusty-outlook selftest sub";
            const SUBJECT: &str = "rusty-outlook selftest subfolder";
            if delete {
                let folders = mail.folders().await?;
                let mut gone = 0;
                for folder in folders.iter().filter(|f| f.display_name == FOLDER) {
                    mail.delete_folder(&folder.id).await?;
                    gone += 1;
                }
                println!("folders deleted: {gone}");
                return Ok(());
            }
            let folder = mail.create_folder(FOLDER, None).await?;
            println!("folder created");
            tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
            let me = mail.my_address().await?;
            mail.send(&graph::NewMail {
                subject: SUBJECT.into(),
                body: "Sent to the mailbox itself by the selftest. Safe to delete.".into(),
                html: false,
                to: vec![me],
                cc: Vec::new(),
                bcc: Vec::new(),
                attachments: Vec::new(),
                thread: None,
                draft_id: None,
                save_to_sent: false,
            })
            .await?;
            println!("mail sent to the mailbox itself");
            let mut moved = false;
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let page = mail.messages("inbox", 10).await?;
                if let Some(message) = page
                    .items
                    .iter()
                    .find(|m| m.subject.as_deref() == Some(SUBJECT))
                {
                    mail.move_to(&message.id, &folder).await?;
                    moved = true;
                    break;
                }
            }
            println!("arrived and moved into the folder: {moved}");
        }
        Command::CalendarRespondCheck => {
            let mail = graph::OutlookMail::new(session);
            let from = chrono::Utc::now();
            let events = mail.events(from, from + chrono::Duration::days(14)).await?;
            let mut found = None;
            for event in events.iter().filter(|event| !event.is_cancelled) {
                let detail = mail.event(&event.id).await?;
                let accepted = detail
                    .response_status
                    .as_ref()
                    .and_then(|status| status.response.as_deref())
                    == Some("Accepted");
                if accepted && detail.is_organizer != Some(true) {
                    found = Some(detail.id);
                    break;
                }
            }
            let Some(id) = found else {
                println!(
                    "no accepted invitation from someone else in the next 14 days: nothing done"
                );
                return Ok(());
            };
            println!("found an accepted invitation");
            mail.respond_with(&id, graph::Rsvp::Accept, false).await?;
            println!("accept without telling the organizer: ok");
            let after = mail.event(&id).await?;
            let answer = after
                .response_status
                .and_then(|status| status.response)
                .unwrap_or_default();
            println!("answer after: {answer}");
            println!("still accepted: {}", answer == "Accepted");
        }
        Command::MailForwardCheck => {
            let mail = graph::OutlookMail::new(session);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let subject = format!("rusty-outlook selftest forward {stamp}");
            let me = mail.my_address().await?;
            let wait_for = |wanted: String| {
                let mail = &mail;
                async move {
                    for _ in 0..12 {
                        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        let found = mail
                            .messages("inbox", 10)
                            .await?
                            .items
                            .into_iter()
                            .find(|m| m.subject.as_deref() == Some(wanted.as_str()));
                        if found.is_some() {
                            return Ok::<_, Box<dyn std::error::Error>>(found);
                        }
                    }
                    Ok(None)
                }
            };
            mail.send(&graph::NewMail {
                subject: subject.clone(),
                body: "Original of the forward check. Safe to delete.".into(),
                to: vec![me.clone()],
                attachments: vec![graph::NewAttachment {
                    name: "selftest.txt".into(),
                    content_type: "text/plain".into(),
                    bytes: SELFTEST_FILE.to_vec(),
                }],
                save_to_sent: false,
                ..Default::default()
            })
            .await?;
            let Some(original) = wait_for(subject.clone()).await? else {
                println!("original did not arrive within 60 s");
                return Ok(());
            };
            let (original_id, _) = mail.headers(&original.id).await?;
            println!(
                "original arrived, has an internet id: {}",
                original_id.is_some()
            );

            // The reply and the forward, both in the thread of the original.
            let thread = |kind| graph::Thread {
                kind,
                message_id: original.id.clone(),
            };
            let reply_subject = format!("Re: {subject}");
            mail.send(&graph::NewMail {
                subject: reply_subject.clone(),
                body: "Reply of the forward check. Safe to delete.".into(),
                to: vec![me.clone()],
                thread: Some(thread(graph::ThreadKind::Reply)),
                save_to_sent: true,
                ..Default::default()
            })
            .await?;
            let forward_subject = format!("Fw: {subject}");
            mail.send(&graph::NewMail {
                subject: forward_subject.clone(),
                body: "Forward of the forward check. Safe to delete.".into(),
                to: vec![me.clone()],
                thread: Some(thread(graph::ThreadKind::Forward)),
                save_to_sent: true,
                ..Default::default()
            })
            .await?;
            println!("reply and forward: accepted");

            let has = |headers: &[(String, String)], name: &str, wanted: Option<&str>| {
                headers.iter().any(|(key, value)| {
                    key.eq_ignore_ascii_case(name) && wanted.is_none_or(|id| value.contains(id))
                })
            };
            if let Some(reply) = wait_for(reply_subject).await? {
                let (_, headers) = mail.headers(&reply.id).await?;
                println!(
                    "reply: same conversation {}, In-Reply-To names the original {}, References names the original {}",
                    reply.conversation_id == original.conversation_id,
                    has(&headers, "In-Reply-To", original_id.as_deref()),
                    has(&headers, "References", original_id.as_deref())
                );
            } else {
                println!("reply did not arrive within 60 s");
            }
            if let Some(forward) = wait_for(forward_subject.clone()).await? {
                let (_, headers) = mail.headers(&forward.id).await?;
                let files = mail.attachments(&forward.id).await?;
                println!(
                    "forward: same conversation {}, carries the original file {}, In-Reply-To present {}, References present {}",
                    forward.conversation_id == original.conversation_id,
                    files
                        .iter()
                        .any(|f| f.is_file() && f.name == "selftest.txt"),
                    has(&headers, "In-Reply-To", None),
                    has(&headers, "References", None)
                );
            } else {
                println!("forward did not arrive within 60 s");
            }
            let left = mail
                .messages("drafts", 50)
                .await?
                .items
                .iter()
                .filter(|m| m.subject.as_deref().is_some_and(|s| s.contains(&subject)))
                .count();
            println!("drafts of this test left in Drafts: {left}");
        }
        Command::MailDraftCheck => {
            let mail = graph::OutlookMail::new(session);
            let subject = format!(
                "rusty-outlook selftest draft {}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs()
            );
            let me = mail.my_address().await?;
            let mut draft = graph::NewMail {
                subject: subject.clone(),
                body: "First text of the draft.".into(),
                html: false,
                to: vec![me.clone()],
                cc: Vec::new(),
                bcc: Vec::new(),
                thread: None,
                draft_id: None,
                attachments: Vec::new(),
                save_to_sent: true,
            };
            let id = mail.save_draft(&draft).await?;
            let first = mail.message(&id).await?;
            println!(
                "saved: is draft {}, to {} address(es), body has the text {}",
                first.is_draft(),
                first.to_recipients.len(),
                first
                    .body
                    .as_ref()
                    .is_some_and(|body| body.content.contains("First text"))
            );
            draft.draft_id = Some(id.clone());
            draft.body = "Second text of the draft.".into();
            draft.cc = vec![me.clone()];
            let same = mail.save_draft(&draft).await?;
            let second = mail.message(&id).await?;
            println!(
                "updated in place: same id {}, body changed {}, cc {} address(es)",
                same == id,
                second
                    .body
                    .as_ref()
                    .is_some_and(|body| body.content.contains("Second text")),
                second.cc_recipients.len()
            );
            mail.send(&draft).await?;
            println!("send of the draft: accepted");
            let mut arrived = false;
            for _ in 0..12 {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let page = mail.messages("inbox", 10).await?;
                arrived = page
                    .items
                    .iter()
                    .any(|m| m.subject.as_deref() == Some(subject.as_str()));
                if arrived {
                    break;
                }
            }
            println!("arrived in the inbox: {arrived}");
            let left = mail
                .messages("drafts", 50)
                .await?
                .items
                .iter()
                .filter(|m| m.subject.as_deref() == Some(subject.as_str()))
                .count();
            println!("drafts of this test left in Drafts: {left}");
        }
        Command::MailSelftest => {
            let mail = graph::OutlookMail::new(session);
            let subject = format!(
                "rusty-outlook selftest {}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs()
            );
            // To, Cc and Bcc are all the account itself, so nothing leaves the mailbox.
            let me = mail.my_address().await?;
            mail.send(&graph::NewMail {
                subject: subject.clone(),
                body: "Automated self-test of rusty-outlook. Safe to delete.".into(),
                html: false,
                to: vec![me.clone()],
                cc: vec![me.clone()],
                bcc: vec![me.clone()],
                thread: None,
                draft_id: None,
                attachments: vec![graph::NewAttachment {
                    name: "selftest.txt".into(),
                    content_type: "text/plain".into(),
                    bytes: SELFTEST_FILE.to_vec(),
                }],
                save_to_sent: false,
            })
            .await?;
            println!("send: accepted");
            let mut found = None;
            for _ in 0..12 {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let page = mail.messages("inbox", 10).await?;
                found = page
                    .items
                    .into_iter()
                    .find(|m| m.subject.as_deref() == Some(subject.as_str()));
                if found.is_some() {
                    break;
                }
            }
            let Some(message) = found else {
                println!("send: message did not arrive within 60 s");
                return Ok(());
            };
            println!("arrived, unread: {}", message.is_read == Some(false));
            let files = mail.attachments(&message.id).await?;
            println!(
                "attachments: {:?}",
                files
                    .iter()
                    .map(|f| (f.is_file(), f.size))
                    .collect::<Vec<_>>()
            );
            if let Some(file) = files.iter().find(|file| file.is_file()) {
                let bytes = mail.attachment_bytes(&message.id, &file.id).await?;
                println!("attachment bytes identical: {}", bytes == SELFTEST_FILE);
            }
            for read in [true, false, true] {
                mail.mark_read(&message.id, read).await?;
                let now = mail.message(&message.id).await?.is_read;
                println!("mark_read({read}) -> server says {now:?}");
            }
            for flagged in [true, false] {
                mail.set_flag(&message.id, flagged).await?;
                let now = mail.message(&message.id).await?.is_flagged();
                println!("set_flag({flagged}) -> server says {now}");
            }
            // A reply in the thread, again to the account itself: it must land in the same
            // conversation, and the server's draft must not be left behind in Drafts.
            let reply_subject = format!("Re: {subject}");
            mail.send(&graph::NewMail {
                subject: reply_subject.clone(),
                body: "Automated reply of rusty-outlook selftest. Safe to delete.".into(),
                to: vec![me],
                thread: Some(graph::Thread {
                    kind: graph::ThreadKind::Reply,
                    message_id: message.id.clone(),
                }),
                save_to_sent: true,
                ..Default::default()
            })
            .await?;
            println!("reply: accepted");
            let mut reply = None;
            for _ in 0..12 {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                reply = mail
                    .messages("inbox", 10)
                    .await?
                    .items
                    .into_iter()
                    .find(|m| m.subject.as_deref() == Some(reply_subject.as_str()));
                if reply.is_some() {
                    break;
                }
            }
            match reply {
                Some(reply) => println!(
                    "reply arrived, same conversation: {}",
                    reply.conversation_id.is_some()
                        && reply.conversation_id == message.conversation_id
                ),
                None => println!("reply did not arrive within 60 s"),
            }
            let drafts = mail.messages("drafts", 10).await?;
            println!(
                "drafts left behind: {}",
                drafts
                    .items
                    .iter()
                    .filter(|m| m.subject.as_deref() == Some(reply_subject.as_str()))
                    .count()
            );
            println!(
                "test message left in the inbox, subject starts with 'rusty-outlook selftest'"
            );
        }
        Command::MailFolders => {
            for folder in graph::OutlookMail::new(session).folders().await? {
                println!(
                    "{:<24} unread {:>5} total {:>6}",
                    folder.display_name, folder.unread_item_count, folder.total_item_count
                );
            }
        }
        Command::MailInbox => {
            let page = graph::OutlookMail::new(session)
                .messages("inbox", 50)
                .await?;
            let unread = page
                .items
                .iter()
                .filter(|m| m.is_read == Some(false))
                .count();
            println!(
                "first page: {} messages, {unread} unread, more pages: {}",
                page.items.len(),
                page.next_link.is_some()
            );
        }
        Command::MailImageCheck => {
            let mail = graph::OutlookMail::new(session);
            let page = mail.messages("inbox", 30).await?;
            let (mut html, mut with_images) = (0, 0);
            // cid (picture sent along), https, http, data, anything else
            let mut kinds = [0usize; 5];
            let mut inline_files = 0;
            let mut cid_matched = 0;
            for item in &page.items {
                let message = mail.message(&item.id).await?;
                let Some(body) = message.body else { continue };
                if !body.content_type.eq_ignore_ascii_case("html") {
                    continue;
                }
                html += 1;
                let lower = body.content.to_lowercase();
                let mut found = false;
                for tag in lower.split("<img").skip(1) {
                    found = true;
                    let tag = tag.split('>').next().unwrap_or_default();
                    let src = tag.split("src=").nth(1).unwrap_or_default();
                    let src = src.trim_start_matches(['"', '\'']);
                    let at = if src.starts_with("cid:") {
                        0
                    } else if src.starts_with("https://") {
                        1
                    } else if src.starts_with("http://") {
                        2
                    } else if src.starts_with("data:") {
                        3
                    } else {
                        4
                    };
                    kinds[at] += 1;
                }
                if found {
                    with_images += 1;
                    if message.has_attachments == Some(true) || lower.contains("cid:") {
                        let files = mail.attachments(&item.id).await?;
                        for file in files.iter().filter(|file| file.is_inline) {
                            inline_files += 1;
                            if let Ok((Some(id), _)) =
                                mail.attachment_file(&item.id, &file.id).await
                                && body
                                    .content
                                    .contains(&format!("cid:{}", id.trim_matches(['<', '>'])))
                            {
                                cid_matched += 1;
                            }
                        }
                    }
                }
            }
            println!(
                "{} messages, {html} html, {with_images} with <img>; img src: cid {}, https {}, http {}, data {}, other {}; inline attachments {inline_files}, of which found by ContentId in a body: {cid_matched}",
                page.items.len(),
                kinds[0],
                kinds[1],
                kinds[2],
                kinds[3],
                kinds[4]
            );
        }
        Command::MailHtmlDump { subject, out } => {
            let mail = graph::OutlookMail::new(session);
            let items = mail.search(&subject).await?;
            let wanted = subject.to_lowercase();
            let found = items.iter().find(|item| {
                [&item.subject, &item.body_preview].iter().any(|text| {
                    text.as_deref()
                        .is_some_and(|t| t.to_lowercase().contains(&wanted))
                })
            });
            let body = match found {
                Some(item) => mail.message(&item.id).await?.body,
                None => None,
            };
            println!("found: {}", body.is_some());
            if let Some(body) = body {
                std::fs::write(&out, body.content)?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// The file `mail-selftest` attaches and then reads back.
const SELFTEST_FILE: &[u8] = b"rusty-outlook selftest attachment\n";

#[tokio::main]
async fn main() -> ExitCode {
    match run(Arguments::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

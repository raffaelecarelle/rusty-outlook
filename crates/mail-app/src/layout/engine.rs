//! Il motore di layout: una pagina isolata del browser gestito (script spenti, rete bloccata)
//! a cui si dà l'HTML di una mail e da cui si legge lo snapshot del layout.

use std::future::Future;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::Layout;
use super::snapshot::{STYLES, parse};

/// Quanto aspettare la risposta a un comando del browser.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Quanto aspettare il browser per un singolo layout.
const RENDER_TIMEOUT: Duration = Duration::from_secs(3);

/// Chi aspetta il layout subito (la mail aperta) passa avanti a chi lo prepara in anticipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Now,
    Near,
}

pub(super) struct Job {
    pub key: String,
    pub html: String,
    pub width: u32,
    pub priority: Priority,
    pub reply: oneshot::Sender<Result<Layout, String>>,
}

/// I lavori in attesa: `Now` prima, il più recente per primo; poi `Near`, il più vecchio per
/// primo. Una richiesta nuova con la stessa chiave sostituisce quella in attesa.
#[derive(Default)]
pub(super) struct Queue {
    jobs: Vec<Job>,
}

impl Queue {
    pub fn push(&mut self, job: Job) {
        if let Some(at) = self.jobs.iter().position(|old| old.key == job.key) {
            let old = self.jobs.remove(at);
            let _ = old.reply.send(Err("superseded".into()));
        }
        self.jobs.push(job);
    }

    pub fn pop(&mut self) -> Option<Job> {
        let at = self
            .jobs
            .iter()
            .rposition(|job| job.priority == Priority::Now)
            .or_else(|| (!self.jobs.is_empty()).then_some(0))?;
        Some(self.jobs.remove(at))
    }
}

/// Perché un'impaginazione è fallita: per colpa di quella mail (troppo lenta, snapshot
/// illeggibile) o perché la pagina o il browser non rispondono.
pub(super) enum Failure {
    Job(String),
    Page(String),
}

/// Una pagina che sa impaginare una mail.
pub(super) trait Page {
    fn render(&mut self, html: &str, width: u32) -> impl Future<Output = Result<Layout, Failure>>;
}

/// Chi sa aprire una pagina nuova.
pub(super) trait Opener {
    type P: Page;
    fn open(&self) -> impl Future<Output = Result<Self::P, String>>;
}

/// Serve i lavori finché il canale è aperto. Se la pagina fallisce, la riapre una volta e
/// riprova; se fallisce ancora il motore resta spento (ogni lavoro riceve un errore). Una mail
/// che fallisce da sola (`Failure::Job`) non spegne il motore: ha il suo errore e la pagina si
/// riapre per la prossima. I lavori che nessuno aspetta più si saltano.
pub(super) async fn serve<O: Opener>(opener: O, mut jobs: mpsc::UnboundedReceiver<Job>) {
    let mut queue = Queue::default();
    let mut page: Option<O::P> = None;
    let mut off = false;
    loop {
        if queue.jobs.is_empty() {
            match jobs.recv().await {
                Some(job) => queue.push(job),
                None => return,
            }
        }
        while let Ok(job) = jobs.try_recv() {
            queue.push(job);
        }
        let Some(job) = queue.pop() else { continue };
        if job.reply.is_closed() {
            continue;
        }
        if off {
            let _ = job.reply.send(Err("layout engine off".into()));
            continue;
        }
        let mut answer = Err("no page".to_owned());
        let mut alone = false;
        for _ in 0..2 {
            if page.is_none() {
                match opener.open().await {
                    Ok(opened) => page = Some(opened),
                    Err(error) => {
                        answer = Err(error);
                        continue;
                    }
                }
            }
            let rendered = page.as_mut().unwrap().render(&job.html, job.width).await;
            match rendered {
                Ok(layout) => {
                    answer = Ok(layout);
                    break;
                }
                Err(Failure::Job(error)) => {
                    // Colpa della mail: niente nuovo tentativo, niente motore spento.
                    answer = Err(error);
                    page = None;
                    alone = true;
                    break;
                }
                Err(Failure::Page(error)) => {
                    answer = Err(error);
                    page = None;
                }
            }
        }
        off = answer.is_err() && !alone;
        let _ = job.reply.send(answer);
    }
}

/// Il motore: un thread con la sua pagina del browser; `layout` mette in coda un lavoro.
pub struct LayoutEngine {
    jobs: mpsc::UnboundedSender<Job>,
}

impl LayoutEngine {
    /// `endpoint` è l'indirizzo di debug del browser, per esempio `http://127.0.0.1:9335`.
    pub fn start(endpoint: String) -> LayoutEngine {
        let (jobs, receiver) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("mail-layout".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(serve(ChromeOpener { endpoint }, receiver));
            })
            .ok();
        LayoutEngine { jobs }
    }

    /// Chiede il layout di `html` alla larghezza `width`. Una richiesta più nuova con la stessa
    /// `key` rende `Err("superseded")` a quella ancora in attesa.
    pub fn layout(
        &self,
        key: &str,
        html: String,
        width: u32,
        priority: Priority,
    ) -> oneshot::Receiver<Result<Layout, String>> {
        let (reply, answer) = oneshot::channel();
        let job = Job {
            key: key.to_owned(),
            html,
            width,
            priority,
            reply,
        };
        if let Err(failed) = self.jobs.send(job) {
            let _ = failed.0.reply.send(Err("layout engine stopped".into()));
        }
        answer
    }
}

/// L'indirizzo di debug del browser del motore: `RUSTY_OUTLOOK_LAYOUT_ENDPOINT` o, di norma,
/// quello del browser gestito dall'app.
pub fn endpoint() -> String {
    std::env::var("RUSTY_OUTLOOK_LAYOUT_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:9335".to_owned())
}

struct ChromeOpener {
    endpoint: String,
}

impl Opener for ChromeOpener {
    type P = ChromePage;

    async fn open(&self) -> Result<ChromePage, String> {
        ChromePage::open(&self.endpoint)
            .await
            .map_err(|error| error.to_string())
    }
}

/// Una pagina in un contesto del browser a parte: niente cookie, niente script, niente rete.
/// Un comando al browser con un tempo massimo, così una pagina che non risponde non blocca il motore.
async fn call(tab: &session::TabControl, method: &str, params: Value) -> session::Result<Value> {
    tokio::time::timeout(CALL_TIMEOUT, tab.call(method, params))
        .await
        .map_err(|_| session::Error::Cdp(format!("{method} timed out")))?
}

struct ChromePage {
    page: session::TabControl,
    frame: String,
    /// Tiene aperto il collegamento al browser: chiuso lui, il contesto sparisce.
    _browser: session::TabControl,
}

impl ChromePage {
    async fn open(endpoint: &str) -> session::Result<ChromePage> {
        let browser_url = session::browser_websocket(endpoint).await?;
        let browser = session::open_tab(&browser_url).await?;
        let context = call(
            &browser,
            "Target.createBrowserContext",
            json!({"disposeOnDetach": true}),
        )
        .await?;
        let target = call(
            &browser,
            "Target.createTarget",
            json!({"url": "about:blank", "browserContextId": context["browserContextId"]}),
        )
        .await?;
        let id = target["targetId"].as_str().unwrap_or_default();
        let base = browser_url.split("/devtools/").next().unwrap_or_default();
        let page = session::open_tab(&format!("{base}/devtools/page/{id}")).await?;
        call(&page, "Page.enable", json!({})).await?;
        call(
            &page,
            "Emulation.setScriptExecutionDisabled",
            json!({"value": true}),
        )
        .await?;
        call(&page, "Network.enable", json!({})).await?;
        call(
            &page,
            "Network.setBlockedURLs",
            json!({"urls": ["http://*", "https://*", "ftp://*", "ws://*", "wss://*", "file://*"]}),
        )
        .await?;
        let tree = call(&page, "Page.getFrameTree", json!({})).await?;
        let frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok(ChromePage {
            page,
            frame,
            _browser: browser,
        })
    }

    async fn snapshot(&self, html: &str, width: u32) -> session::Result<Value> {
        call(
            &self.page,
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": 900, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        call(
            &self.page,
            "Page.setDocumentContent",
            json!({"frameId": self.frame, "html": html}),
        )
        .await?;
        call(
            &self.page,
            "DOMSnapshot.captureSnapshot",
            json!({"computedStyles": STYLES, "includePaintOrder": true}),
        )
        .await
    }
}

impl Page for ChromePage {
    async fn render(&mut self, html: &str, width: u32) -> Result<Layout, Failure> {
        let snapshot = tokio::time::timeout(RENDER_TIMEOUT, self.snapshot(html, width))
            .await
            .map_err(|_| Failure::Job("layout timed out".to_owned()))?
            .map_err(|error| Failure::Page(error.to_string()))?;
        parse(&snapshot, width as f32).map_err(Failure::Job)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::layout::Item;

    fn job(
        key: &str,
        html: &str,
        priority: Priority,
    ) -> (Job, oneshot::Receiver<Result<Layout, String>>) {
        let (reply, answer) = oneshot::channel();
        (
            Job {
                key: key.into(),
                html: html.into(),
                width: 620,
                priority,
                reply,
            },
            answer,
        )
    }

    #[test]
    fn a_newer_request_for_the_same_key_supersedes_the_older() {
        let mut queue = Queue::default();
        let (first, mut first_answer) = job("a", "uno", Priority::Now);
        let (second, _second_answer) = job("a", "due", Priority::Now);
        queue.push(first);
        queue.push(second);
        assert_eq!(
            first_answer.try_recv().unwrap(),
            Err("superseded".to_owned())
        );
        assert_eq!(queue.pop().map(|job| job.html), Some("due".to_owned()));
        assert!(queue.pop().is_none());
    }

    #[test]
    fn a_request_with_now_priority_runs_before_near_ones() {
        let mut queue = Queue::default();
        let mut keep = vec![];
        for (key, priority) in [
            ("a", Priority::Near),
            ("b", Priority::Near),
            ("c", Priority::Now),
        ] {
            let (job, answer) = job(key, key, priority);
            queue.push(job);
            keep.push(answer);
        }
        let order: Vec<String> = std::iter::from_fn(|| queue.pop().map(|job| job.key)).collect();
        assert_eq!(order, ["c", "a", "b"]);
    }

    struct FakePage {
        fail: bool,
        renders: Rc<Cell<u32>>,
    }

    impl Page for FakePage {
        async fn render(&mut self, html: &str, width: u32) -> Result<Layout, Failure> {
            self.renders.set(self.renders.get() + 1);
            if html == "bad" {
                return Err(Failure::Job("this mail cannot be laid out".into()));
            }
            if self.fail {
                return Err(Failure::Page("protocol error".into()));
            }
            Ok(Layout {
                width: width as f32,
                ..Layout::default()
            })
        }
    }

    struct FakeOpener {
        fail: bool,
        opened: Rc<RefCell<u32>>,
        renders: Rc<Cell<u32>>,
    }

    impl Opener for FakeOpener {
        type P = FakePage;
        async fn open(&self) -> Result<FakePage, String> {
            *self.opened.borrow_mut() += 1;
            Ok(FakePage {
                fail: self.fail,
                renders: self.renders.clone(),
            })
        }
    }

    fn run(opener: FakeOpener, jobs: Vec<Job>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (sender, receiver) = mpsc::unbounded_channel();
        for job in jobs {
            sender.send(job).unwrap();
        }
        drop(sender);
        runtime.block_on(serve(opener, receiver));
    }

    #[test]
    fn a_failing_page_is_restarted_once_then_the_engine_stays_off() {
        let opened = Rc::new(RefCell::new(0));
        let renders = Rc::new(Cell::new(0));
        let (first, mut first_answer) = job("a", "x", Priority::Now);
        let (second, mut second_answer) = job("b", "y", Priority::Now);
        run(
            FakeOpener {
                fail: true,
                opened: opened.clone(),
                renders: renders.clone(),
            },
            vec![first, second],
        );
        // La coda prende prima la più recente (b): fallisce, la pagina si riapre una volta e
        // riprova; poi il motore resta spento e a non tocca più il browser.
        assert!(second_answer.try_recv().unwrap().is_err());
        assert_eq!(
            first_answer.try_recv().unwrap(),
            Err("layout engine off".to_owned())
        );
        assert_eq!(*opened.borrow(), 2);
        assert_eq!(renders.get(), 2);
    }

    #[test]
    fn a_mail_that_fails_alone_does_not_turn_the_engine_off() {
        let opened = Rc::new(RefCell::new(0));
        let renders = Rc::new(Cell::new(0));
        let (good, mut good_answer) = job("a", "x", Priority::Now);
        let (bad, mut bad_answer) = job("b", "bad", Priority::Now);
        run(
            FakeOpener {
                fail: false,
                opened: opened.clone(),
                renders,
            },
            vec![good, bad],
        );
        // Il più recente (b) è il brutto: fallisce da solo, poi a si impagina lo stesso.
        assert!(bad_answer.try_recv().unwrap().is_err());
        assert!(good_answer.try_recv().unwrap().is_ok());
    }

    #[test]
    fn a_request_nobody_waits_for_is_not_rendered() {
        let renders = Rc::new(Cell::new(0));
        let (gone, gone_answer) = job("a", "x", Priority::Near);
        drop(gone_answer);
        let (wanted, mut wanted_answer) = job("b", "y", Priority::Now);
        run(
            FakeOpener {
                fail: false,
                opened: Rc::new(RefCell::new(0)),
                renders: renders.clone(),
            },
            vec![gone, wanted],
        );
        assert!(wanted_answer.try_recv().unwrap().is_ok());
        assert_eq!(renders.get(), 1);
    }

    #[test]
    fn a_healthy_page_answers_every_request() {
        let opened = Rc::new(RefCell::new(0));
        let renders = Rc::new(Cell::new(0));
        let (first, mut first_answer) = job("a", "x", Priority::Now);
        let (second, mut second_answer) = job("b", "y", Priority::Near);
        run(
            FakeOpener {
                fail: false,
                opened: opened.clone(),
                renders,
            },
            vec![first, second],
        );
        assert_eq!(first_answer.try_recv().unwrap().unwrap().width, 620.);
        assert!(second_answer.try_recv().unwrap().is_ok());
        assert_eq!(*opened.borrow(), 1);
    }

    /// Un Chromium vero su una porta di prova, con un profilo temporaneo; fermato alla fine
    /// dal suo handle (è il processo avviato qui).
    struct Chrome {
        child: std::process::Child,
        profile: std::path::PathBuf,
    }

    const PORT: u16 = 9444;

    impl Chrome {
        fn start() -> Chrome {
            let binary = std::env::var("RUSTY_OUTLOOK_TEST_BROWSER")
                .unwrap_or_else(|_| "/usr/bin/microsoft-edge".into());
            let profile = std::env::temp_dir()
                .join(format!("rusty-outlook-layout-test-{}", std::process::id()));
            let child = std::process::Command::new(binary)
                .args(["--headless=new", "--disable-gpu", "--no-first-run"])
                .arg(format!("--remote-debugging-port={PORT}"))
                .arg(format!("--user-data-dir={}", profile.display()))
                .arg("about:blank")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("start the test browser");
            let chrome = Chrome { child, profile };
            for _ in 0..100 {
                if ready() {
                    return chrome;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("the test browser did not answer on port {PORT}");
        }

        fn engine(&self) -> LayoutEngine {
            LayoutEngine::start(format!("http://127.0.0.1:{PORT}"))
        }
    }

    impl Drop for Chrome {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.profile);
        }
    }

    fn ready() -> bool {
        use std::io::{Read, Write};
        let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", PORT)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let request = format!("GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\n\r\n");
        let _ = stream.write_all(request.as_bytes());
        let mut buffer = [0u8; 4096];
        let read = stream.read(&mut buffer).unwrap_or(0);
        String::from_utf8_lossy(&buffer[..read]).contains("webSocketDebuggerUrl")
    }

    fn lay_out(engine: &LayoutEngine, key: &str, html: &str, width: u32) -> Layout {
        engine
            .layout(key, html.to_owned(), width, Priority::Now)
            .blocking_recv()
            .expect("answer")
            .expect("layout")
    }

    const CARD: &str = "<body style=\"margin:0;background:#f4f8ff\"><div style=\"width:600px;margin:0 auto;background:#fff\"><div style=\"background:#e8f1ff;border-radius:16px;padding:10px\"><p>Affected</p><a href=\"https://example.com/x\">Update</a></div></div></body>";

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn real_page_lays_out_a_card() {
        let chrome = Chrome::start();
        let engine = chrome.engine();
        let first = lay_out(&engine, "a", CARD, 620);
        assert!(
            first
                .items
                .iter()
                .any(|item| matches!(item, Item::Box { radii, .. } if radii[0] == 16.))
        );
        assert!(
            first
                .items
                .iter()
                .any(|item| matches!(item, Item::Text { text, .. } if text == "Affected"))
        );
        assert!(first.items.iter().any(
            |item| matches!(item, Item::Link { href, .. } if href == "https://example.com/x")
        ));
        let started = std::time::Instant::now();
        lay_out(&engine, "b", CARD, 620);
        let elapsed = started.elapsed();
        println!("second layout: {elapsed:?}");
        assert!(elapsed < Duration::from_millis(200), "{elapsed:?}");
    }

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn inline_runs_keep_the_space_between_them() {
        let chrome = Chrome::start();
        let engine = chrome.engine();
        let html = "<p>this is <b>HTML</b> mail with <i>formatting</i> and more</p>";
        let layout = lay_out(&engine, "a", html, 620);
        let texts: Vec<(f32, f32, &str)> = layout
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Text { rect, text, .. } => Some((rect.x, rect.w, text.as_str())),
                _ => None,
            })
            .collect();
        println!("{texts:?}");
        // Whatever the boxes are, the line read back has every space.
        assert_eq!(
            layout.plain_text(),
            "this is HTML mail with formatting and more"
        );
    }

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn resize_relayouts() {
        let chrome = Chrome::start();
        let engine = chrome.engine();
        let narrow = lay_out(&engine, "a", CARD, 620);
        let wide = lay_out(&engine, "a", CARD, 760);
        assert_eq!((narrow.width, wide.width), (620., 760.));
        let background_width = |layout: &Layout| {
            layout.items.iter().find_map(|item| match item {
                Item::Box {
                    rect,
                    background: Some(c),
                    ..
                } if c.r == 244 => Some(rect.w),
                _ => None,
            })
        };
        assert_eq!(background_width(&narrow), Some(620.));
        assert_eq!(background_width(&wide), Some(760.));
    }

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn a_data_picture_without_size_keeps_its_natural_size() {
        let chrome = Chrome::start();
        let engine = chrome.engine();
        let html =
            format!("<body style=\"margin:0\"><img src=\"data:image/png;base64,{PNG}\"></body>");
        let layout = lay_out(&engine, "a", &html, 620);
        let size = layout.items.iter().find_map(|item| match item {
            Item::Image { rect, .. } => Some((rect.w, rect.h)),
            _ => None,
        });
        assert_eq!(size, Some((40., 30.)));
    }

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn a_prepared_mail_keeps_its_looks_under_the_policy() {
        let html = format!(
            "<style>.card{{width:600px;margin:0 auto;background:#e8f1ff;border-radius:16px}}\
             @media (max-width:480px){{.card{{width:100px}}}}</style>\
             <div class=card style=\"padding:10px\"><p>Ciao</p>\
             <img src=\"cid:logo\"></div>"
        );
        let images = std::collections::HashMap::from([(
            "cid:logo".to_owned(),
            format!("data:image/png;base64,{PNG}"),
        )]);
        let prepared = crate::prepare::prepare("HTML", &html, &images).unwrap();
        let chrome = Chrome::start();
        let engine = chrome.engine();
        let layout = lay_out(&engine, "a", &prepared, 620);
        let card = layout.items.iter().find_map(|item| match item {
            Item::Box { rect, radii, .. } if radii[0] == 16. => Some(rect.w),
            _ => None,
        });
        // 600 px of content and 10 px of padding on each side.
        assert_eq!(card, Some(620.));
        assert!(
            layout
                .items
                .iter()
                .any(|item| matches!(item, Item::Image { rect, .. } if rect.w == 40.))
        );
    }

    /// Impagina l'HTML dato con un ascoltatore locale a guardia: rende le richieste arrivate.
    fn spied_requests(html: impl Fn(&str) -> String) -> Vec<String> {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let spy = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let chrome = Chrome::start();
        let engine = chrome.engine();
        lay_out(&engine, "a", &html(&spy), 620);
        std::thread::sleep(Duration::from_millis(500));
        let mut seen = vec![];
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let mut buffer = [0u8; 512];
            let read = stream.read(&mut buffer).unwrap_or(0);
            seen.push(
                String::from_utf8_lossy(&buffer[..read])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned(),
            );
        }
        seen
    }

    /// Ciò che una mail ostile cerca di far scaricare, a parte i frame.
    fn hostile_parts(spy: &str) -> String {
        format!(
            "<link rel=stylesheet href=\"{spy}/l\"><style>@import url({spy}/b); .x{{background:url({spy}/c)}}</style>\
             <body><img src=\"{spy}/a\"><div class=x style=\"background:url({spy}/d);height:20px\">x</div>\
             <script>fetch('{spy}/e')</script>"
        )
    }

    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn hostile_html_makes_no_request() {
        let seen = spied_requests(|spy| hostile_parts(spy));
        assert!(
            seen.iter().all(|line| line.is_empty()),
            "the page sent requests: {seen:?}"
        );
    }

    /// I frame di un altro sito non passano dal blocco della pagina: li ferma la policy del
    /// guscio che `prepare` mette in testa a ogni mail.
    #[test]
    #[ignore = "needs a Chromium on port 9444"]
    fn frames_are_stopped_by_the_shell_policy() {
        let seen = spied_requests(|spy| {
            format!(
                "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\">{}<iframe src=\"{spy}/f\"></iframe>",
                hostile_parts(spy)
            )
        });
        assert!(
            seen.iter().all(|line| line.is_empty()),
            "the page sent requests: {seen:?}"
        );
    }

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAeCAIAAADRv8uKAAAAK0lEQVR4nO3NMQ0AAAgDsElBGlKRhgw4mvRvqudExGKxWCwWi8VisVj8N15TRNxMrwvyGwAAAABJRU5ErkJggg==";
}

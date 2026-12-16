# Rusty Outlook: analisi di rusty-teams e piano di port

Base: `danieldaeschle/rusty-teams` v0.10.1, commit `066eb32`, licenza MIT (il fork deve mantenere il file LICENSE e l'avviso di copyright).

## 1. Cos'è rusty-teams

Client Teams nativo in Rust (UI GPUI), Windows/Linux/macOS. Non usa una app registration: fa il login in una pagina web nascosta di Teams e prende i token MSAL da quella pagina.

- Workspace con 16 crate in `crates/`, circa 420k righe (più `vendor/`, fork patchati di gpui, libwebrtc, nokhwa).
- Windows: WebView2 incorporato (`crates/webview`). Linux/macOS: Chrome/Firefox headless con profilo proprio, pilotato via CDP o WebDriver BiDi (`crates/browser`).
- `crates/session`: trait `Transport`, `Session`, e `assets/fetch.js`, che gira dentro la pagina, pesca il token giusto dalla cache MSAL (localStorage) o lo rinnova con il refresh token. Rust poi spedisce le richieste HTTP da sé (`native_http`) con quel bearer. I token restano solo in memoria.
- `crates/graph`: client Microsoft Graph tipizzato (batch, paging).
- `crates/chatsvc`: servizi interni Teams (Trouter realtime, pin, cartelle, calendario MT).
- `crates/store`: cache SQLite + FTS5. `crates/core`: sync engine. `crates/app-state`: stato che la UI legge/scrive. `crates/app`: finestre GPUI.
- Estranei a un client mail: `calling` (54k righe, libwebrtc), `chatsvc`, `app-call-model`, `mcp`/`agents` (utili ma opzionali).

## 2. Fatto chiave per il fork

`session` è già generico: `SessionConfig.apps: &'static [App]` decide a quale web app Microsoft si aggancia. `App::Outlook` **esisteva già** ed è stato rimosso nel commit `380b9297` (13 nov 2026), con questi valori:

| Campo | Valore |
|---|---|
| origins | `https://outlook.office.com`, `https://outlook.cloud.microsoft` |
| start_url | `https://outlook.cloud.microsoft/mail/` |
| park_url | `https://outlook.cloud.microsoft/owa/favicon.ico` |

Rimosso da `crates/session`, `crates/browser` (`targets.rs`, `launch`) e `crates/webview`. Il `git show 380b9297` è il punto di partenza: si re-introduce invece di riscrivere. `browser/targets.rs` oggi chiude le schede Outlook (`RETIRED_HOSTS`): va invertito.

`docs/research/internal-endpoints.md` conferma che il lavoro con token da pagina Outlook era già in uso come seconda sorgente token.

## 3. Cosa riusare, cosa cambiare, cosa togliere

| Crate | Azione |
|---|---|
| `session`, `browser`, `webview` | Riusare. Reintrodurre `App::Outlook`, `SessionConfig::for_outlook()`, host Outlook in `targets.rs`. |
| `graph` | Riusare `client.rs`, `page.rs`, `error.rs`, `urls.rs`. Aggiungere modulo `mail.rs` (messages, mailFolders, delta, attachments, sendMail, categories) e URL relativi. `mailbox.rs` (working hours) resta. |
| `store` | Riusare infrastruttura e FTS5. Nuove migration: `mail_folders`, `messages_mail`, `attachments`, `outbox_mail`, `sync_state` per delta token. |
| `core` | Scrivere un `MailSyncEngine` (delta per cartella) al posto di `SyncEngine` chat. Tenere `draft`, `markdown` dove utili. |
| `app-base`, `app-ui-kit` | Riusare tema, i18n, updater, widget. |
| `app-state`, `app` | Riscrivere: sidebar cartelle, lista messaggi, lettura (HTML sanitizzato), composer, ricerca, impostazioni. Il calendario Outlook c'è già (`chatsvc/calendar`, `outlook_calendar_sync.rs`, `share_outlook.rs`): spostarlo come seconda scheda. |
| `calling`, `chatsvc` (chat), `app-call-model`, `vendor/webrtc-sys`, `libwebrtc`, `nokhwa*` | Rimuovere. Sono la parte più pesante da compilare (libwebrtc, clang 21). |
| `mcp`, `agents` | Opzionali, tenerli: "agente propone risposta, l'utente invia" si applica bene alla mail. |

Rimuovere calling riduce molto tempo e dipendenze di build (niente libwebrtc, PipeWire, VA-API).

## 4. Vincoli tecnici da verificare (non verificati qui)

1. **Scope dei token. VERIFICATO (16 dic 2026, account di test).** La cache MSAL della pagina Outlook contiene token per l'audience `https://outlook.office.com` (tra gli altri `Mail.ReadWrite`, `Mail.Send`, `MailboxSettings.ReadWrite`, `Calendars.ReadWrite`, `OWA.AccessAsUser.All`), client id OWA, nessuno per `graph.microsoft.com`. Graph rifiuta `Mail.ReadWrite` per quel client ("not granted"). Si usa quindi l'API REST di Outlook `https://outlook.office.com/api/v2.0` (chiavi PascalCase): cartelle, pagina messaggi, body e delta (`Prefer: odata.track-changes`) provati dal vivo. Provati anche `send` (mail a se stessi, arrivata in meno di 5 s) e `mark_read` (il server conferma il flag). Non provata: forma di una cancellazione nel delta. Comandi: `teams-probe scopes | mail-folders | mail-inbox | rest-get <path>` (vedi `--endpoint`; la 9222 può essere già occupata da un altro browser).
2. **Realtime.** Teams ha il socket Trouter. Per la mail non c'è equivalente semplice: partire con delta query a intervalli (60 s), eventualmente notifiche push OWA in seguito.
3. **HTML della mail.** Serve sanitizzazione (niente script, immagini remote bloccate di default, link tracciati). Teams non ha questo problema in questa forma: è codice nuovo e sensibile alla sicurezza.
4. **Termini d'uso.** È un client non ufficiale che usa i token della web app, come rusty-teams. Per un uso a lungo termine meglio una app registration propria (Graph ufficiale, `Mail.ReadWrite` delegato) come fallback; `GUARDRAILS.md` stesso la cita come strada futura.
5. **Policy del repo upstream.** `AGENTS.md` e `CONTRIBUTING.md` regolano i PR verso upstream (gate CI, issue accettata). Non valgono per un fork separato, ma contengono convenzioni utili (formato commit, `cargo fmt` per singolo file, mai `--all`).

## 5. Ambiente di build

Servono Rust (edition 2024), clang 21+, mold e le librerie elencate in README. Su questa macchina `cargo`, `rustc`, `clang`, `mold` non sono installati. Senza toolchain nessuna modifica è stata compilata.

## 6. Piano a fette

1. Fork + rimozione `calling`/webrtc dal workspace, la build deve restare verde.
2. Reintrodurre `App::Outlook` e login: `cargo run -p cli` (`teams-probe`) legge `/me` con un token Outlook.
3. `graph::mail` + test su JSON catturati (fixture sintetiche, mai dati reali).
4. Migration `store` e `MailSyncEngine` con delta.
5. UI minima: cartelle, lista, lettura plain-text. Poi HTML sanitizzato, composer, ricerca, calendario.
6. Demo mode (`--demo`) con dati finti, come upstream.

## 7. Stato (16 dic 2026)

- Fatto: `App::Outlook` reintrodotto in `session` (`SessionConfig::for_outlook()`) e `browser` (`OUTLOOK_APPS`); i tab Outlook non vengono più chiusi. Test di `session` e `browser` verdi, `graph` compila.
- Build locale senza clang/mold: `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc RUSTFLAGS="" cargo test -p session`.
- Non verificato: `webview` e `app` (servono `libasound2-dev` e il resto delle librerie del README, richiedono sudo). Il codice `cfg(windows)` non è compilato.
- Fetta 1 fatta: `app-base` non dipende più da `calling` (rimossa `share_geometry`, usata solo dall'overlay di `app`); `calling`, `app-call-model`, `app-state`, `app` sono esclusi dal workspace (restano su disco da portare/riscrivere). `cargo check --workspace --tests` verde senza libwebrtc; test di session, browser, graph, store, app-base, webview verdi. Librerie di sistema installate; mold/sccache/clang non servono (linker `cc`).
- Windows (`windows_impl.rs`) non compilato: `geometry_around` potrebbe diventare codice morto.
- Fetta 2+3 fatte: `teams-probe` con comandi Outlook e `crates/graph/src/mail.rs` (`OutlookMail`: cartelle, pagina messaggi, delta, body, flag letto, invio) sulla REST di Outlook. Provato dal vivo: cartelle, inbox, body, delta. Test sintetici in `mail::tests`.
- Provati dal vivo anche `send` e `mark_read` (`teams-probe mail-selftest`, muta la mailbox di test: lascia una mail nell'inbox).
- Fetta 4 fatta: `store` migration `0039_mail.sql` (cartelle con delta link, righe messaggi senza body) e `crates/store/src/mail.rs`; nuovo crate `crates/mail-sync` (`sync_folders`, `sync_folder`, trait `MailSource` implementato da `OutlookMail`). Test con sorgente finta: giro completo a più pagine, giri successivi con modifiche e cancellazioni, giro interrotto che tiene il vecchio link, link rifiutato (4xx) che riparte da zero mentre errori di rete no.
- Provato dal vivo (`teams-probe mail-sync <cartella>`): 35/35 messaggi in 0,7 s, 448/448 in 2,6 s, secondo giro delta vuoto in ~0,1 s. Il test ha trovato un bug: la REST di Outlook con `track-changes` dà un `deltaLink` già sulla prima pagina (è la continuazione), le pagine dopo hanno `nextLink`, e il giro finisce solo a una pagina vuota; la dimensione pagina è `Prefer: odata.maxpagesize`, `$top` è ignorato. `mail-sync` ora segue questo schema. Non provata l'inbox da 20k.
- Limite noto: il primo giro di una cartella legge tutto (inbox da 20k messaggi, circa 400 pagine); `$filter` su `ReceivedDateTime` insieme a `track-changes` da verificare. Resta da vedere anche la forma di una cancellazione nel delta.
- Fetta 5 (UI): nuovo crate `crates/mail-app` (binario `rusty-outlook`), layout alla Outlook: titlebar con ricerca, rail Mail/Calendar/People, barra comandi, cartelle con Favorites e icone, lista con avatar, gruppi per data e filtro All/Unread, lettura. Ricerca e azioni (Delete, Archive, Reply, Forward, Read/Unread, Flag, rail Calendar/People) sono solo disegnate, non collegate (`docs/screenshots/outlook-demo.png`, solo dati sintetici). Compila e gira su Linux (X11), clic provati. Corpo del messaggio: scaricato on demand (`OutlookMail::message`), HTML ridotto a testo (nessuna immagine/stile/link caricato), troncato a 100k caratteri, cache solo in memoria; verificato dal vivo su una mail HTML (GitLab) della mailbox di test: paragrafi e testo corretti; il sync di cartella non blocca più i corpi (stesso task, `join!`) e un clic su un'altra cartella interrompe il giro in corso. Segna come letto/non letto: aprire un messaggio lo legge (come Outlook), il pulsante "Mark as read/unread" lo inverte; cache aggiornata subito (`Store::set_mail_read`, conteggio cartella incluso), poi PATCH al server; se fallisce la cache torna indietro e lo stato mostra l'errore. Verificato dal vivo sulla mailbox di test: toggle a non letto e apertura (letto) letti poi dal server da una sync a cache vuota. Ricerca: la casella nella titlebar filtra la cartella aperta sulla cache (`Store::search_mail`, ogni parola in oggetto/anteprima/mittente, LIKE senza FTS5), l'intestazione mostra "N found"; coperta solo da test (store e GPUI con testo digitato), non provata dal vivo e non cerca sul server, quindi in una cartella ancora in sync trova solo ciò che è già scaricato. Delete e Archive: POST `/me/messages/{id}/move` verso `DeletedItems` / `Archive` (nomi well-known; Delete non è cancellazione definitiva), la cache toglie il messaggio solo a spostamento riuscito, altrimenti lo stato mostra l'errore. Verificati dal vivo sulla mailbox di test con due mail `mail-selftest`: una cancellata (finita in Posta eliminata), una archiviata (finita in Archivio), entrambe sparite dall'Inbox dopo un riavvio a cache vuota; i nomi well-known `DeletedItems` e `Archive` funzionano. Lo spostamento ha richiesto più di 5 s mentre l'Inbox si sincronizzava (richieste in coda sulla sessione del browser, da misurare). Resta da verificare la forma della cancellazione nel delta (`@removed` o `reason`): serve una cartella piccola, due giri e uno spostamento in mezzo. Composer: New mail, Reply e Forward aprono un pannello al posto della lettura (A, Oggetto, testo; Send e Discard); Reply precompila destinatario, "Re:" e citazione, Forward "Fw:" e testo inoltrato. Invio con `OutlookMail::send` (testo semplice, copia in Posta inviata), il pannello resta aperto finché il server non risponde e mostra l'errore se fallisce (`docs/screenshots/outlook-compose.png`, dati demo). Reply/Forward non impostano gli header di thread (servirebbero gli endpoint `/reply` e `/forward`), niente Cc/Bcc né allegati. Coperto da test (regole di testo, GPUI: precompilazione, richiesta di invio, errore sul destinatario). Verificato dal vivo sulla mailbox di test: una Reply a una mail `mail-selftest`, destinatario l'account stesso, è arrivata nell'Inbox (non letta) ed è comparsa in Posta inviata dopo un riavvio a cache vuota; il pannello si è chiuso a invio riuscito. Sync di cartelle grandi (Inbox 20k): il giro iniziale salva il link dopo ogni pagina (`mail-sync::run`), quindi un clic su un'altra cartella, un errore di rete o un riavvio riprendono dalla pagina successiva invece di rifare tutto; la lista legge 200 messaggi e "Show more messages" ne aggiunge altri 200; l'intestazione mostra "Syncing… N messages"; la cache sta di default in un file della cartella dati dell'utente, uno per account (`<indirizzo>.mail.db`, nome ripulito da caratteri strani), così il costo si paga una volta; `--cache FILE` sceglie il file, `--no-cache` la tiene in memoria, la demo e un file inutilizzabile ripiegano sulla memoria. Verificato dal vivo (cartella dati temporanea via `XDG_DATA_HOME`): il file `<indirizzo>.mail.db` nasce al primo avvio; chiusa l'app a 2.800 messaggi, il riavvio riparte da lì (3.600 dopo 6 s, 5.300 dopo 20 s) senza ricominciare. L'app si collega prima di aprire la finestra (serve l'indirizzo per il nome del file); se non riesce la finestra si apre vuota con l'errore. Coperto da test (ripresa, paginazione). Misurato dal vivo sulla mailbox di test: primo scarico dell'Inbox, 20.185 messaggi in circa 210 s (~100 messaggi/s, una pagina al secondo, nessun `$filter` né `maxpagesize` più alto provato), con la lista che si riempie dall'alto, dal più recente; dopo un riavvio sulla stessa cache file il totale resta 20.185, nessun nuovo scarico e l'intestazione non mostra più "Syncing…" entro 4 s. "Show more" provato solo da test. Cc e Bcc: due campi opzionali sempre visibili nel composer (Outlook li nasconde dietro link, `ponytail:`), stesse regole di forma del campo To, errore e invio bloccato se un indirizzo non è valido; `NewMail.bcc` va in `BccRecipients` di `sendmail`. Coperto da test (corpo della richiesta, validazione, bozza consegnata al thread di sync), verificato dal vivo con `mail-selftest` (ora To, Cc e Bcc sono l'account stesso): il server accetta la richiesta e la mail arriva nell'Inbox; non verificato che la copia Bcc resti invisibile ai destinatari, perché qui sono la stessa persona. Allegati in lettura: se il messaggio ne ha, il pannello mostra un chip per ogni file (nome, dimensione; gli inline e gli allegati che non sono file sono nascosti) e un clic lo salva nella cartella Download con un nome che non esce dalla cartella e non sovrascrive (`nome (1).ext`); limite 10 MB perché l'API REST manda i byte in base64 dentro il JSON (`ponytail:`, oltre servirebbe `$value`); l'esito appare nell'intestazione della lista. `NewMail` può anche spedire file (`NewAttachment`), usato dal selftest. Coperto da test (parsing, URL, nomi, salvataggio senza sovrascrivere, richiesta Save, corpo di invio); verificato dal vivo sulla mailbox di test: `mail-selftest` spedisce a se stesso una mail con un file, la rilegge, elenca l'allegato e i byte scaricati sono identici a quelli inviati; nell'app il chip compare e un clic salva il file in Download (un clic, un file; l'esito "Saved selftest.txt to Downloads" compare nell'intestazione). Nota: la dimensione mostrata è quella dichiarata dal server (216 B per un file di 34 byte), non quella del file; `XDG_DOWNLOAD_DIR` non cambia la cartella, il programma usa quella dell'utente. Il composer non ha ancora un modo per allegare file (serve un selettore di file). Da fare: bozze, ricerca su tutte le cartelle e sul server, composer, login gestito dall'app. Il codice `crates/graph` si chiama ancora così ma `mail.rs` non usa Graph.

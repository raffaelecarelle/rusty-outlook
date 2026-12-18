//! The layouts of the mails the window shows: which one is asked for, which has arrived, what
//! to draw while it has not. No browser here: the caller starts a request and hands over the
//! receiver, so the answers can be told apart by message and by width.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::layout::Layout;

/// Before this, a mail still waiting for its layout shows nothing (a flash of text would only
/// flicker); after it, a placeholder.
const QUIET: Duration = Duration::from_millis(120);
/// After this, the simplified renderer takes over.
const GIVE_UP: Duration = Duration::from_secs(3);
/// How many layouts are kept.
const KEPT: usize = 16;

/// What the reading pane draws for a mail.
pub enum Show {
    Layout(Arc<Layout>),
    /// The simplified renderer: no engine, an error, or too slow.
    Fallback,
    Placeholder,
    Quiet,
    /// Nothing was asked for this mail.
    None,
}

impl Show {
    pub fn is_none(&self) -> bool {
        matches!(self, Show::None)
    }
}

struct Slot {
    width: u32,
    complete: bool,
    started: Instant,
    shown: Option<Arc<Layout>>,
    pending: Option<oneshot::Receiver<Result<Layout, String>>>,
    failed: bool,
}

#[derive(Default)]
pub struct Renders {
    slots: HashMap<String, Slot>,
    order: VecDeque<String>,
}

impl Renders {
    /// Whether a layout must be asked for: none yet, or one for another width or for a body
    /// that has since got its pictures.
    pub fn needs(&self, id: &str, width: u32, complete: bool) -> bool {
        self.slots
            .get(id)
            .is_none_or(|slot| slot.width != width || slot.complete != complete)
    }

    /// Records that a layout was asked for (`answer` is its receiver), replacing any earlier
    /// request for this mail: the old receiver is dropped, so its answer cannot land. `None`
    /// means there is no engine: the mail goes to the simplified renderer. The layout already
    /// on screen stays until the new one arrives.
    pub fn start(
        &mut self,
        id: &str,
        width: u32,
        complete: bool,
        now: Instant,
        answer: Option<oneshot::Receiver<Result<Layout, String>>>,
    ) {
        let shown = self.slots.remove(id).and_then(|slot| slot.shown);
        self.order.retain(|kept| kept != id);
        self.order.push_back(id.to_owned());
        while self.order.len() > KEPT {
            if let Some(old) = self.order.pop_front() {
                self.slots.remove(&old);
            }
        }
        self.slots.insert(
            id.to_owned(),
            Slot {
                width,
                complete,
                started: now,
                shown,
                failed: answer.is_none(),
                pending: answer,
            },
        );
    }

    /// Takes the answers that have arrived and gives up on the ones too slow. True when
    /// something changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        for slot in self.slots.values_mut() {
            let Some(pending) = &mut slot.pending else {
                continue;
            };
            match pending.try_recv() {
                Ok(Ok(layout)) => {
                    slot.shown = Some(Arc::new(layout));
                    slot.pending = None;
                    changed = true;
                }
                Ok(Err(_)) | Err(TryRecvError::Closed) => {
                    slot.failed = slot.shown.is_none();
                    slot.pending = None;
                    changed = true;
                }
                Err(TryRecvError::Empty) => {
                    if now.saturating_duration_since(slot.started) >= GIVE_UP {
                        slot.failed = slot.shown.is_none();
                        slot.pending = None;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    pub fn show(&self, id: &str, now: Instant) -> Show {
        let Some(slot) = self.slots.get(id) else {
            return Show::None;
        };
        if let Some(layout) = &slot.shown {
            return Show::Layout(layout.clone());
        }
        if slot.failed {
            return Show::Fallback;
        }
        if now.saturating_duration_since(slot.started) < QUIET {
            Show::Quiet
        } else {
            Show::Placeholder
        }
    }

    /// True while some layout is still being waited for.
    pub fn busy(&self) -> bool {
        self.slots.values().any(|slot| slot.pending.is_some())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::sync::oneshot;

    use super::*;
    use crate::layout::Layout;

    fn layout(width: f32) -> Arc<Layout> {
        Arc::new(Layout {
            width,
            ..Layout::default()
        })
    }

    type Answer = oneshot::Sender<Result<Layout, String>>;

    fn ask(renders: &mut Renders, id: &str, width: u32, complete: bool, now: Instant) -> Answer {
        let (sender, receiver) = oneshot::channel();
        renders.start(id, width, complete, now, Some(receiver));
        sender
    }

    fn done(width: f32) -> Result<Layout, String> {
        Ok(Layout {
            width,
            ..Layout::default()
        })
    }

    #[test]
    fn a_late_answer_for_another_message_is_ignored() {
        let mut renders = Renders::default();
        let now = Instant::now();
        let for_a = ask(&mut renders, "a", 620, true, now);
        let _for_b = ask(&mut renders, "b", 620, true, now);
        // The user moved to b; a's answer arrives late.
        for_a.send(done(620.)).unwrap();
        assert!(renders.poll(now));
        assert!(matches!(renders.show("b", now), Show::Quiet));
        assert!(matches!(renders.show("a", now), Show::Layout(_)));
    }

    #[test]
    fn a_late_answer_for_an_old_width_is_ignored() {
        let mut renders = Renders::default();
        let now = Instant::now();
        let old = ask(&mut renders, "a", 620, true, now);
        let new = ask(&mut renders, "a", 760, true, now);
        // The old request is no longer listened to: its answer has nowhere to land.
        assert!(old.send(done(620.)).is_err());
        new.send(done(760.)).unwrap();
        renders.poll(now);
        let Show::Layout(shown) = renders.show("a", now) else {
            panic!("no layout")
        };
        assert_eq!(shown.width, 760.);
    }

    #[test]
    fn a_new_request_keeps_the_old_layout_on_screen_until_the_answer() {
        let mut renders = Renders::default();
        let now = Instant::now();
        let first = ask(&mut renders, "a", 620, false, now);
        first.send(done(620.)).unwrap();
        renders.poll(now);
        let _second = ask(&mut renders, "a", 620, true, now);
        assert!(matches!(renders.show("a", now), Show::Layout(_)));
        assert!(renders.needs("a", 620, false));
        assert!(!renders.needs("a", 620, true));
    }

    #[test]
    fn no_engine_means_fallback() {
        let mut renders = Renders::default();
        renders.start("a", 620, true, Instant::now(), None);
        assert!(matches!(renders.show("a", Instant::now()), Show::Fallback));
        assert!(!renders.needs("a", 620, true));
    }

    #[test]
    fn an_error_or_three_seconds_means_fallback() {
        let mut renders = Renders::default();
        let now = Instant::now();
        let failing = ask(&mut renders, "a", 620, true, now);
        failing.send(Err("boom".into())).unwrap();
        renders.poll(now);
        assert!(matches!(renders.show("a", now), Show::Fallback));

        let _silent = ask(&mut renders, "b", 620, true, now);
        renders.poll(now + Duration::from_millis(2900));
        assert!(matches!(
            renders.show("b", now + Duration::from_millis(2900)),
            Show::Placeholder
        ));
        renders.poll(now + Duration::from_secs(3));
        assert!(matches!(
            renders.show("b", now + Duration::from_secs(3)),
            Show::Fallback
        ));
    }

    #[test]
    fn placeholder_shows_after_120_ms_not_before() {
        let mut renders = Renders::default();
        let now = Instant::now();
        let _pending = ask(&mut renders, "a", 620, true, now);
        assert!(matches!(
            renders.show("a", now + Duration::from_millis(119)),
            Show::Quiet
        ));
        assert!(matches!(
            renders.show("a", now + Duration::from_millis(120)),
            Show::Placeholder
        ));
    }

    #[test]
    fn only_sixteen_layouts_are_kept() {
        let mut renders = Renders::default();
        let now = Instant::now();
        for n in 0..20 {
            let sender = ask(&mut renders, &format!("m{n}"), 620, true, now);
            sender.send(done(620.)).unwrap();
        }
        renders.poll(now);
        assert!(matches!(renders.show("m0", now), Show::None));
        assert!(matches!(renders.show("m19", now), Show::Layout(_)));
        let _ = layout(1.);
    }
}

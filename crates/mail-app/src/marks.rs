//! La selezione multipla nella lista delle mail: quali sono segnate, da dove parte l'intervallo
//! con Maiusc+clic. Nessuna interfaccia qui: la vista passa l'ordine della lista e riceve gli
//! id su cui agire.

use std::collections::HashSet;

#[derive(Default)]
pub struct Marks {
    ids: HashSet<String>,
    anchor: Option<String>,
}

impl Marks {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    /// Clic semplice: niente più segni; da questa mail parte il prossimo intervallo.
    pub fn plain(&mut self, id: &str) {
        self.ids.clear();
        self.anchor = Some(id.to_owned());
    }

    /// Ctrl+clic: aggiunge o toglie `id`. La mail aperta (`current`) è la prima segnata se non
    /// c'è ancora nulla. Senza segni restano, il bersaglio torna la mail aperta.
    pub fn ctrl(&mut self, _shown: &[String], current: Option<&str>, id: &str) {
        if self.ids.is_empty()
            && let Some(current) = current
        {
            self.ids.insert(current.to_owned());
        }
        if !self.ids.remove(id) {
            self.ids.insert(id.to_owned());
        }
        self.anchor = Some(id.to_owned());
        if self.ids.is_empty() {
            self.anchor = None;
        }
    }

    /// Maiusc+clic: segna tutte le mail dall'ancora (o dalla mail aperta) fino a `id`, nell'ordine
    /// della lista. L'ancora non si sposta.
    pub fn shift(&mut self, shown: &[String], current: Option<&str>, id: &str) {
        let from = self
            .anchor
            .clone()
            .or_else(|| current.map(str::to_owned))
            .unwrap_or_else(|| id.to_owned());
        let (Some(a), Some(b)) = (
            shown.iter().position(|shown| *shown == from),
            shown.iter().position(|shown| shown == id),
        ) else {
            self.ids = HashSet::from([id.to_owned()]);
            return;
        };
        self.ids = shown[a.min(b)..=a.max(b)].iter().cloned().collect();
        self.anchor.get_or_insert(from);
    }

    /// Toglie i segni delle mail che non sono più nella lista.
    pub fn prune(&mut self, shown: &[String]) {
        self.ids.retain(|id| shown.contains(id));
        if self.ids.is_empty() {
            self.anchor = None;
        }
    }

    /// Le mail su cui agire, in ordine di lista: quelle segnate, altrimenti quella aperta.
    pub fn targets(&self, shown: &[String], selected: Option<&str>) -> Vec<String> {
        if self.ids.is_empty() {
            return selected.map(str::to_owned).into_iter().collect();
        }
        shown
            .iter()
            .filter(|id| self.ids.contains(*id))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Vec<String> {
        ["a", "b", "c", "d", "e"].map(String::from).to_vec()
    }

    #[test]
    fn a_plain_click_clears_the_marks_and_sets_the_anchor() {
        let mut marks = Marks::default();
        marks.ctrl(&shown(), None, "b");
        marks.plain("d");
        assert_eq!(marks.targets(&shown(), Some("d")), ["d"]);
        assert_eq!(marks.len(), 0);
        // Shift from there goes from d.
        marks.shift(&shown(), Some("d"), "b");
        assert_eq!(marks.targets(&shown(), Some("d")), ["b", "c", "d"]);
    }

    #[test]
    fn ctrl_click_adds_and_removes_one_at_a_time_starting_from_the_open_mail() {
        let mut marks = Marks::default();
        // The open mail counts as the first mark.
        marks.ctrl(&shown(), Some("a"), "c");
        assert_eq!(marks.targets(&shown(), Some("a")), ["a", "c"]);
        marks.ctrl(&shown(), Some("a"), "e");
        assert_eq!(marks.targets(&shown(), Some("a")), ["a", "c", "e"]);
        marks.ctrl(&shown(), Some("a"), "c");
        assert_eq!(marks.targets(&shown(), Some("a")), ["a", "e"]);
        assert!(marks.contains("e") && !marks.contains("c"));
        // Taking the last ones off leaves no marks: the open mail is the target again.
        marks.ctrl(&shown(), Some("a"), "a");
        marks.ctrl(&shown(), Some("a"), "e");
        assert_eq!(marks.len(), 0);
        assert_eq!(marks.targets(&shown(), Some("a")), ["a"]);
    }

    #[test]
    fn shift_click_marks_the_range_from_the_anchor_either_way() {
        let mut marks = Marks::default();
        marks.plain("b");
        marks.shift(&shown(), Some("b"), "d");
        assert_eq!(marks.targets(&shown(), Some("b")), ["b", "c", "d"]);
        // A second shift click measures from the same anchor, not from the last click.
        marks.shift(&shown(), Some("b"), "a");
        assert_eq!(marks.targets(&shown(), Some("b")), ["a", "b"]);
        // With no anchor yet, the open mail is the start.
        let mut fresh = Marks::default();
        fresh.shift(&shown(), Some("c"), "e");
        assert_eq!(fresh.targets(&shown(), Some("c")), ["c", "d", "e"]);
        // Nothing open and no anchor: just the clicked one.
        let mut empty = Marks::default();
        empty.shift(&shown(), None, "d");
        assert_eq!(empty.targets(&shown(), None), ["d"]);
    }

    #[test]
    fn targets_follow_the_list_order_and_prune_drops_what_left_the_list() {
        let mut marks = Marks::default();
        marks.ctrl(&shown(), None, "d");
        marks.ctrl(&shown(), None, "b");
        assert_eq!(marks.targets(&shown(), None), ["b", "d"]);
        let fewer: Vec<String> = ["a", "b"].map(String::from).to_vec();
        marks.prune(&fewer);
        assert_eq!(marks.targets(&fewer, None), ["b"]);
        marks.clear();
        assert!(marks.targets(&fewer, None).is_empty());
    }
}

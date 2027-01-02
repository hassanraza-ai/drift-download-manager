//! Keep keyboard selection on job identities, even while sorting live rates.
use super::history::Selection;
use super::{Job, Shortcut, egui};

#[derive(Default)]
pub(super) struct Navigation {
    cursor: Option<String>,
    anchor: Option<String>,
    focus: Option<egui::Id>,
    pub offset: f32,
}

impl Navigation {
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.focused().is_none_or(|id| Some(id) == self.focus))
    }

    pub fn row(&mut self, response: &egui::Response, job: &Job, requested: bool) {
        if requested {
            // egui schedules directional focus before the app can consume the key.
            response
                .ctx
                .memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            response.request_focus();
        }
        if requested || response.has_focus() {
            self.focus = Some(response.id);
        }
        if response.clicked() {
            self.cursor = Some(job.id.clone());
            self.anchor = self.cursor.clone();
        }
    }

    pub fn navigate(
        &mut self,
        shortcut: Option<Shortcut>,
        jobs: &[Job],
        visible: &[usize],
        selection: &mut Selection,
        page: usize,
    ) -> Option<usize> {
        let command = shortcut.filter(|action| action.navigation())?;
        let last = visible.len().checked_sub(1)?;
        let selected = selection.edit();
        let position = |candidate: &Option<String>| {
            let id = candidate.as_ref()?;
            if !selected.contains(id) {
                return None;
            }
            visible.iter().position(|i| &jobs[*i].id == id)
        };
        let current = position(&self.cursor)
            .or_else(|| visible.iter().position(|i| selected.contains(&jobs[*i].id)));
        let next = match command {
            Shortcut::First => 0,
            Shortcut::Last => last,
            Shortcut::Previous | Shortcut::ExtendUp => {
                current.map_or(last, |n| n.saturating_sub(1))
            }
            Shortcut::Next | Shortcut::ExtendDown => current.map_or(0, |n| (n + 1).min(last)),
            Shortcut::PageBack => current.map_or(last, |n| n.saturating_sub(page)),
            Shortcut::PageForward => current.map_or(0, |n| n.saturating_add(page).min(last)),
            _ => return None,
        };
        let anchor = if matches!(command, Shortcut::ExtendUp | Shortcut::ExtendDown) {
            position(&self.anchor).or(current).unwrap_or(next)
        } else {
            next
        };
        self.cursor = Some(jobs[visible[next]].id.clone());
        self.anchor = Some(jobs[visible[anchor]].id.clone());
        selected.clear();
        selected.extend(
            visible[anchor.min(next)..=anchor.max(next)]
                .iter()
                .map(|i| jobs[*i].id.clone()),
        );
        Some(next)
    }

    pub fn reveal(&self, index: usize, height: f32, stride: f32) -> Option<f32> {
        let top = index as f32 * stride;
        if top < self.offset {
            Some(top)
        } else if top + stride > self.offset + height {
            Some((top + stride - height).max(0.))
        } else {
            None
        }
    }
}

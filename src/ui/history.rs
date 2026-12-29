//! Reuse counts and row order while scrolling the same immutable queue event.
use super::{Filter, Job, Status, queue::EngineEvent};
use std::{
    rc::Rc,
    sync::{Arc, Weak},
};

type Sort = Option<(usize, bool)>;
#[derive(Default)]
pub(super) struct History {
    event: Weak<EngineEvent>,
    queue: Option<String>,
    pub counts: [usize; 6],
    pub completed: usize,
    pub active: usize,
    pub rate: f64,
    pub busy: bool,
    pub storage_warning: Option<usize>,
    order: Option<(Filter, String, Sort, Rc<Vec<usize>>)>,
}

impl History {
    fn in_queue(&self, job: &Job) -> bool {
        self.queue.as_ref().is_none_or(|q| job.queue() == q)
    }
    pub fn update(&mut self, event: &Arc<EngineEvent>, queue: &Option<String>) {
        if self.event.as_ptr() == Arc::as_ptr(event) && self.queue == *queue {
            return;
        }
        *self = Self {
            event: Arc::downgrade(event),
            queue: queue.clone(),
            ..Default::default()
        };
        for (i, job) in event.jobs.iter().enumerate() {
            if job.storage_paused {
                self.storage_warning.get_or_insert(i);
            }
            self.busy |= job.status.busy();
            if job.status == Status::Downloading {
                self.active += 1;
                self.rate += job.rate;
            }
            if job.status == Status::Completed {
                self.completed += 1;
            }
            if self.in_queue(job) {
                for (n, filter) in self.counts.iter_mut().zip(Filter::ALL) {
                    *n += usize::from(filter.contains(job.status));
                }
            }
        }
    }
    pub fn rows(
        &mut self,
        jobs: &[Job],
        filter: Filter,
        search: &str,
        sort: Sort,
    ) -> Rc<Vec<usize>> {
        if let Some((previous, text, ordering, rows)) = &self.order
            && *previous == filter
            && text == search
            && *ordering == sort
        {
            return rows.clone();
        }
        let query = search.trim().to_lowercase();
        let mut visible: Vec<_> = (0..jobs.len())
            .rev()
            .filter(|&index| {
                let job = &jobs[index];
                filter.contains(job.status) && self.in_queue(job)
            })
            .filter(|&index| {
                let job = &jobs[index];
                query.is_empty()
                    || job.name.to_lowercase().contains(&query)
                    || job
                        .url
                        .split(['?', '#'])
                        .next()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&query)
            })
            .collect();
        if let Some((column, reverse)) = sort {
            let progress = |j: &Job| j.received as f64 / j.total.unwrap_or(0).max(1) as f64;
            let time_left = |j: &Job| {
                if j.rate > 0.0 {
                    j.total.unwrap_or(u64::MAX).saturating_sub(j.received) as f64 / j.rate
                } else {
                    f64::INFINITY
                }
            };
            visible.sort_by(|&left, &right| {
                let (a, b) = (&jobs[left], &jobs[right]);
                let order = match column {
                    0 => a.name.cmp(&b.name),
                    1 => a.status.label().cmp(b.status.label()),
                    2 => progress(a).total_cmp(&progress(b)),
                    3 => a.total.cmp(&b.total),
                    4 => a.rate.total_cmp(&b.rate),
                    _ => time_left(a).total_cmp(&time_left(b)),
                };
                if reverse { order.reverse() } else { order }
            });
        }

        let rows = Rc::new(visible);
        self.order = Some((filter, search.to_owned(), sort, rows.clone()));
        rows
    }
}

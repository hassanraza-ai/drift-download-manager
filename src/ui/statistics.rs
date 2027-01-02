//! Session speed and volatile HTTP range data. History counts reflect only
//! jobs still in the queue, not lifetime network traffic or retry overhead.
use super::{Job, Status, Url, bytes, display, egui, palette, queue::EngineEvent, tr};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Graph(VecDeque<(Instant, f64)>);

impl Graph {
    pub fn sample(&mut self, now: Instant, rate: f64) {
        if self
            .0
            .back()
            .is_some_and(|(t, _)| now.duration_since(*t) < Duration::from_millis(500))
        {
            return;
        }
        while self
            .0
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(60))
        {
            self.0.pop_front();
        }
        self.0.push_back((now, rate));
    }

    fn show(&self, ui: &mut egui::Ui, now: Instant, rate: f64) {
        let colors = palette(ui.ctx());
        let peak = self.0.iter().map(|(_, speed)| *speed).fold(rate, f64::max);
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{}/s", bytes(rate)));
            ui.label(format!("Peak {}/s   ·   Last 60 seconds", bytes(peak)));
        });
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 88.), egui::Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 5., colors.side);
        let plot = rect.shrink(5.);
        for step in 0..=4 {
            let y = plot.bottom() - plot.height() * step as f32 / 4.;
            painter.hline(plot.x_range(), y, egui::Stroke::new(1., colors.line));
        }
        let mut prev = None;
        for &(time, value) in &self.0 {
            let age = now.duration_since(time).as_secs_f32();
            if age > 60. {
                continue;
            }
            let point = egui::pos2(
                plot.right() - plot.width() * age / 60.,
                plot.bottom() - plot.height() * (value / peak.max(1.)) as f32,
            );
            if let Some((last, pos)) = prev
                && time.duration_since(last) < Duration::from_secs(2)
            {
                painter.line_segment([pos, point], egui::Stroke::new(2., colors.accent));
            } else {
                painter.circle_filled(point, 2., colors.accent);
            }
            prev = Some((time, point));
        }
    }
}

#[derive(Default)]
struct Counts {
    jobs: usize,
    finished: usize,
    failed: usize,
    received: u64,
}
impl Counts {
    fn add(&mut self, job: &Job) {
        self.jobs += 1;
        self.finished += usize::from(job.status == Status::Completed);
        self.failed += usize::from(job.status == Status::Failed);
        self.received = self.received.saturating_add(job.received);
    }
}

type Groups = Vec<(String, Counts)>;
fn summarize(jobs: &[Job]) -> [Groups; 2] {
    let mut sites = BTreeMap::<String, Counts>::new();
    let mut types = BTreeMap::<String, Counts>::new();
    for job in jobs {
        let host = Url::parse(&job.url)
            .ok()
            .and_then(|u| u.host_str().map(String::from))
            .unwrap_or_else(|| "Unknown".into());
        let ext = Path::new(&job.name)
            .extension()
            .and_then(|v| v.to_str())
            .filter(|v| v.len() <= 16 && v.chars().all(char::is_alphanumeric))
            .map(|v| format!(".{}", v.to_lowercase()))
            .unwrap_or_else(|| "Other".into());
        sites.entry(host).or_default().add(job);
        types.entry(ext).or_default().add(job);
    }
    [sites, types].map(|map| {
        let mut rows: Groups = map.into_iter().collect();
        rows.sort_by_key(|(_, n)| std::cmp::Reverse(n.received));
        rows
    })
}

#[derive(Default)]
pub(super) struct Dashboard {
    waiting: Option<mpsc::Receiver<[Groups; 2]>>,
    data: Option<[Groups; 2]>,
    by_type: bool,
    failed: bool,
}
impl Dashboard {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        event: &Arc<EngineEvent>,
        graph: &Graph,
        rate: f64,
    ) -> bool {
        ui.heading(tr("Statistics"));
        graph.show(ui, Instant::now(), rate);
        ui.ctx().request_repaint_after(Duration::from_millis(500));
        ui.add_space(7.);
        ui.strong(tr("Active HTTP ranges"));
        if event.segments.is_empty() {
            ui.label(tr("No active ranges"));
        } else {
            for job in &event.jobs {
                let Some(ranges) = event.segments.get(&job.id) else {
                    continue;
                };
                egui::CollapsingHeader::new(format!("{}   ·   {}", job.name, ranges.len()))
                    .id_salt(&job.id)
                    .show(ui, |ui| {
                        for range in ranges {
                            let size = range.end - range.start;
                            let done = range.offset - range.start;
                            let fraction = done as f32 / size.max(1) as f32;
                            let label = ui.label(format!(
                                "{}–{}   ·   {}",
                                range.start,
                                range.end - 1,
                                display::percent(format!("{:.1}", fraction * 100.))
                            ));
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .desired_height(8.)
                                    .fill(palette(ui.ctx()).accent),
                            )
                            .labelled_by(label.id);
                        }
                    });
            }
        }
        ui.separator();
        ui.strong(tr("History snapshot"));
        ui.label(tr(
            "All queues, including partial files. Removed jobs are excluded.",
        ));
        let refresh = ui
            .horizontal(|ui| {
                ui.selectable_value(&mut self.by_type, false, tr("Site"));
                ui.selectable_value(&mut self.by_type, true, tr("File type"));
                ui.add_enabled(self.waiting.is_none(), egui::Button::new(tr("Refresh")))
                    .clicked()
            })
            .inner;
        if refresh || (self.data.is_none() && self.waiting.is_none() && !self.failed) {
            let (tx, rx) = mpsc::channel();
            let snapshot = Arc::clone(event);
            self.waiting = Some(rx);
            self.failed = false;
            let _ = std::thread::Builder::new()
                .name("drift-statistics".into())
                .spawn(move || {
                    let _ = tx.send(summarize(&snapshot.jobs));
                });
        }
        if let Some(rx) = &self.waiting {
            match rx.try_recv() {
                Ok(data) => {
                    self.data = Some(data);
                    self.waiting = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.failed = true;
                    self.waiting = None;
                }
            }
        }
        if self.failed {
            ui.label(tr("Could not read history. Try Refresh."));
        }
        if let Some(data) = &self.data {
            let rows = &data[usize::from(self.by_type)];
            if rows.is_empty() {
                ui.label(tr("No history"));
            } else {
                let row = |ui: &mut egui::Ui, labels: [&str; 5]| {
                    ui.horizontal(|ui| {
                        for (width, label) in [165., 52., 76., 68., 95.].into_iter().zip(labels) {
                            ui.add_sized([width, 20.], egui::Label::new(label).truncate())
                                .on_hover_text(label);
                        }
                    });
                };
                row(
                    ui,
                    [
                        if self.by_type {
                            tr("File type")
                        } else {
                            tr("Site")
                        },
                        tr("Jobs"),
                        tr("Completed"),
                        tr("Failed"),
                        tr("Received"),
                    ],
                );
                egui::ScrollArea::vertical()
                    .id_salt(("stats", self.by_type))
                    .max_height(190.)
                    .show_rows(ui, 20., rows.len(), |ui, visible| {
                        for (key, total) in &rows[visible] {
                            row(
                                ui,
                                [
                                    key,
                                    &total.jobs.to_string(),
                                    &total.finished.to_string(),
                                    &total.failed.to_string(),
                                    &bytes(total.received as f64),
                                ],
                            );
                        }
                    });
            }
        }
        ui.button(tr("Close")).clicked()
    }
}

#[test]
fn graph_retains_at_most_one_minute() {
    let mut graph = Graph::default();
    let start = Instant::now();
    for i in 0..=70_000 {
        graph.sample(start + Duration::from_millis(i), i as f64);
    }
    assert_eq!(graph.0.len(), 121);
    assert_eq!(graph.0[0].1, 10_000.);
    graph.sample(start + Duration::from_secs(139), 0.);
    assert_eq!(graph.0.len(), 1);
}

#[cfg(test)]
pub(super) fn check_summary(mut jobs: Vec<Job>) {
    jobs[0].url = "https://alice:secret@example.org/a?token=private".into();
    jobs[0].name = "report.PDF".into();
    jobs[0].received = 101;
    jobs[0].status = Status::Completed;
    let mut retry = jobs[0].clone();
    retry.name = "second.pdf".into();
    retry.received = 22;
    retry.status = Status::Failed;
    jobs.push(retry);
    let [sites, types] = summarize(&jobs);
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].0, "example.org");
    assert_eq!(types.len(), 1);
    assert_eq!(types[0].0, ".pdf");
    for (_, total) in sites.iter().chain(&types) {
        assert_eq!(
            (total.jobs, total.finished, total.failed, total.received),
            (2, 1, 1, 123)
        );
    }
}

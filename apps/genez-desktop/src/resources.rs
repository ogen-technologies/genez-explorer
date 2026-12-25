//! Linux process-tree usage. Never enumerate unrelated processes or read procfs
//! on a frame. The worker exits when its profile drops the stop sender.
use crate::i18n::{tr, Language};
use crate::{
    theme,
    widgets::{self, Icon},
};
use eframe::egui;
use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

const WIDTH: f32 = 174.;
const INTERVAL: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Sample {
    total: u64,
    ticks: HashMap<(u32, u64), u64>,
    kib: u64,
    estimate: bool,
}

impl Sample {
    fn cpu(&self, before: &Self) -> Option<f64> {
        let elapsed = self.total.checked_sub(before.total)?;
        if elapsed == 0 || before.total == 0 {
            return None;
        }
        let used: u64 = self
            .ticks
            .iter()
            .filter_map(|(id, ticks)| ticks.checked_sub(*before.ticks.get(id)?))
            .sum();
        Some((used as f64 * 100. / elapsed as f64).min(100.))
    }

    fn read() -> Option<Self> {
        let total = fs::read_to_string("/proc/stat")
            .ok()?
            .lines()
            .next()?
            .split_ascii_whitespace()
            .skip(1)
            .take(8)
            .map(str::parse::<u64>)
            .sum::<Result<u64, _>>()
            .ok()?;
        let mut sample = Self {
            total,
            ..Self::default()
        };
        let mut pending = vec![std::process::id()];
        let mut seen = HashSet::new();
        while let Some(pid) = pending.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let root = format!("/proc/{pid}");
            let Some((started, ticks)) = fs::read_to_string(format!("{root}/stat"))
                .ok()
                .and_then(|s| process_times(&s))
            else {
                continue;
            };
            sample.ticks.insert((pid, started), ticks);
            // A rollup may stall allocations in a busy renderer even though
            // this sampler runs separately. Use the same quiet window as the
            // admission controller and expose the fallback in the tooltip.
            let pss = if genez_infrastructure::gpu_presentation::recently_presenting() {
                None
            } else {
                memory(&root, "smaps_rollup", "Pss:")
            };
            if let Some(pss) = pss {
                sample.kib += pss;
            } else {
                sample.estimate = true;
                sample.kib += memory(&root, "status", "VmRSS:").unwrap_or_default();
            }
            if let Ok(tasks) = fs::read_dir(format!("{root}/task")) {
                for task in tasks.flatten() {
                    if let Ok(children) = fs::read_to_string(task.path().join("children")) {
                        pending.extend(
                            children
                                .split_ascii_whitespace()
                                .filter_map(|child| child.parse::<u32>().ok()),
                        );
                    }
                }
            }
        }
        (sample.kib > 0).then_some(sample)
    }

    fn display(&self, before: &Self, language: Language) -> Readout {
        let french = language == Language::French;
        let number = |text: String| if french { text.replace('.', ",") } else { text };
        let cpu = self.cpu(before).map_or_else(
            || "—".into(),
            |v| {
                if french {
                    number(format!("{v:.1} %"))
                } else {
                    format!("{v:.1}%")
                }
            },
        );
        let memory = if self.kib < 1024 * 1024 {
            format!(
                "{} {}",
                self.kib.div_ceil(1024),
                if french { "Mio" } else { "MiB" }
            )
        } else {
            number(format!(
                "{:.2} {}",
                self.kib as f64 / 1048576.,
                if french { "Gio" } else { "GiB" }
            ))
        };
        let source = if self.estimate {
            "Mémoire estimée · la mémoire partagée peut être comptée plusieurs fois pendant une animation ou si la PSS est indisponible"
        } else {
            "Mémoire physique proportionnelle (PSS)"
        };
        let count = self.ticks.len();
        let tip = if french {
            format!("Genez et ses sous-processus ({count})\nProcesseur (CPU) · {cpu} de la capacité totale\nMémoire (RAM) · {memory}\n{source}\nActualisation toutes les 3 secondes")
        } else {
            let source = language.translate(source);
            format!("Genez and its subprocesses ({count})\nProcessor (CPU) · {cpu} of total capacity\nMemory (RAM) · {memory}\n{source}\nUpdated every 3 seconds")
        };
        Readout { cpu, memory, tip }
    }
}

fn memory(root: &str, file: &str, label: &str) -> Option<u64> {
    let status = fs::read_to_string(format!("{root}/{file}")).ok()?;
    status
        .lines()
        .find_map(|s| s.strip_prefix(label))?
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()
}

// Fields 14, 15 and 22. comm may contain spaces and closing parentheses.
// Pair PID with start time so recycled PIDs never contribute stale CPU time.
fn process_times(stat: &str) -> Option<(u64, u64)> {
    let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
    let user: u64 = fields.nth(11)?.parse().ok()?;
    let system = fields.next()?.parse().ok()?;
    Some((fields.nth(6)?.parse().ok()?, user.checked_add(system)?))
}

#[derive(PartialEq, Eq)]
struct Readout {
    cpu: String,
    memory: String,
    tip: String,
}

#[derive(Default)]
pub(super) struct Resources {
    stop: Option<mpsc::Sender<()>>,
    current: Arc<Mutex<Option<[Readout; 2]>>>,
}

impl Resources {
    pub fn reserved(bar_width: f32) -> f32 {
        if cfg!(target_os = "linux") && bar_width >= 590. {
            WIDTH
        } else {
            0.
        }
    }

    fn start(&mut self, ctx: egui::Context) {
        let (stop, closed) = mpsc::channel::<()>();
        let current = Arc::clone(&self.current);
        self.stop = Some(stop);
        let _ = std::thread::Builder::new()
            .name("genez-resources".into())
            .spawn(move || {
                let mut last = Sample::default();
                loop {
                    let sample = Sample::read();
                    let text = sample.as_ref().map(|s| {
                        [Language::French, Language::English].map(|lang| s.display(&last, lang))
                    });
                    if let Ok(mut slot) = current.lock() {
                        if *slot != text {
                            *slot = text;
                            ctx.request_repaint();
                        }
                    }
                    last = sample.unwrap_or_default();
                    if !matches!(
                        closed.recv_timeout(INTERVAL),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            });
    }

    pub fn paint(&mut self, ui: &mut egui::Ui, space: egui::Rect) {
        if !cfg!(target_os = "linux") || space.width() < WIDTH {
            return;
        }
        if self.stop.is_none() && !cfg!(test) {
            self.start(ui.ctx().clone());
        }
        let Ok(current) = self.current.try_lock() else {
            return;
        };
        let current = current
            .as_ref()
            .map(|r| &r[usize::from(crate::i18n::current() == Language::English)]);
        let (cpu, memory) = current
            .as_ref()
            .map_or(("—", "—"), |r| (r.cpu.as_str(), r.memory.as_str()));
        let colors = theme::colors(ui.ctx());
        let painter = ui.painter();
        let y = space.center().y;
        let mut right = space.right() - 12.;
        for (index, (icon, value, radius)) in
            [(Icon::Memory, memory, 7.7), (Icon::Processor, cpu, 6.7)]
                .into_iter()
                .enumerate()
        {
            if index == 1 {
                right -= 10.;
                painter.vline(
                    right,
                    (y - 5.)..=(y + 5.),
                    egui::Stroke::new(1.0_f32, colors.border),
                );
                right -= 10.;
            }
            let rect = painter.text(
                egui::pos2(right, y),
                egui::Align2::RIGHT_CENTER,
                value,
                theme::body(11.),
                colors.muted,
            );
            let center = egui::pos2(rect.left() - 6. - radius, y);
            widgets::paint_icon(ui, center, icon, colors.muted, radius);
            right = center.x - radius;
        }
        let rect = egui::Rect::from_min_max(
            egui::pos2(right - 3., y - 11.),
            egui::pos2(space.right() - 9., y + 11.),
        );
        let response = ui.interact(rect, ui.id().with("process_stats"), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Label,
                ui.is_enabled(),
                tr_format!(
                    "Processeur {cpu}, mémoire {memory}",
                    "Processor {cpu}, memory {memory}"
                ),
            )
        });
        if response.contains_pointer() && ui.is_enabled() && !ui.input(|i| i.pointer.any_down()) {
            let wait = ui.style().interaction.tooltip_delay
                - ui.input(|i| i.pointer.time_since_last_movement());
            if wait > 0. {
                ui.ctx().request_repaint_after_secs(wait);
            } else {
                response.show_tooltip_text(current.as_ref().map_or(
                    tr("Processeur et mémoire de Genez · Mesure indisponible"),
                    |r| r.tip.as_str(),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn header_shows_only_values_and_keeps_descriptions_in_the_tooltip() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut resources = Resources::default();
        let mut previous = Sample {
            total: 100,
            ..Default::default()
        };
        previous.ticks.insert((3, 5), 1);
        let mut now = Sample {
            total: 200,
            kib: 1023 * 1024,
            ..Default::default()
        };
        now.ticks.insert((3, 5), 101);
        let values = now.display(&previous, Language::French);
        assert!(values.tip.contains("Processeur") && values.tip.contains("Mémoire"));
        let en = now.display(&previous, Language::English);
        assert_eq!(en.cpu, "100.0%");
        assert_eq!(en.memory, "1023 MiB");
        *resources.current.lock().unwrap() = Some([values, en]);
        let mut area = egui::Rect::NOTHING;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                area = egui::Rect::from_min_size(ui.min_rect().min, egui::vec2(WIDTH, 34.));
                resources.paint(ui, area);
            });
        });
        let mut labels = vec![];
        for item in &output.shapes {
            if let egui::Shape::Text(t) = &item.shape {
                labels.push(t.galley.text());
                assert!(area.contains_rect(t.visual_bounding_rect()));
            }
        }
        labels.sort();
        assert_eq!(labels, ["100,0 %", "1023 Mio"]);
    }

    #[test]
    fn process_names_pid_reuse_and_machine_load() {
        assert_eq!(
            process_times("6 (a ) b) S 1 2 3 4 5 6 7 8 9 10 70 30 13 14 15 16 17 18 1234 20"),
            Some((1234, 100))
        );
        assert_eq!(process_times("error"), None);
        let mut last = Sample {
            total: 1000,
            ..Default::default()
        };
        last.ticks.extend([((1, 1), 30), ((2, 12), 90)]);
        let mut sample = Sample {
            total: 1400,
            ..Default::default()
        };
        sample.ticks.extend([((1, 1), 80), ((2, 15), 700)]);
        assert_eq!(sample.cpu(&last), Some(12.5));
        assert_eq!(sample.cpu(&sample), None);
    }
}

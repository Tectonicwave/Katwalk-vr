//! Local fitness trends. Never treat missing metrics as measured zero.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Period {
    Day,
    #[default]
    Week,
    Month,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Metric {
    #[default]
    Steps,
    Time,
    Distance,
    Calories,
}

impl Metric {
    fn value(self, session: &activity::Session) -> Option<f64> {
        match self {
            Self::Steps => Some(session.steps),
            Self::Time => Some(session.seconds / 60.0),
            Self::Distance => session.distance_km,
            Self::Calories => session.calories_kcal,
        }
        .filter(|v| v.is_finite() && *v >= 0.0)
    }

    fn unit(self) -> &'static str {
        match self {
            Self::Steps => "est. steps",
            Self::Time => "min",
            Self::Distance => "est. km",
            Self::Calories => "est. kcal",
        }
    }

    fn format(self, value: f64) -> String {
        match self {
            Self::Steps | Self::Calories => format!("{value:.0}"),
            Self::Time => format!("{value:.1}"),
            Self::Distance => format!("{value:.2}"),
        }
    }
}

#[derive(Debug, Default)]
struct Bucket {
    label: String,
    value: f64,
    known: usize,
    missing: usize,
}

impl Bucket {
    fn add(&mut self, value: Option<f64>) {
        if let Some(value) = value {
            self.value += value;
            self.known += 1;
        } else {
            self.missing += 1;
        }
    }
}

fn buckets(
    sessions: &[activity::Session],
    day: &str,
    period: Period,
    metric: Metric,
) -> Vec<Bucket> {
    let mut labels = match period {
        Period::Day => (0..24).map(|hour| format!("{hour:02}:00")).collect(),
        Period::Week => {
            let mut days = activity::recent_days(day, 7);
            days.reverse();
            days
        }
        Period::Month => {
            let count = day
                .get(8..10)
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=31).contains(n))
                .unwrap_or(1);
            let mut days = activity::recent_days(day, count);
            days.reverse();
            days
        }
    };
    let mut result: Vec<_> = labels
        .drain(..)
        .map(|label| Bucket {
            label,
            ..Default::default()
        })
        .collect();
    for session in sessions {
        let index = match period {
            Period::Day if session.day == day => activity::hour(session.start),
            Period::Day => None,
            _ => result.iter().position(|b| b.label == session.day),
        };
        if let Some(bucket) = index.and_then(|i| result.get_mut(i)) {
            bucket.add(metric.value(session));
        }
    }
    result
}

#[derive(Default)]
pub(super) struct ProfileChart {
    period: Period,
    metric: Metric,
}

impl ProfileChart {
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &[activity::Session],
        day: &str,
        unavailable: bool,
    ) {
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut period = match self.period {
                    Period::Day => 0,
                    Period::Week => 1,
                    Period::Month => 2,
                };
                segmented(ui, "fitness_period", &["Day", "Week", "Month"], &mut period);
                ui.separator();
                self.period = [Period::Day, Period::Week, Period::Month][period];
                let mut metric = match self.metric {
                    Metric::Steps => 0,
                    Metric::Time => 1,
                    Metric::Distance => 2,
                    Metric::Calories => 3,
                };
                segmented(
                    ui,
                    "fitness_metric",
                    &["Steps", "Active time", "Distance", "Calories"],
                    &mut metric,
                );
                self.metric = [
                    Metric::Steps,
                    Metric::Time,
                    Metric::Distance,
                    Metric::Calories,
                ][metric];
            });
            if unavailable {
                ui.label(weak("Activity history unavailable"));
                return;
            }
            let data = buckets(sessions, day, self.period, self.metric);
            let total: f64 = data.iter().map(|b| b.value).sum();
            let known: usize = data.iter().map(|b| b.known).sum();
            let missing: usize = data.iter().map(|b| b.missing).sum();
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis(
                    if known == 0 && missing > 0 {
                        "—".into()
                    } else {
                        self.metric.format(total)
                    },
                    26.0,
                ));
                ui.label(weak(self.metric.unit()));
                if missing > 0 && known > 0 {
                    ui.label(weak("Partial total"));
                }
            });
            let range = match self.period {
                Period::Day => format!("{day} · by session start hour"),
                _ => format!(
                    "{} – {day}",
                    data.first().map(|b| b.label.as_str()).unwrap_or(day)
                ),
            };
            ui.label(weak(range));
            if known + missing > 0 {
                self.draw(ui, &data);
            }
            if missing > 0 {
                ui.label(weak(
                    "Hatched markers indicate unavailable or incomplete estimates.",
                ));
            }
            if known == 0 && missing == 0 {
                ui.label(weak("No activity recorded for this period. Choose another day or date range to explore earlier walks."));
            }
        });
    }

    fn draw(&self, ui: &mut egui::Ui, data: &[Bucket]) {
        if data.is_empty() {
            return;
        }
        let (response, painter) =
            ui.allocate_painter(Vec2::new(ui.available_width(), 176.0), egui::Sense::hover());
        let rect = response.rect;
        let peak = data.iter().map(|b| b.value).fold(0.0_f64, f64::max);
        // Keep adjacent tick labels distinct at the precision of each metric.
        let step = match self.metric {
            Metric::Steps | Metric::Calories => 1.,
            Metric::Time => 0.1,
            Metric::Distance => 0.01,
        };
        let max = (peak * 1.12 / (4. * step)).ceil().max(1.) * 4. * step;
        let font = egui::FontId::proportional(10.0);
        let axis_width = (painter
            .layout_no_wrap(self.metric.format(max), font.clone(), muted())
            .size()
            .x
            + 12.0)
            .min(rect.width() * 0.3);
        let plot = egui::Rect::from_min_max(
            rect.min + Vec2::new(axis_width, 12.0),
            rect.max - Vec2::new(5.0, 24.0),
        );
        if plot.width() <= 0.0 {
            return;
        }
        let slot = plot.width() / data.len() as f32;
        for tick in 0..=4 {
            let fraction = tick as f32 / 4.0;
            let y = plot.bottom() - plot.height() * fraction;
            painter.line_segment(
                [egui::pos2(plot.left(), y), egui::pos2(plot.right(), y)],
                Stroke::new(1.0, border()),
            );
            painter.text(
                egui::pos2(plot.left() - 6.0, y),
                egui::Align2::RIGHT_CENTER,
                self.metric.format(max * fraction as f64),
                font.clone(),
                muted(),
            );
        }
        let label_every = (38.0 / slot).ceil().max(1.0) as usize;
        let hover = response
            .hover_pos()
            .filter(|pos| plot.contains(*pos))
            .map(|pos| (((pos.x - plot.left()) / slot).floor() as usize).min(data.len() - 1));
        for (i, bucket) in data.iter().enumerate() {
            let x = plot.left() + (i as f32 + 0.5) * slot;
            let half = (slot * 0.32).min(24.0);
            if hover == Some(i) {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x - slot / 2.0, plot.top()),
                        egui::pos2(x + slot / 2.0, plot.bottom()),
                    ),
                    0.0,
                    fa(accent(), 18),
                );
            }
            let height = (bucket.value / max) as f32 * plot.height();
            if height > 0.0 {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x - half, plot.bottom() - height),
                        egui::pos2(x + half, plot.bottom()),
                    ),
                    height.min(3.0) / 2.0,
                    if hover == Some(i) {
                        accent()
                    } else {
                        fa(accent(), 180)
                    },
                );
            }
            if bucket.missing > 0 {
                let y = plot.bottom() - height.max(4.0);
                for offset in [-2.0_f32, 1.0, 4.0] {
                    painter.line_segment(
                        [
                            egui::pos2(x - half, y + offset),
                            egui::pos2(x + half, y + offset - 3.0),
                        ],
                        Stroke::new(1.0, warn()),
                    );
                }
            }
            if i % label_every == 0 {
                let label = if self.period == Period::Day {
                    bucket.label.get(..2).unwrap_or(&bucket.label)
                } else {
                    bucket.label.get(5..).unwrap_or(&bucket.label)
                };
                painter.text(
                    egui::pos2(x, plot.bottom() + 9.0),
                    egui::Align2::CENTER_TOP,
                    label,
                    font.clone(),
                    muted(),
                );
            }
        }
        if let Some(i) = hover {
            let b = &data[i];
            let value = if b.known == 0 && b.missing > 0 {
                "Unavailable".into()
            } else {
                format!(
                    "{} {}{}",
                    self.metric.format(b.value),
                    self.metric.unit(),
                    if b.missing > 0 { " (partial)" } else { "" }
                )
            };
            response.on_hover_text(format!("{} · {value}", b.label));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(day: &str, distance: Option<f64>) -> activity::Session {
        activity::Session {
            start: 0,
            end: 60,
            day: day.into(),
            game: "Walk".into(),
            seconds: 60.0,
            steps: 100.0,
            distance_km: distance,
            calories_kcal: None,
            method: activity::FitnessMethod::LegacyCadence,
        }
    }

    #[test]
    fn week_and_month_respect_dates_and_missing_metrics() {
        let sessions = [
            session("2026-11-30", Some(8.0)),
            session("2026-12-01", Some(1.0)),
            session("2026-12-02", None),
            session("2026-12-02", Some(0.5)),
            session("2026-12-03", Some(7.0)),
        ];
        let month = buckets(&sessions, "2026-12-02", Period::Month, Metric::Distance);
        assert_eq!(month.len(), 2);
        assert_eq!(month[0].label, "2026-12-01");
        assert_eq!(month[0].value, 1.0);
        assert_eq!(month[1].value, 0.5);
        assert_eq!((month[1].known, month[1].missing), (1, 1));
        let week = buckets(&sessions, "2026-12-02", Period::Week, Metric::Steps);
        assert_eq!(week.len(), 7);
        assert_eq!(week.iter().map(|b| b.value).sum::<f64>(), 400.0);
        assert_eq!(week.last().unwrap().label, "2026-12-02");
    }

    #[test]
    fn day_uses_start_hour_and_excludes_other_dates() {
        let sessions = [session("2026-12-02", None), session("2026-12-03", None)];
        let day = buckets(&sessions, "2026-12-02", Period::Day, Metric::Time);
        assert_eq!(day.len(), 24);
        assert_eq!(day.iter().map(|b| b.value).sum::<f64>(), 1.0);
        assert_eq!(day.iter().map(|b| b.known).sum::<usize>(), 1);
        let unavailable = buckets(&sessions, "2026-12-02", Period::Day, Metric::Calories);
        assert_eq!(unavailable.iter().map(|b| b.missing).sum::<usize>(), 1);
        assert_eq!(unavailable.iter().map(|b| b.known).sum::<usize>(), 0);
    }
}

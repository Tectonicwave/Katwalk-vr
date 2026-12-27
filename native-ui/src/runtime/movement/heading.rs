//! Causal body-heading estimator that rejects harness sway.
//!
//! The body sensor is mounted on the harness. Its yaw contains the intended
//! heading plus an oscillation at the stride frequency. Over a sliding window
//! of just over one stride, a regularized least-squares fit models the heading
//! as a local turn trend plus a fundamental and second-harmonic stride
//! oscillation. Only the oscillation is subtracted, so intentional turns pass
//! through without a fixed smoothing delay. The fit uses the measured gait
//! cadence for phase, tracks residual frequency error from the slow rotation of
//! the sway coefficients, and keeps its previous estimate through abrupt
//! direction changes until the new heading is stable. Still, single-shoe and
//! precision samples pass the raw heading through and reset learning.

use super::angle_delta;
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::time::{Duration, Instant};

/// Plausible alternating-step cadence range in steps per second.
const MIN_STEP_HZ: f64 = 0.8;
const MAX_STEP_HZ: f64 = 5.0;
const MIN_DT_SECONDS: f64 = 1e-4;
const MAX_DT_SECONDS: f64 = 0.2;

/// The fit normally spans this many strides, so the fundamental and second
/// harmonic remain identifiable while still following gradual sway changes.
const WINDOW_STRIDES: f64 = 1.25;
/// A longer fit span reduces noise when the fit explains the measured swing well.
const CONFIDENT_WINDOW_STRIDES: f64 = 1.6;
/// Residual RMS divided by modeled sway RMS below which the longer span is used.
/// A high residual means an unmodeled turn, gait change or disturbance, so the
/// shorter span responds faster and limits the contaminated history.
const CONFIDENT_RESIDUAL_RATIO: f64 = 0.3;
/// Wait for one alternating step of history before using the fit.
const FILL_FRACTION: f64 = 1.0;
/// Update the learned oscillation on a 120 ms time constant.
const COEFFICIENT_TAU_SECONDS: f64 = 0.12;
/// A sample innovation above this starts a turn episode.
const TURN_GATE_DEGREES: f64 = 18.0;
/// Pause sway learning while the low-passed raw heading is turning fast.
/// This distinguishes real body turns from sway that only produces fast but
/// zero-mean raw derivatives.
const TURN_RATE_PAUSE_DEGREES_PER_SECOND: f64 = 22.0;
const TURN_RATE_SMOOTH_SECONDS: f64 = 0.55;
/// Track residual cadence-frequency error from coefficient rotation.
const FREQUENCY_UPDATE_SECONDS: f64 = 0.18;
const FREQUENCY_TAU_SECONDS: f64 = 0.40;
/// Smooth noisy contact cadence before using it as the phase base frequency.
const CADENCE_SMOOTH_TAU_SECONDS: f64 = 0.06;
/// Keep learned sway through short cadence gaps (single support, precision)
/// without letting a stale phase live through a real stop.
const MAX_CADENCE_GAP_SECONDS: f64 = 0.50;
/// Ignore apparent frequency errors above this (convergence transients).
const MAX_FREQUENCY_RATE: f64 = 3.0;
/// Bound the learned frequency correction. The measured contact cadence is the
/// primary physical frequency; a large correction indicates model mismatch,
/// not a real stride frequency offset.
const MAX_FREQUENCY_OFFSET_FRACTION: f64 = 0.03;
const MIN_COEFFICIENT_MAGNITUDE_SQUARED: f64 = 0.25;

/// Alternating-step cadence range accepted by the sway estimator.
pub(super) fn valid_cadence(cadence_hz: f64) -> bool {
    (MIN_STEP_HZ..=MAX_STEP_HZ).contains(&cadence_hz)
}

const FEATURES: usize = 6;
const RIDGE: [f64; FEATURES] = [1e-6, 1e-5, 1e-4, 1e-4, 2e-4, 2e-4];

#[derive(Clone, Copy)]
struct WindowSample {
    at: Instant,
    seconds: f64,
    raw: f64,
    cos: f64,
    sin: f64,
    cos2: f64,
    sin2: f64,
}

impl WindowSample {
    fn features(&self) -> [f64; FEATURES] {
        [1.0, self.seconds, self.cos, self.sin, self.cos2, self.sin2]
    }
}

pub(super) struct HeadingSwayEstimator {
    started: Instant,
    last_time: Option<Instant>,
    last_raw: f64,
    unwrapped: f64,
    phase: f64,
    cadence_reference: f64,
    cadence_smooth: f64,
    cadence_changed_at: Instant,
    last_seen: Option<Instant>,
    frequency_offset: f64,
    coefficients: Option<[f64; FEATURES]>,
    frequency_anchor: Option<(Instant, f64)>,
    window: VecDeque<WindowSample>,
    gram: [[f64; FEATURES]; FEATURES],
    cross: [f64; FEATURES],
    raw_sq: f64,
    residual_ratio: f64,
    raw_rate: f64,
}

impl Default for HeadingSwayEstimator {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            last_time: None,
            last_raw: 0.0,
            unwrapped: 0.0,
            phase: 0.0,
            cadence_reference: 0.0,
            cadence_smooth: 0.0,
            cadence_changed_at: Instant::now(),
            last_seen: None,
            frequency_offset: 0.0,
            coefficients: None,
            frequency_anchor: None,
            window: VecDeque::new(),
            gram: [[0.0; FEATURES]; FEATURES],
            cross: [0.0; FEATURES],
            raw_sq: 0.0,
            residual_ratio: 0.0,
            raw_rate: 0.0,
        }
    }
}

impl HeadingSwayEstimator {
    fn begin(&mut self, now: Instant, raw: f64, cadence_hz: f64) {
        self.started = now;
        self.last_time = Some(now);
        self.last_seen = Some(now);
        self.last_raw = raw;
        self.unwrapped = raw;
        self.phase = 0.0;
        self.frequency_offset = 0.0;
        self.raw_rate = 0.0;
        self.cadence_reference = cadence_hz;
        self.cadence_smooth = cadence_hz;
        self.cadence_changed_at = now;
        self.coefficients = None;
        self.frequency_anchor = None;
        self.residual_ratio = 0.0;
        self.clear_window();
    }

    fn clear_window(&mut self) {
        self.window.clear();
        self.gram = [[0.0; FEATURES]; FEATURES];
        self.cross = [0.0; FEATURES];
        self.raw_sq = 0.0;
    }

    pub(super) fn reset(&mut self) {
        let mut window = std::mem::take(&mut self.window);
        window.clear();
        *self = Self {
            window,
            ..Self::default()
        };
    }

    fn push_sample(&mut self, sample: WindowSample) {
        let features = sample.features();
        for i in 0..FEATURES {
            self.cross[i] += features[i] * sample.raw;
            for j in 0..FEATURES {
                self.gram[i][j] += features[i] * features[j];
            }
        }
        self.raw_sq += sample.raw * sample.raw;
        self.window.push_back(sample);
    }

    fn pop_sample(&mut self) -> Option<WindowSample> {
        let sample = self.window.pop_front()?;
        let features = sample.features();
        for i in 0..FEATURES {
            self.cross[i] -= features[i] * sample.raw;
            for j in 0..FEATURES {
                self.gram[i][j] -= features[i] * features[j];
            }
        }
        self.raw_sq -= sample.raw * sample.raw;
        Some(sample)
    }

    /// Feed one body heading. `cadence_hz` is the alternating-step cadence
    /// from the fresh bilateral gait stream; `None` passes raw heading through
    /// and restarts learning, so still, single-shoe and precision steps do not
    /// inherit a stale sway estimate.
    pub(super) fn update(
        &mut self,
        now: Instant,
        raw_degrees: f64,
        cadence_hz: Option<f64>,
    ) -> f64 {
        let cadence_hz = cadence_hz.filter(|value| valid_cadence(*value));
        let Some(cadence_hz) = cadence_hz else {
            // Short cadence gaps (single support or precision troughs) keep the
            // learned sway and coast the phase, but pass raw heading so a
            // single-shoe step never receives an unverified sway correction.
            let coasting = self.last_seen.is_some_and(|seen| {
                now.saturating_duration_since(seen).as_secs_f64() <= MAX_CADENCE_GAP_SECONDS
            });
            if coasting
                && self.coefficients.is_some()
                && let (Some(last_time), Some(seen)) = (self.last_time, self.last_seen)
            {
                let dt = now.saturating_duration_since(last_time).as_secs_f64();
                let gap = now.saturating_duration_since(seen).as_secs_f64();
                if (MIN_DT_SECONDS..=MAX_DT_SECONDS).contains(&dt) && gap >= 0.0 {
                    // Keep `last_seen` at the last valid cadence sample so a long
                    // absence of cadence eventually resets the phase instead of
                    // coasting forever across a stop or a new gait episode.
                    self.last_time = Some(now);
                    let delta = angle_delta(raw_degrees, self.last_raw);
                    let raw = self.unwrapped + delta;
                    self.last_raw = raw_degrees;
                    self.unwrapped = raw;
                    let rate_alpha = 1.0 - (-dt / TURN_RATE_SMOOTH_SECONDS).exp();
                    self.raw_rate += rate_alpha * (delta / dt - self.raw_rate);
                    let stride_hz = 0.5 * self.cadence_smooth.max(MIN_STEP_HZ);
                    let omega = TAU * stride_hz + self.frequency_offset;
                    self.phase = (self.phase + omega * dt).rem_euclid(TAU);
                    self.clear_window();
                    return raw_degrees;
                }
            }
            self.reset();
            return raw_degrees;
        };
        let Some(last_time) = self.last_time else {
            self.begin(now, raw_degrees, cadence_hz);
            return raw_degrees;
        };
        let dt = now.saturating_duration_since(last_time).as_secs_f64();
        if !(MIN_DT_SECONDS..=MAX_DT_SECONDS).contains(&dt) {
            self.begin(now, raw_degrees, cadence_hz);
            return raw_degrees;
        }

        self.last_seen = Some(now);
        self.last_time = Some(now);
        let delta = angle_delta(raw_degrees, self.last_raw);
        let raw = self.unwrapped + delta;
        self.last_raw = raw_degrees;
        self.unwrapped = raw;
        let rate_alpha = 1.0 - (-dt / TURN_RATE_SMOOTH_SECONDS).exp();
        self.raw_rate += rate_alpha * (delta / dt - self.raw_rate);
        let seconds = now.saturating_duration_since(self.started).as_secs_f64();

        if self.cadence_smooth <= 0.0 {
            self.cadence_smooth = cadence_hz;
        } else {
            let cadence_alpha = 1.0 - (-dt / CADENCE_SMOOTH_TAU_SECONDS).exp();
            self.cadence_smooth += cadence_alpha * (cadence_hz - self.cadence_smooth);
        }
        if (cadence_hz - self.cadence_reference).abs() > 0.20 {
            self.cadence_reference = cadence_hz;
            self.cadence_changed_at = now;
        }
        let stride_hz = 0.5 * self.cadence_smooth.max(MIN_STEP_HZ);
        let base_omega = TAU * stride_hz;
        let frequency_limit = MAX_FREQUENCY_OFFSET_FRACTION * base_omega;
        self.frequency_offset = self
            .frequency_offset
            .clamp(-frequency_limit, frequency_limit);
        let omega = base_omega + self.frequency_offset;
        self.phase = (self.phase + omega * dt).rem_euclid(TAU);
        let (sin, cos) = self.phase.sin_cos();
        let (sin2, cos2) = (2.0 * self.phase).sin_cos();

        self.push_sample(WindowSample {
            at: now,
            seconds,
            raw,
            cos,
            sin,
            cos2,
            sin2,
        });
        let window_strides = if self.residual_ratio <= CONFIDENT_RESIDUAL_RATIO {
            CONFIDENT_WINDOW_STRIDES
        } else {
            WINDOW_STRIDES
        };
        let stride = Duration::from_secs_f64(window_strides / stride_hz);
        while self
            .window
            .front()
            .is_some_and(|sample| now.saturating_duration_since(sample.at) > stride)
        {
            self.pop_sample();
        }

        let filled =
            now.saturating_duration_since(self.started).as_secs_f64() >= FILL_FRACTION / stride_hz;
        let count = self.window.len();
        if count < FEATURES + 2 {
            return wrap_heading(raw);
        }

        let first = self.window.front().expect("window not empty");
        let last = self.window.back().expect("window not empty");
        let mean_seconds = self.gram[0][1] / count as f64;
        let half_span =
            (0.5 * (last.at.saturating_duration_since(first.at)).as_secs_f64()).max(0.05);
        let solution = self.solve(mean_seconds, half_span);

        let held = self
            .coefficients
            .map_or(0.0, |c| c[2] * cos + c[3] * sin + c[4] * cos2 + c[5] * sin2);

        let solution = match solution {
            Some(solution) => solution,
            None => return wrap_heading(raw),
        };
        let normalized_cross = [
            self.cross[0],
            (self.cross[1] - mean_seconds * self.cross[0]) / half_span,
            self.cross[2],
            self.cross[3],
            self.cross[4],
            self.cross[5],
        ];
        let explained: f64 = solution
            .iter()
            .zip(normalized_cross)
            .map(|(coefficient, value)| coefficient * value)
            .sum();
        let residual_rms = ((self.raw_sq - explained).max(0.0) / count as f64).sqrt();
        let sway_rms = (0.5
            * (solution[2] * solution[2]
                + solution[3] * solution[3]
                + solution[4] * solution[4]
                + solution[5] * solution[5]))
            .sqrt();
        if residual_rms.is_finite() && sway_rms.is_finite() {
            self.residual_ratio = residual_rms / sway_rms.max(1e-6);
        }
        let normalized_now = (seconds - mean_seconds) / half_span;
        let predicted_now = solution[0] + solution[1] * normalized_now;
        let innovation = raw - (predicted_now + held);
        // A turn or abrupt change contaminates the regression window. Hold the
        // learned sway while the local trend is turning or the fit misses badly.
        let window_ready = seconds >= WINDOW_STRIDES / stride_hz;
        let paused = innovation.abs() > TURN_GATE_DEGREES
            || (window_ready && self.raw_rate.abs() > TURN_RATE_PAUSE_DEGREES_PER_SECOND);
        if paused {
            // A turn or disturbance must not teach a false stride frequency.
            self.frequency_offset = 0.0;
            self.frequency_anchor = None;
        }

        if filled && !paused {
            if self.coefficients.is_none() {
                self.coefficients = Some(solution);
            } else if let Some(coefficients) = self.coefficients.as_mut() {
                let blend = 1.0 - (-dt / COEFFICIENT_TAU_SECONDS).exp();
                for (value, target) in coefficients.iter_mut().zip(solution) {
                    *value += blend * (target - *value);
                }
            }
            if let Some(coefficients) = self.coefficients {
                let (a, b) = (coefficients[2], coefficients[3]);
                let window_filled = now.saturating_duration_since(self.started).as_secs_f64()
                    >= WINDOW_STRIDES / stride_hz;
                if a * a + b * b > MIN_COEFFICIENT_MAGNITUDE_SQUARED && window_filled {
                    let theta = a.atan2(b);
                    match self.frequency_anchor {
                        None => self.frequency_anchor = Some((now, theta)),
                        Some((anchor_time, anchor_theta)) => {
                            let elapsed = now.saturating_duration_since(anchor_time).as_secs_f64();
                            if elapsed >= FREQUENCY_UPDATE_SECONDS {
                                let delta = (theta - anchor_theta + std::f64::consts::PI)
                                    .rem_euclid(TAU)
                                    - std::f64::consts::PI;
                                let rate = delta / elapsed;
                                if rate.abs() < MAX_FREQUENCY_RATE {
                                    let alpha = 1.0 - (-elapsed / FREQUENCY_TAU_SECONDS).exp();
                                    self.frequency_offset += alpha * (rate - self.frequency_offset);
                                    self.frequency_offset = self
                                        .frequency_offset
                                        .clamp(-frequency_limit, frequency_limit);
                                }
                                self.frequency_anchor = Some((now, theta));
                            }
                        }
                    }
                } else {
                    self.frequency_anchor = None;
                }
            }
        }

        let Some(coefficients) = self.coefficients else {
            return wrap_heading(raw);
        };
        let sway = coefficients[2] * cos
            + coefficients[3] * sin
            + coefficients[4] * cos2
            + coefficients[5] * sin2;
        wrap_heading(raw - sway)
    }

    fn solve(&self, mean_seconds: f64, half_span: f64) -> Option<[f64; FEATURES]> {
        let count = self.window.len() as f64;
        let mut matrix = [[0.0; FEATURES]; FEATURES];
        let mut vector = [0.0; FEATURES];

        vector[0] = self.cross[0];
        vector[1] = (self.cross[1] - mean_seconds * self.cross[0]) / half_span;
        vector[2..].copy_from_slice(&self.cross[2..]);

        for i in 0..FEATURES {
            for j in 0..FEATURES {
                matrix[i][j] = match (i, j) {
                    (0, 1) | (1, 0) => 0.0,
                    (1, 1) => {
                        (self.gram[1][1] - 2.0 * mean_seconds * self.gram[0][1]
                            + mean_seconds * mean_seconds * self.gram[0][0])
                            / (half_span * half_span)
                    }
                    (1, j) => (self.gram[1][j] - mean_seconds * self.gram[0][j]) / half_span,
                    (i, 1) => (self.gram[i][1] - mean_seconds * self.gram[i][0]) / half_span,
                    _ => self.gram[i][j],
                };
            }
        }
        for i in 0..FEATURES {
            matrix[i][i] += RIDGE[i] * count;
        }
        solve_linear(matrix, vector)
    }
}

fn wrap_heading(angle: f64) -> f64 {
    (angle + 180.0).rem_euclid(360.0) - 180.0
}

fn solve_linear(
    mut matrix: [[f64; FEATURES]; FEATURES],
    mut vector: [f64; FEATURES],
) -> Option<[f64; FEATURES]> {
    for column in 0..FEATURES {
        let pivot = (column..FEATURES)
            .max_by(|&a, &b| matrix[a][column].abs().total_cmp(&matrix[b][column].abs()))?;
        if matrix[pivot][column].abs() < 1e-12 {
            return None;
        }
        if pivot != column {
            matrix.swap(pivot, column);
            vector.swap(pivot, column);
        }
        let divisor = matrix[column][column];
        for row in column + 1..FEATURES {
            let factor = matrix[row][column] / divisor;
            if factor == 0.0 {
                continue;
            }
            matrix[row][column] = 0.0;
            for c in column + 1..FEATURES {
                matrix[row][c] -= factor * matrix[column][c];
            }
            vector[row] -= factor * vector[column];
        }
    }
    let mut solution = [0.0; FEATURES];
    for row in (0..FEATURES).rev() {
        let mut value = vector[row];
        for column in row + 1..FEATURES {
            value -= matrix[row][column] * solution[column];
        }
        solution[row] = value / matrix[row][row];
    }
    solution
        .iter()
        .all(|value| value.is_finite())
        .then_some(solution)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        rate_hz: f64,
        step_hz: f64,
        seconds: f64,
        truth: impl Fn(f64) -> f64,
    ) -> (f64, f64, f64) {
        let start = Instant::now();
        let mut estimator = HeadingSwayEstimator::default();
        let mut raw_sq = 0.0;
        let mut filtered_sq = 0.0;
        let mut count = 0usize;
        let steps = (seconds * rate_hz) as usize;
        for n in 0..steps {
            let t = n as f64 / rate_hz;
            let heading = truth(t);
            let raw = heading + 8.0 * (TAU * 1.1 * t + 0.3).sin();
            let filtered = estimator.update(start + Duration::from_secs_f64(t), raw, Some(step_hz));
            if t >= 5.0 {
                let raw_error = angle_delta(raw, heading);
                let filtered_error = angle_delta(filtered, heading);
                raw_sq += raw_error * raw_error;
                filtered_sq += filtered_error * filtered_error;
                count += 1;
            }
        }
        (
            (raw_sq / count as f64).sqrt(),
            (filtered_sq / count as f64).sqrt(),
            count as f64,
        )
    }

    #[test]
    fn cancels_stride_sway_without_removing_heading() {
        for rate in [50.0, 100.0, 200.0] {
            let (raw, filtered, _) = run(rate, 2.2, 12.0, |t| 37.0 + 12.0 * t);
            assert!(raw > 5.0, "rate={rate} raw={raw}");
            assert!(
                filtered < raw * 0.45,
                "rate={rate} raw={raw:.2} filtered={filtered:.2}"
            );
        }
    }

    #[test]
    fn preserves_a_rapid_direction_change() {
        let start = Instant::now();
        let mut estimator = HeadingSwayEstimator::default();
        let mut after_turn = 0.0;
        let mut error_after_turn = f64::INFINITY;
        let turn_at = 8.0;
        for n in 0..(12.0 * 100.0) as usize {
            let t = n as f64 / 100.0;
            let heading = if t < turn_at { 25.0 } else { 115.0 };
            let raw = heading + 8.0 * (TAU * 1.1 * t).sin();
            let filtered = estimator.update(start + Duration::from_secs_f64(t), raw, Some(2.2));
            if (t - turn_at - 0.05).abs() < 0.005 {
                after_turn = filtered;
            }
            if t >= turn_at + 0.15 {
                error_after_turn = error_after_turn.min(angle_delta(filtered, heading).abs());
            }
            assert!(filtered.is_finite());
        }
        let moved = angle_delta(after_turn, 25.0);
        assert!(moved > 75.0, "turn response was {moved:.2} degrees");
        assert!(
            error_after_turn < 4.0,
            "post-turn error {error_after_turn:.2}"
        );
    }

    #[test]
    fn steady_state_updates_do_not_allocate() {
        let start = Instant::now();
        let mut estimator = HeadingSwayEstimator::default();
        for n in 0..400 {
            let t = n as f64 / 100.0;
            let heading = 20.0 + 8.0 * (TAU * 1.1 * t).sin();
            estimator.update(start + Duration::from_secs_f64(t), heading, Some(2.2));
        }
        let (_, allocations) = crate::alloc_probe::count(|| {
            for n in 400..600 {
                let t = n as f64 / 100.0;
                let heading = 20.0 + 8.0 * (TAU * 1.1 * t).sin();
                estimator.update(start + Duration::from_secs_f64(t), heading, Some(2.2));
            }
        });
        assert_eq!(allocations, 0, "heading estimator allocated: {allocations}");
    }

    #[test]
    fn passes_raw_heading_when_cadence_is_unavailable() {
        let start = Instant::now();
        let mut estimator = HeadingSwayEstimator::default();
        for (n, raw) in [-120.0, 45.0, 179.0].into_iter().enumerate() {
            let result = estimator.update(start + Duration::from_millis(n as u64 * 10), raw, None);
            assert_eq!(result, raw);
        }
        let filtered = estimator.update(start + Duration::from_millis(30), -170.0, Some(2.0));
        assert_eq!(filtered, -170.0);
    }
}

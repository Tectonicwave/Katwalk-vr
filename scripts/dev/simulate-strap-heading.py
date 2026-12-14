#!/usr/bin/env python3
"""Deterministic causal heading-filter comparison. Simulated truth, not measured torso truth."""

import math
import random
import json
import statistics
import argparse
from pathlib import Path

import numpy as np


TURN_RATE_THRESHOLD_DEGREES_PER_SECOND = 10


def wrap(x):
    return (x + 180) % 360 - 180


def trace(seed):
    rng = random.Random(seed)
    hz = rng.choice([60, 85, 90, 133, 250])
    times = np.arange(0, 12, 1 / hz)
    body = np.zeros(len(times))
    velocity = np.zeros(len(times))
    hmd = np.zeros(len(times))

    # Independent head look, smooth turns, abrupt reversals and wrap crossings.
    base = rng.uniform(-180, 180)
    turn = rng.choice([60, 90, 120, 180])
    sign = rng.choice([-1, 1])
    for i, t in enumerate(times):
        def ramp(a, b, delta):
            u = min(1, max(0, (t - a) / (b - a)))
            return delta * (u * u * (3 - 2 * u))

        body[i] = base + sign * (
            ramp(2, 3, turn)
            + ramp(4, 4.5, -turn)
            + ramp(6, 7.7, 180)
            + ramp(8.5, 9.0, -90)
        )
        hmd[i] = body[i] + 65 * math.sin(2 * math.pi * .32 * t)

    # Strap lag and gait wobble are deliberately varied, not inferred ground truth.
    lag = rng.uniform(.015, .13)
    gait_frequency = rng.uniform(.8, 3.5)
    amplitude = rng.uniform(.5, 18)
    phase = rng.uniform(0, math.tau)
    offset = rng.uniform(-3, 3)
    gait = np.where((times > 1) & (times < 10), 1, .10)
    measured = (
        np.interp(times - lag, times, body)
        + gait * amplitude * np.sin(math.tau * gait_frequency * times + phase)
        + offset
        + np.array([rng.gauss(0, .8) for _ in times])
    )

    # Relative calibration at the start, eliminate the fixed sensor origin.
    measured -= measured[0] - body[0]
    return times, body, measured, hmd


def filter_trace(times, measured, kind, a, b=0):
    level = measured[0]
    velocity = 0.0
    slow = level
    filtered = [level]
    x1 = x2 = y1 = y2 = level
    if kind == 'coherence':
        slow = 0.0

    for i in range(1, len(times)):
        dt = times[i] - times[i - 1]
        sample = measured[i]
        if kind == 'raw':
            level = sample
        elif kind == 'ema':
            level += -math.expm1(-dt / a) * (sample - level)
        elif kind == 'lead':
            # two-stage velocity estimate, limited lead; no extrapolation of missing samples
            previous_level = level
            level += -math.expm1(-dt / a) * (sample - level)
            velocity += -math.expm1(-dt / a) * ((level - previous_level) / dt - velocity)
        elif kind == 'coherence':
            # Smooth inconsistent back-and-forth angular motion; use the
            # current measurement for sustained rotations. All data causal.
            rate = (sample - measured[i - 1]) / dt
            gain = -math.expm1(-dt / b)
            velocity += gain * (rate - velocity)
            slow += gain * (abs(rate) - slow)
            coherence = min(1.0, abs(velocity) / max(1.0, slow))
            level += -math.expm1(-dt / a) * (sample - level)
            filtered.append(level + (sample - level) * coherence ** 2)
            continue
        elif kind == 'notch':
            # unity DC gain; filter periodic sway without a long averaging window.
            angular_frequency = math.tau * a * dt
            alpha = math.sin(angular_frequency) / (2 * b)
            cosine = math.cos(angular_frequency)
            denominator = 1 + alpha
            level = (
                sample - 2 * cosine * x1 + x2 + 2 * cosine * y1 - (1 - alpha) * y2
            ) / denominator
            x2, x1 = x1, sample
            y2, y1 = y1, level
        elif kind == 'ab':
            prediction = level + velocity * dt
            # critically damped alpha-beta tracking at a fixed time scale
            pole = math.exp(-dt / a)
            error = sample - prediction
            level = prediction + (1 - pole * pole) * error
            velocity += (1 - pole) ** 2 / dt * error

        filtered.append(level + (b * velocity if kind == 'lead' else 0))

    return np.array(filtered)


def score(rows, params):
    mean_squared_errors = []
    straight = []
    turn = []
    stopped_errors = []
    maximum_errors = []
    for t, body, measured, hmd in rows:
        filtered = filter_trace(t, measured, *params)
        error = wrap(filtered - body)
        turning = np.abs(np.gradient(body, t)) > TURN_RATE_THRESHOLD_DEGREES_PER_SECOND
        mean_squared_errors.append(float(np.mean(error ** 2)))
        straight.extend(error[~turning])
        turn.extend(error[turning])
        maximum_errors.append(float(np.max(np.abs(error))))

    straight_error_rmse = float(np.sqrt(np.mean(np.square(straight))))
    turn_error_rmse = float(np.sqrt(np.mean(np.square(turn))))

    # Equal straight/turn contribution, so long straight periods cannot hide turn lag.
    return dict(
        score=round(math.hypot(straight_error_rmse, turn_error_rmse), 4),
        straight_rmse=round(straight_error_rmse, 3),
        turn_rmse=round(turn_error_rmse, 3),
        all_rmse=round(math.sqrt(statistics.mean(mean_squared_errors)), 3),
        p95=round(float(np.percentile(np.abs(straight + turn), 95)), 3),
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, required=True)
    a = parser.parse_args()
    training = [trace(i) for i in range(48)]
    holdout = [trace(i) for i in range(1000, 1048)]
    raw_baseline = ('raw', 0, 0)
    params = (
        [raw_baseline]
        + [('ema', x, 0) for x in [.04, .08, .12, .16, .22, .30]]
        + [
            ('lead', x, y)
            for x in [.06, .10, .14, .18, .22, .28]
            for y in [0, .04, .08, .12, .16, .20]
        ]
        + [('ab', x, 0) for x in [.04, .06, .08, .10, .12, .16, .20, .25, .30]]
        + [('notch', f, q) for f in [1.5, 2.0, 2.5, 3.0] for q in [.5, 1.0, 2.0, 4.0]]
        + [('coherence', a, b) for a in [.06, .12, .20, .30] for b in [.08, .15, .25, .4]]
    )
    ranking = sorted([(score(training, x), x) for x in params], key=lambda x: x[0]['score'])
    best = ranking[0][1]
    baseline = score(holdout, raw_baseline)
    validated = score(holdout, best)
    result = {
        'train_seeds': 48,
        'holdout_seeds': 48,
        'candidates': len(params),
        'selected': best,
        'training_top': ranking[:8],
        'held_raw': baseline,
        'held_selected': validated,
        'synthetic_only': True,
    }
    a.out.write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()

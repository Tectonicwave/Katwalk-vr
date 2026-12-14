#!/usr/bin/env python3
"""Causal direction and sharp-turn pace hypotheses, with labeled and synthetic data.
No measured torso position or in-game trajectory is available. Height/weight labels
are coverage categories, not a conversion from mass to optical sensor counts.
"""

import math
import json
import random
import statistics
import argparse
import pathlib

import numpy as np


# Replay thresholds in the same magnitude units as the synthetic foot vectors.
MIN_FOOT_MAGNITUDE = 20
PAIRED_FILTER_MIN_MAGNITUDE = 400
MOTION_TIMEOUT_SECONDS = .23
INITIAL_SAMPLE_SECONDS = .011
SHARP_TURN_DEGREES = 90
DIRECTION_RESPONSE_SECONDS = .133333

ACTIVE_WALK_END_SECONDS = 7.5

# Each fixture applies until (but not including) its end time.
DIRECTION_STAGES = (
    (3, 0),
    (4.5, 45),
    (5.5, 90),
    (6.5, -90),
    (ACTIVE_WALK_END_SECONDS, 180),
)


def fixture_direction(sample_time):
    for end_time, direction in DIRECTION_STAGES:
        if sample_time < end_time:
            return direction

    return 0


def wrap(a):
    return (a + 180) % 360 - 180


def ang(v):
    return math.degrees(math.atan2(v[0], v[1]))


def vec(a):
    return np.array([math.sin(math.radians(a)), math.cos(math.radians(a))])


def q(v, f):
    return float(np.quantile(v, f)) if len(v) else 0.0


def smoothstep(x):
    x = min(1, max(0, x))
    return x * x * (3 - 2 * x)


def replay(data, window, tau, gate):
    # Equal-foot direction consensus, not strongest-foot selection.
    # Per-foot direction averages are weighted by credible contact magnitude.
    directions = []
    previous_direction = 0.0
    previous_vector = None
    feet = [None, None]
    last_motion_at = None
    previous_time = None

    for t, heading, left_foot, right_foot in data:
        dt = INITIAL_SAMPLE_SECONDS if previous_time is None else t - previous_time
        previous_time = t
        magnitudes = [np.linalg.norm(left_foot), np.linalg.norm(right_foot)]
        valid = [i for i, a in enumerate(magnitudes) if a >= MIN_FOOT_MAGNITUDE]
        if valid:
            last_motion_at = t
        if last_motion_at is None or t - last_motion_at > MOTION_TIMEOUT_SECONDS:
            feet = [None, None]
            directions.append(previous_direction)
            continue

        net = sum(
            (v for v, a in zip([left_foot, right_foot], magnitudes) if a >= MIN_FOOT_MAGNITUDE),
            np.zeros(2),
        )
        if np.linalg.norm(net) < MIN_FOOT_MAGNITUDE:
            directions.append(previous_direction)
            continue

        raw_direction = ang(net)
        # No paired filtering for fine steps, lateral single-foot changes, or reversals.
        for i, v in enumerate([left_foot, right_foot]):
            a = magnitudes[i]
            if a < MIN_FOOT_MAGNITUDE:
                continue

            unit_vector = v / a
            if (
                feet[i] is None
                or t - feet[i][2] > window
                or abs(wrap(ang(unit_vector) - ang(feet[i][0]))) >= gate
            ):
                feet[i] = (unit_vector.copy(), a, t)
            else:
                previous_vector, weight, previous_sample_at = feet[i]
                gain = -math.expm1(-dt / tau)
                # Credibility favors the faster, more informative part of each stance,
                # but the combined feet each have equal weight.
                new_weight = (1 - gain) * weight + gain * a
                feet[i] = (
                    ((1 - gain) * weight * previous_vector + gain * a * unit_vector) / new_weight,
                    new_weight,
                    t,
                )

        paired = all(f is not None and t - f[2] <= window for f in feet)
        candidate = raw_direction
        if (
            paired
            and max(magnitudes) >= PAIRED_FILTER_MIN_MAGNITUDE
            and abs(wrap(ang(feet[0][0]) - ang(feet[1][0]))) < gate
            and abs(wrap(raw_direction - previous_direction)) < gate
        ):
            candidate = ang(
                feet[0][0] / max(1e-9, np.linalg.norm(feet[0][0]))
                + feet[1][0] / max(1e-9, np.linalg.norm(feet[1][0]))
            )

        delta = wrap(candidate - previous_direction)
        if abs(delta) >= SHARP_TURN_DEGREES or max(magnitudes) < PAIRED_FILTER_MIN_MAGNITUDE:
            previous_direction = candidate
        else:
            previous_direction += (
                -math.expm1(-dt / (DIRECTION_RESPONSE_SECONDS / (1 + 3 * min(1, abs(delta) / SHARP_TURN_DEGREES)))) * delta
            )
        directions.append(previous_direction)

    return np.array(directions)


def synthetic(seed):
    rng = random.Random(seed)
    # broad overlapping coverage, not biometric predictions.
    profile = [
        '1.55-1.69m / 45-70kg',
        '1.70-1.84m / 55-100kg',
        '1.85-2.00m / 80-125kg',
    ][seed % 3]
    hz = rng.choice([55, 85, 90, 133, 250])
    step_frequency = rng.uniform(.65, 1.65)
    duty = rng.uniform(.45, .73)
    amplitude = rng.uniform(400, 3300)
    bias = [rng.uniform(0, 20), -rng.uniform(0, 20)]
    asymmetry = rng.uniform(.65, 1.5)
    times = np.arange(0, 9, 1 / hz)
    truth = []
    data = []
    phase = rng.random()

    for sample_time in times:
        # deliberate diagonals and strafes, stationary turns, circular walk.
        angle = fixture_direction(sample_time)
        magnitude = amplitude if sample_time < ACTIVE_WALK_END_SECONDS else 60
        yaw = 0 if sample_time < 1.4 else min(220, max(0, (sample_time - 1.4) * 110))
        heading = (
            yaw + rng.uniform(-1, 1)
            + rng.uniform(1, 8) * math.sin(2 * math.pi * step_frequency * sample_time)
        )
        foot_vectors = []
        for i in range(2):
            stance_phase = (sample_time * step_frequency + phase + i * .5) % 1
            foot_amplitude = (
                magnitude
                * (math.sin(math.pi * stance_phase / duty) if stance_phase < duty else 0)
                * (asymmetry if i == 1 else 1)
            )
            foot_angle = angle + bias[i] + rng.gauss(
                0, 3 + 10 * (1 - min(1, foot_amplitude / max(1, magnitude)))
            )
            foot_vectors.append(
                vec(foot_angle) * max(0, foot_amplitude)
                + np.array([rng.gauss(0, 2), rng.gauss(0, 2)])
            )

        data.append((sample_time, heading, *foot_vectors))
        truth.append(angle)

    return profile, data, np.array(truth)


def score(data, truth, params):
    directions = replay(data, *params)
    times = np.array([x[0] for x in data])
    errors = np.abs(wrap(directions - truth))
    active = np.array([
        max(np.linalg.norm(x[2]), np.linalg.norm(x[3])) >= MIN_FOOT_MAGNITUDE
        for x in data
    ])
    stable = active & (times > .5) & (
        (times < 2.8)
        | ((times > 3.4) & (times < 4.4))
        | ((times > 4.9) & (times < 5.4))
        | ((times > 5.9) & (times < 6.4))
        | ((times > 6.9) & (times < 7.4))
    )
    transition = active & ~stable & (times < ACTIVE_WALK_END_SECONDS)

    return (
        float(np.mean(errors[stable] ** 2)),
        float(np.mean(errors[transition] ** 2)),
        q(errors[stable], .9),
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=pathlib.Path, required=True)
    args = parser.parse_args()

    training = [synthetic(i) for i in range(36)]
    holdout = [synthetic(i) for i in range(1000, 1096)]
    baseline_params = (0.0, .1, 70.0)
    candidates = [baseline_params] + [
        (w, t, g)
        for w in [.25, .4, .55, .7]
        for t in [.045, .09, .15]
        for g in [45.0, 60.0, 75.0, 90.0]
    ]

    def aggregate(rows, params):
        metrics = np.array([score(d, y, params) for _, d, y in rows])
        return {
            'score': round(
                float(np.sqrt(np.mean(metrics[:, 0])) + .5 * np.sqrt(np.mean(metrics[:, 1]))), 3
            ),
            'stable_rmse': round(float(np.sqrt(np.mean(metrics[:, 0]))), 3),
            'transition_rmse': round(float(np.sqrt(np.mean(metrics[:, 1]))), 3),
            'mean_stable_p90': round(float(np.mean(metrics[:, 2])), 3),
        }

    ranked = sorted([(aggregate(training, c), c) for c in candidates], key=lambda x: x[0]['score'])
    best = ranked[0][1]
    groups = {}
    for profile in set(x[0] for x in holdout):
        g = [x for x in holdout if x[0] == profile]
        groups[profile] = {
            'cases': len(g),
            'baseline': aggregate(g, baseline_params),
            'best': aggregate(g, best),
        }

    result = {
        'candidates': len(candidates),
        'training': len(training),
        'holdout': len(holdout),
        'best': best,
        'top': ranked[:5],
        'held_baseline': aggregate(holdout, baseline_params),
        'held_best': aggregate(holdout, best),
        'groups': groups,
        'assumptions': (
            'Synthetic gait amplitude, duty cycle, bias, friction and rates varied independently of size label.'
        ),
    }
    args.out.write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()

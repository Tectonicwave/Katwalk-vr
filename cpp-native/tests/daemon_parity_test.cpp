#include "daemon_core.hpp"
#include <cassert>
#include <cmath>
#include <iostream>
#include <bit>
#include <limits>
#include <unistd.h>
#include <sys/stat.h>

using namespace kat;
using namespace std::chrono_literals;

static std::vector<std::uint8_t> hex(const std::string& value) {
    std::vector<std::uint8_t> bytes;

    for (size_t i = 0; i < value.size(); i += 2)
        bytes.push_back(static_cast<std::uint8_t>(std::stoul(value.substr(i, 2), nullptr, 16)));

    return bytes;
}

static void parser_parity() {
    SensorDecoder decoder;
    // Captured status frames from the Rust decoder tests: the body sensor
    // is in slot 2, not slot 0. Roles must follow the actual status bytes.
    decoder.parse(hex("1f55aa000032000200f71a05ffffffffffffff00000000000800000000000000"));
    decoder.parse(hex("1f55aa000032010300006205ffffffffffffff00000000002400000000000000"));
    decoder.parse(hex("1f55aa0000320201007e570426000000000000ffffff00000000000000000000"));
    auto foot =
        decoder.parse(hex("1f55aa0000300001004e20f71a05ffffffffffffff0000000000070000000000"),
                      true);
    assert(foot.kind == "foot_left" && foot.foot.has_value());
    assert(foot.foot->first == 0 && foot.foot->second == 0);
    auto invalid = foot.raw;
    invalid[7] = 0x31;
    assert(!decoder.parse(invalid).foot.has_value());
    auto body =
        decoder.parse(hex("1f55aa0000300204dcab1af7e64126000000000000ffffff0000000000000000"));
    assert(body.kind == "body" && body.quat.has_value());
    auto right =
        decoder.parse(hex("1f55aa0000300101000745006205ffffffffffffff0000000000240000000000"));
    assert(right.kind == "foot_right" && right.foot.has_value());

    auto prefixed = hex("1f55aa0000300204dcab1af7e64126000000000000ffffff0000000000000000");
    prefixed.insert(prefixed.begin(), {0xde, 0xad, 0xbe});
    const auto aligned = align_frame(prefixed);
    assert(aligned.data() == prefixed.data() + 3);
    assert(aligned.size() == prefixed.size() - 3);
    const auto aligned_frame = decoder.parse(aligned, true);
    assert(aligned_frame.kind == "body" && aligned_frame.raw.size() == aligned.size());
    // The streaming path parses without retaining raw bytes; only the recorder
    // asks for them, so the hot path carries no per-packet copy.
    assert(decoder.parse(aligned).raw.empty());
    assert(decoder.parse(aligned, true).raw.size() == aligned.size());

    // The span length is the parser's complete readable extent even when the
    // backing allocation contains the remainder of a valid packet.
    SensorDecoder bounded;
    bounded.parse(hex("1f55aa0000320201007e570426000000000000ffffff00000000000000000000"));
    const auto body_bytes = hex("1f55aa0000300204dcab1af7e64126000000000000ffffff0000000000000000");

    for (std::size_t length = 0; length < 15; ++length) {
        const auto truncated =
            bounded.parse(std::span<const std::uint8_t>(body_bytes.data(), length));
        assert(!truncated.quat.has_value());
    }

    SensorDecoder bounded_status;
    const auto status_bytes =
        hex("1f55aa0000320201007e570426000000000000ffffff00000000000000000000");

    for (std::size_t length = 0; length < 12; ++length) {
        const auto truncated =
            bounded_status.parse(std::span<const std::uint8_t>(status_bytes.data(), length));
        assert(!truncated.role.has_value());
    }

    bounded_status.parse(status_bytes);
    bounded_status.parse(hex("1f55aa000032000200f71a05ffffffffffffff00000000000800000000000000"));
    const auto foot_bytes = hex("1f55aa0000300001004e20f71a05ffffffffffffff0000000000070000000000");

    for (std::size_t length = 0; length < 25; ++length) {
        const auto truncated =
            bounded_status.parse(std::span<const std::uint8_t>(foot_bytes.data(), length));
        assert(!truncated.foot.has_value());
    }
}

// Optical quality decoding mirrors the Rust C2 admission rules byte for byte.
static void optical_parity() {
    SensorDecoder decoder;
    // Motion packets are usable only once the status packets have identified the
    // receiver slot: slot 0 carries the left foot (role 2), as in the captured
    // status frames above.
    decoder.parse(hex("1f55aa000032000200f71a05ffffffffffffff00000000000800000000000000"));
    // Shoe position report: 4-byte header, type 0x30, left slot, position mode,
    // idle marker 4e 20 at bytes 9-10, x/y at 21-24, quality byte 26.
    const auto report = [](std::uint8_t quality, bool with_quality, std::uint8_t meta_lo,
                           std::uint8_t meta_hi, std::int16_t x, std::int16_t y) {
        std::vector<std::uint8_t> bytes = {
            0x1f, 0x55, 0xaa, 0x00, 0x00, 0x30, 0x00, 0x01, 0x00, meta_lo, meta_hi, 0xf7,
            0x1a, 0x05, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x07, quality, 0x00};
        bytes[21] = static_cast<std::uint8_t>(static_cast<std::uint16_t>(x) & 0xff);
        bytes[22] = static_cast<std::uint8_t>(static_cast<std::uint16_t>(x) >> 8);
        bytes[23] = static_cast<std::uint8_t>(static_cast<std::uint16_t>(y) & 0xff);
        bytes[24] = static_cast<std::uint8_t>(static_cast<std::uint16_t>(y) >> 8);
        if (!with_quality)
            bytes.resize(26);
        return bytes;
    };

    const auto good = decoder.parse(report(36, true, 0x00, 0x00, 120, -40));
    assert(good.kind == "foot_left" && good.foot.has_value());
    assert(good.foot->first == 120 && good.foot->second == -40);
    assert(good.optical_present && good.optical_quality == 36 && good.optical_metadata == 0);
    assert(!good.idle);

    // Optical idle metadata 0x4e20 is the alternate representation: on the wire
    // its little-endian bytes are [20, 4e], distinct from the legacy raw idle
    // marker [4e, 20] that sets frame.idle.
    const auto optical_idle = decoder.parse(report(36, true, 0x20, 0x4e, 0, 0));
    assert(!optical_idle.idle);
    assert(optical_idle.optical_present && optical_idle.optical_metadata == kOpticalIdleWord);

    const auto short_report = decoder.parse(report(0, false, 0x00, 0x00, 10, 10));
    assert(short_report.kind == "foot_left" && short_report.foot.has_value());
    assert(!short_report.optical_present);

    // Admission: quality >= 25 with non-idle metadata admits on quality-capable
    // receivers; anything else (low quality, missing quality, 0x4e20 metadata)
    // is contact-idle there. Receivers without quality support ignore the gate.
    auto frame_with = [](bool present, std::uint8_t quality, std::int16_t metadata, bool idle) {
        SensorFrame frame;
        frame.optical_present = present;
        frame.optical_quality = quality;
        frame.optical_metadata = metadata;
        frame.idle = idle;
        return frame;
    };
    auto admit = [&](const SensorFrame& frame, bool supported) {
        return !optical_contact_idle(frame, supported);
    };
    assert(admit(good, true));
    const SensorFrame low = frame_with(true, 24, 0, false);
    assert(!admit(low, true));
    const SensorFrame boundary = frame_with(true, kMinOpticalQuality, 0, false);
    assert(admit(boundary, true));
    const SensorFrame missing = frame_with(false, 0, 0, false);
    assert(!admit(missing, true));
    const SensorFrame meta_idle = frame_with(true, 200, kOpticalIdleWord, false);
    assert(!admit(meta_idle, true));
    const SensorFrame legacy_idle = frame_with(false, 0, 0, true);
    assert(!admit(legacy_idle, true) && !admit(legacy_idle, false));
    assert(admit(low, false) && admit(missing, false) && admit(meta_idle, false));
    assert(admit(good, false));
}

// Bilateral direction behaviour in gait mode, matching the validated Rust
// pipeline: immediate sharp turns, rejected weak slips, smoothed small changes
// and calibration-gated yaw correction.
static void paired_direction() {
    const std::array<double, 4> q{1., 0., 0., 0.};
    const std::pair<std::int16_t, std::int16_t> zero{0, 0};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;

    auto gait_model = [](double paired) {
        LocomotionParams p;
        p.pace_model = 1.0;
        p.paired_steering = paired;
        return LocomotionModel(p);
    };

    // Alternating strong forward steps at 11 ms sampling.
    auto walk_forward = [&](LocomotionModel& model, int frames, int frame0,
                            int magnitude = 1400) {
        LocomotionState state{};
        for (int i = 0; i < frames; ++i) {
            const bool left_step = i % 2 == 0;
            state = model.update(q, left_step ? std::optional<std::pair<std::int16_t, std::int16_t>>{std::pair{0, static_cast<std::int16_t>(magnitude)}}
                                              : std::nullopt,
                                 left_step ? std::nullopt
                                           : std::optional<std::pair<std::int16_t, std::int16_t>>{std::pair{0, static_cast<std::int16_t>(magnitude)}},
                                 true, true, start + (frame0 + i) * 11ms);
        }
        return state;
    };

    // A sharp lateral net direction (>= reversal angle) applies immediately,
    // provided the pulse is strong enough against the recent gait amplitude.
    {
        LocomotionModel model = gait_model(1.0);
        const auto base = walk_forward(model, 150, 0);
        assert(std::abs(base.direction - base.heading) < 10.0);

        LocomotionState state{};
        for (int i = 0; i < 3; ++i)
            state = model.update(q, std::pair<std::int16_t, std::int16_t>{1200, 0},
                                 std::pair<std::int16_t, std::int16_t>{1200, 0}, true, true,
                                 start + (150 + i) * 11ms);

        const double jump = std::abs(state.direction - state.heading -
                                     (base.direction - base.heading));
        assert(jump > 45.0);
    }

    // A small net direction change is smoothed, not applied in one frame.
    {
        LocomotionModel model = gait_model(1.0);
        walk_forward(model, 150, 0);

        double previous = 0.0;
        bool first = true;
        double max_step = 0.0;
        for (int i = 0; i < 120; ++i) {
            const auto state = model.update(q, std::pair<std::int16_t, std::int16_t>{300, 520},
                                            std::pair<std::int16_t, std::int16_t>{300, 520}, true,
                                            true, start + (150 + i) * 11ms);
            const double relative = state.direction - state.heading;
            if (!first) {
                double step = std::abs(relative - previous);
                if (step > 180.0)
                    step = 360.0 - step;
                max_step = std::max(max_step, step);
            }
            previous = relative;
            first = false;
        }
        assert(max_step < 12.0);
    }

    // Weak slips below the deadzone never move the direction.
    {
        LocomotionModel model = gait_model(1.0);
        const auto base = walk_forward(model, 150, 0);
        const double baseline = base.direction - base.heading;

        for (int i = 0; i < 60; ++i) {
            const bool left_step = i % 2 == 0;
            const auto state = model.update(
                q, left_step ? std::optional<std::pair<std::int16_t, std::int16_t>>{std::pair{20, 0}}
                             : std::nullopt,
                left_step ? std::nullopt
                          : std::optional<std::pair<std::int16_t, std::int16_t>>{std::pair{20, 0}},
                true, true, start + (150 + i) * 11ms);
            const double relative = state.direction - state.heading;
            double delta = std::abs(relative - baseline);
            if (delta > 180.0)
                delta = 360.0 - delta;
            assert(delta < 5.0);
        }
    }

    // Yaw calibration shifts the measured direction only when paired steering
    // is enabled; with the default (0.0) the biases must stay inert. The fade
    // band withdraws the bias at high pace, so hold the steady-state pace inside
    // the band (speed 2.0, band 1.5..2.5 -> half weight on a 30 degree bias).
    {
        auto calibrated_model = [](double paired) {
            LocomotionParams p;
            p.pace_model = 1.0;
            p.paired_steering = paired;
            p.walk_speed_type = 0.0;
            p.cruise_enabled = 0.0;
            p.gait_yaw_fade_start = 1.5;
            p.gait_yaw_fade_end = 2.5;
            p.left_gait_yaw = 30.0;
            p.right_gait_yaw = 30.0;
            p.left_gait_yaw_fast = 30.0;
            p.right_gait_yaw_fast = 30.0;
            return LocomotionModel(p);
        };

        LocomotionModel inert = calibrated_model(0.0);
        LocomotionModel corrected = calibrated_model(1.0);
        const auto plain = walk_forward(inert, 200, 0, 700);
        const auto biased = walk_forward(corrected, 200, 0, 700);

        auto angle_gap = [](double a, double b) {
            double delta = std::abs(a - b);
            if (delta > 180.0)
                delta = 360.0 - delta;
            return delta;
        };
        const double plain_gap = angle_gap(plain.direction - plain.heading, 0.0);
        const double shift =
            angle_gap(biased.direction - biased.heading, plain.direction - plain.heading);
        assert(plain_gap < 10.0);
        assert(shift >= 5.0 && shift <= 30.0);
    }
}
static void gait_episode_safety() {
    using Foot = std::pair<std::int16_t, std::int16_t>;
    const std::array<double, 4> q{1., 0., 0., 0.};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;
    LocomotionParams p;
    p.pace_model = 1.0;
    p.paired_steering = 1.0;
    LocomotionModel model(p);
    LocomotionState state;
    for (int i = 0; i < 200; ++i)
        state = model.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, start + i * 11ms);
    assert(state.speed > 4.0 && state.sprinting);
    state = model.update(q, Foot{0, 1800}, Foot{0, -1800}, true, true, start + 2200ms);
    assert(state.speed == 0.0 && !state.moving && !state.sprinting);
    // A new episode after a full stop must respond as a fresh model to small
    // lateral steps rather than using the old sprint's gait-energy memory.
    const auto at = start + 2500ms;
    model.update(q, Foot{0, 0}, Foot{0, 0}, false, false, at);
    const auto fresh_step = Foot{80, 0};
    LocomotionModel fresh(p);
    fresh.update(q, Foot{0, 0}, Foot{0, 0}, false, false, at);
    const auto expected = fresh.update(q, fresh_step, Foot{0, 0}, true, false, at + 11ms);
    state = model.update(q, fresh_step, Foot{0, 0}, true, false, at + 11ms);
    assert(expected.speed > 0.0 && std::abs(state.speed - expected.speed) < 1e-10);
    assert(std::abs(angle_confine(state.direction - expected.direction)) < 1e-10);
    assert(!state.sprinting);
    // Transport expiry must immediately clear both movement and sprint.
    state = model.update(q, std::nullopt, std::nullopt, false, false, at + 22ms);
    assert(state.speed == 0.0 && !state.sprinting);
    std::cout << "Opposing shoe cancellation, new precision episode, stale transport: PASS\n";
}

static void steering_and_sprint_consistency() {
    using Foot = std::pair<std::int16_t, std::int16_t>;
    const std::array<double, 4> q{1., 0., 0., 0.};
    LocomotionParams p;
    p.pace_model = 1.0;
    p.paired_steering = 1.0;
    p.deadzone = 20.0;
    p.accel_up = 0.6;
    p.accel_down = 0.8;
    const auto start = std::chrono::steady_clock::time_point{} + 100s;
    LocomotionModel model(p);
    for (int i = 0; i < 200; ++i)
        model.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, start + i * 10ms);
    const auto slip = model.update(q, Foot{40, 23}, Foot{0, 0}, true, true, start + 2000ms);
    assert(std::abs(angle_confine(slip.direction - slip.heading)) < 12.);
    LocomotionState turn;
    for (int i = 1; i <= 15; ++i)
        turn = model.update(q, Foot{1559, 900}, Foot{1559, 900}, true, true,
                            start + 2000ms + i * 10ms);
    assert(std::abs(angle_confine(turn.direction - turn.heading + 60.)) < 5.);
    // Isolate the sprint state machine with fixed target pace and exact timestamps.
    p.walk_speed_type = 1.;
    p.constant_speed = 4.5;
    p.sprint_threshold = 4.25;
    LocomotionModel sprint(p);
    auto t = start;
    auto at_speed = [&](double speed) {
        assert(sprint.set("constant_speed", speed));
        sprint.set_speed(speed);
        return sprint.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, t);
    };
    for (int i = 0; i <= 20; ++i, t += 10ms) {
        const auto r = at_speed(4.5);
        assert(r.sprinting == (i == 20));
    }
    assert(at_speed(3.95).sprinting);
    t += 60ms;
    assert(at_speed(3.95).sprinting);
    t += 5ms;
    assert(at_speed(4.5).sprinting); // recovery clears the below-threshold timer
    t += 10ms;
    assert(at_speed(3.95).sprinting);
    t += 69ms;
    assert(at_speed(3.95).sprinting);
    t += 1ms;
    assert(!at_speed(3.95).sprinting);
    t += 1ms;
    assert(!at_speed(4.5).sprinting);
    t += 200ms;
    assert(at_speed(4.5).sprinting);
    t += 10ms;
    assert(!at_speed(3.8).sprinting); // genuine slowing is not delayed
    t += 10ms;
    assert(!at_speed(4.5).sprinting);
    t += 200ms;
    assert(at_speed(4.5).sprinting);
    t += 10ms;
    const auto reverse = sprint.update(q, Foot{0, -1800}, Foot{0, -1800}, true, true, t);
    assert(!reverse.sprinting && std::abs(angle_confine(reverse.direction - reverse.heading)) > 175.);
    // Re-engage in the new direction, then lose one shoe.
    for (int i = 0; i <= 20; ++i) {
        t += 10ms;
        sprint.set_speed(4.5);
        auto r = sprint.update(q, Foot{0, -1800}, Foot{0, -1800}, true, true, t);
        assert(r.sprinting == (i == 20));
    }
    t += 10ms;
    assert(!sprint.update(q, Foot{0, -1800}, std::nullopt, true, false, t).sprinting);
    std::cout << "Weak steering slip, deliberate turn, bounded sprint release and stale/reversal reset: PASS\n";
}

static void locomotion_parity() {
    const std::array<double, 4> q{1., 0., 0., 0.};
    const std::pair<std::int16_t, std::int16_t> zero{0, 0};
    const auto start = std::chrono::steady_clock::now();
    auto stable = [&](LocomotionModel& model, std::pair<std::int16_t, std::int16_t> foot) {
        LocomotionState state;

        for (int i = 0; i < 120; ++i)
            state = model.update(q, foot, zero, true, false, start + i * 11ms);

        return state;
    };
    LocomotionModel forward, backward, left, right;
    const auto f = stable(forward, {0, 600});
    const auto b = stable(backward, {0, -600});
    const auto l = stable(left, {600, 0});
    const auto r = stable(right, {-600, 0});
    assert(f.moving && f.speed > 0.);
    assert(stick_from_state(f.direction - f.heading, f.speed).second > 0.);
    assert(stick_from_state(b.direction - b.heading, b.speed).second < 0.);
    const auto lx = stick_from_state(l.direction - l.heading, l.speed).first;
    const auto rx = stick_from_state(r.direction - r.heading, r.speed).first;
    assert(lx * rx < 0. && std::abs(lx + rx) < 1e-8);
    LocomotionModel doubled;
    assert(doubled.set("forward_sens", 2.0));
    assert(std::abs(stable(doubled, {0, 600}).speed / f.speed - 2.) < 0.05);
    LocomotionModel deadzone;
    assert(!stable(deadzone, {5, 5}).moving);
    auto [sx, sy] = stick_from_state(37., 9999.);
    assert(std::hypot(sx, sy) <= 1.000001);
    assert(stick_from_state(0., 8., 90.).first < -0.99);
}

// Locomotion behavioural regression assertions.
// Explicit timestamps keep gait/cadence tests independent of wall time.
static void test_legacy_stick_mapping() {
    const auto stopped = stick_from_state(0., 0.);
    assert(stopped.first == 0. && stopped.second == 0.);
    assert(std::abs(stick_from_state(0., 4., 0., 8.).second - .5) < 1e-9);
    assert(stick_from_state(180., 8.).second < -.99);
    assert(stick_from_state(90., 8.).first > .99 && stick_from_state(-90., 8.).first < -.99);
}

static void test_legacy_heading() {
    const std::array<double, 4> orientation{1.0, 0.0, 0.0, 0.0};
    const std::pair<std::int16_t, std::int16_t> stationary{0, 0};
    const std::pair<std::int16_t, std::int16_t> forward{0, 600};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;

    const double radians = 45. * std::acos(-1.) / 360.;
    LocomotionModel heading_model;
    const auto headed =
        heading_model.update(std::array<double, 4>{std::cos(radians), 0., std::sin(radians), 0.},
                             forward, stationary, true, false, start);
    assert(std::abs(headed.heading + 45.) < 1e-9 &&
           std::abs(headed.direction - headed.heading) < 1e-9);
    const auto tiny = heading_model.update(orientation, std::pair<std::int16_t, std::int16_t>{5, 5},
                                           stationary, true, false, start + 11ms);
    assert(std::abs(tiny.direction - tiny.heading) < 1e-9);
}

static double settled_legacy_speed(LocomotionModel& model,
                                   std::pair<std::int16_t, std::int16_t> foot) {
    const std::array<double, 4> orientation{1.0, 0.0, 0.0, 0.0};
    const std::pair<std::int16_t, std::int16_t> stationary{0, 0};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;

    LocomotionState state;

    for (int i = 0; i < 120; ++i)
        state = model.update(orientation, foot, stationary, true, false, start + i * 11ms);

    return state.speed;
}

static void test_legacy_direction_sensitivity() {
    const std::pair<std::int16_t, std::int16_t> backward{0, -600};
    const std::pair<std::int16_t, std::int16_t> side{600, 0};

    LocomotionModel lateral_base;
    LocomotionModel lateral_half;
    LocomotionModel lateral_forward;
    LocomotionModel back_base;
    LocomotionModel back_half;

    assert(lateral_half.set("lateral_sens", .5));
    assert(lateral_forward.set("forward_sens", 3.));
    assert(back_half.set("back_sens", .5));

    const double lateral = settled_legacy_speed(lateral_base, side);
    assert(std::abs(settled_legacy_speed(lateral_half, side) / lateral - .5) < .05);
    assert(std::abs(settled_legacy_speed(lateral_forward, side) / lateral - 1.) < .05);
    assert(std::abs(settled_legacy_speed(back_half, backward) /
                        settled_legacy_speed(back_base, backward) -
                    .5) < .05);
}

static void test_legacy_constant_speed() {
    LocomotionModel constant_small;
    LocomotionModel constant_big;

    for (auto* model : {&constant_small, &constant_big}) {
        assert(model->set("walk_speed_type", 1.));
        assert(model->set("constant_speed", 4.));
    }

    assert(std::abs(
               settled_legacy_speed(constant_small, std::pair<std::int16_t, std::int16_t>{0, 120}) -
               4.) < .2);
    assert(std::abs(
               settled_legacy_speed(constant_big, std::pair<std::int16_t, std::int16_t>{0, 2000}) -
               4.) < .2);
}

static void test_legacy_cadence() {
    const std::array<double, 4> orientation{1.0, 0.0, 0.0, 0.0};
    const std::pair<std::int16_t, std::int16_t> stationary{0, 0};
    const std::pair<std::int16_t, std::int16_t> forward{0, 600};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;

    auto footfall = [&](LocomotionModel& model, bool left, auto now) {
        model.update(orientation, stationary, stationary, false, false, now);

        return model.update(orientation, left ? forward : stationary, left ? stationary : forward,
                            left, !left, now);
    };

    LocomotionModel cadence;

    assert(footfall(cadence, true, start).cadence_spm == 0);

    for (int i = 1; i < 6; ++i)
        assert(footfall(cadence, true, start + i * 300ms).steps == 1);

    LocomotionModel alternating;
    LocomotionState state;

    for (int i = 0; i < 12; ++i)
        state = footfall(alternating, i % 2 == 0, start + i * 500ms);

    assert(state.steps == 12 && std::abs(state.cadence_spm - 120) <= 15);

    for (int i = 0; i < 20; ++i)
        state = alternating.update(orientation, stationary, stationary, false, false,
                                   start + 11s + i * 11ms);

    assert(state.cadence_spm < 30);
}

static void test_legacy_cruise() {
    const std::array<double, 4> orientation{1.0, 0.0, 0.0, 0.0};
    const std::pair<std::int16_t, std::int16_t> stationary{0, 0};
    const std::pair<std::int16_t, std::int16_t> forward{0, 600};
    const std::pair<std::int16_t, std::int16_t> backward{0, -600};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;

    auto cruise = [&](bool enabled, bool release) {
        LocomotionModel model;

        assert(model.set("cruise_enabled", enabled ? 1. : 0.));
        assert(model.set("cruise_speed", 3.5));
        assert(model.set("cruise_engage_s", 1.));
        LocomotionState state;

        for (int i = 0; i < 20; ++i)
            state = model.update(orientation, forward, stationary, true, false, start + i * 100ms);

        if (release)
            model.update(orientation, backward, stationary, true, false, start + 2s);

        for (int i = 0; i < 20; ++i)
            state = model.update(orientation, stationary, stationary, false, false,
                                 start + 2100ms + i * 100ms);

        return state;
    };

    const auto latched = cruise(true, false);
    assert(latched.moving && latched.speed >= 3.4);
    assert(cruise(true, true).speed < .5);
    assert(cruise(false, false).speed < .5);
}

static void test_cruise_requires_continuous_motion() {
    using Foot = std::pair<std::int16_t, std::int16_t>;
    const std::array<double, 4> q{1., 0., 0., 0.};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;
    LocomotionParams p;
    p.pace_model = 1.;
    p.paired_steering = 1.;
    p.deadzone = 20.;
    p.accel_up = .6;
    p.accel_down = .8;
    p.cruise_enabled = 1.;
    p.cruise_engage_s = 1.;
    p.cruise_speed = 3.5;
    LocomotionModel m(p);
    auto tick = [&](int ms, int y) {
        const Foot f{0, static_cast<std::int16_t>(y)};
        return m.update(q, f, f, y != 0, y != 0, start + ms * 1ms);
    };
    for (int ms = 0; ms < 200; ms += 10)
        tick(ms, 1800);
    for (int ms = 200; ms < 1200; ms += 10) {
        const auto state = tick(ms, 0);
        if (ms >= 430)
            assert(!state.moving && state.speed == 0.);
    }
    // Returning after the engagement deadline must not activate cruise.
    assert(tick(1200, 100).speed < 1.);
    for (int ms = 1210; ms <= 2250; ms += 10)
        tick(ms, 1800);
    LocomotionState state;
    for (int ms = 2260; ms <= 2600; ms += 10)
        state = tick(ms, 0);
    assert(state.moving && state.speed >= p.cruise_speed);
    // A backward step still releases an already engaged cruise.
    for (int ms = 2610; ms <= 2850; ms += 10)
        tick(ms, -1800);
    for (int ms = 2860; ms <= 3200; ms += 10)
        state = tick(ms, 0);
    assert(!state.moving && state.speed == 0.);
}

static void modern_response() {
    const std::array<double, 4> q{1., 0., 0., 0.};
    const std::pair<std::int16_t, std::int16_t> zero{0, 0};
    const auto start = std::chrono::steady_clock::now();
    auto replay = [&](double mode, int period_us) {
        LocomotionParams p;
        p.pace_model = mode;
        LocomotionModel model(p);
        int rise = -1, fall = -1;
        LocomotionState state;
        // The gait RMS estimator has a longer physical time constant. Give
        // it a sustained step separately; keep the original 770ms benchmark
        // identical for legacy versus responsive.
        const int stop = mode == 1.0 ? 2110000 : 880000;

        for (int us = 0; us <= stop + 1000000; us += period_us) {
            const bool walking = us >= 110000 && us < stop;
            state = model.update(q,
                                 std::pair<std::int16_t, std::int16_t>{
                                     0, static_cast<std::int16_t>(walking ? 1400 : 0)},
                                 zero, true, true, start + std::chrono::microseconds(us));
            assert(std::isfinite(state.speed));

            if (walking && state.speed >= 3.6 && rise < 0)
                rise = us - 110000;

            if (us >= stop && state.speed <= .4 && fall < 0)
                fall = us - stop;
        }

        assert(state.speed == 0.0);
        assert(rise >= 0 && fall >= 0);

        return std::pair{rise, fall};
    };
    const auto legacy = replay(0.0, 11000);
    const auto responsive = replay(2.0, 11000);
    const auto faster_reports = replay(2.0, 3667);
    const auto gait = replay(1.0, 11000);
    assert(responsive.first < legacy.first / 2);
    assert(responsive.second < legacy.second);
    assert(std::abs(faster_reports.first - responsive.first) < 33000);
    assert(gait.first >= 0);
    LocomotionParams p;
    p.pace_model = 2.0;
    LocomotionModel model(p);

    for (int i = 0; i < 100; ++i)
        model.update(q, std::pair<std::int16_t, std::int16_t>{0, 1400}, zero, true, true,
                     start + i * 11ms);

    auto reverse = model.update(q, std::pair<std::int16_t, std::int16_t>{0, -140}, zero, true, true,
                                start + 1100ms);
    assert(reverse.speed <= .400001);
    assert(stick_from_state(reverse.direction - reverse.heading, reverse.speed).second < 0.);
    model.reset_motion();
    assert(model.update(q, std::nullopt, std::nullopt, false, false, start + 1111ms).speed == 0.);
    std::cout << "Measured-input replay (11 ms sampling): rise " << legacy.first / 1000 << " -> "
              << responsive.first / 1000 << " ms; stop " << legacy.second / 1000 << " -> "
              << responsive.second / 1000 << " ms; report-rate invariance and reversal PASS\n";
}

static void hmd_pose_freshness() {
    char path[] = "/tmp/katwalk-pose-test-XXXXXX";
    const int fd = ::mkstemp(path);
    assert(fd >= 0);
    auto pose = [&](std::uint32_t seq, std::uint32_t valid, float yaw,
                    std::uint32_t recenter = 0) {
        std::array<std::uint8_t, 168> bytes{};
        auto put = [&](size_t offset, std::uint32_t value) {
            for (unsigned n = 0; n < 4; ++n)
                bytes[offset + n] = (value >> (8 * n)) & 255;
        };
        put(0, seq);
        put(4, valid);
        put(160, std::bit_cast<std::uint32_t>(yaw));
        put(164, recenter);
        assert(::pwrite(fd, bytes.data(), bytes.size(), 0) == static_cast<ssize_t>(bytes.size()));
    };
    pose(1, 1, 40.f);
    HmdYaw reader(path);
    assert(reader.start());
    const auto t = std::chrono::steady_clock::now();
    auto readout = reader.poll(t);
    assert(!readout.yaw && !readout.recenter);
    pose(2, 1, 42.f);
    readout = reader.poll(t + 11ms);
    assert(readout.yaw == 42.0 && !readout.recenter);
    pose(3, 1, 42.f, 1);
    readout = reader.poll(t + 12ms);
    assert(readout.yaw == 42.0 && readout.recenter);
    readout = reader.poll(t + 13ms);
    assert(readout.yaw == 42.0 && !readout.recenter);
    pose(4, 0, 42.f, 1);
    readout = reader.poll(t + 22ms);
    assert(!readout.yaw && !readout.recenter);
    pose(5, 1, std::numeric_limits<float>::quiet_NaN(), 1);
    readout = reader.poll(t + 33ms);
    assert(!readout.yaw && !readout.recenter);
    pose(6, 1, 20.f, 2);
    readout = reader.poll(t + 44ms);
    assert(readout.yaw == 20.0 && readout.recenter);
    pose(7, 1, 20.f);
    readout = reader.poll(t + 45ms);
    assert(readout.yaw == 20.0 && !readout.recenter);
    pose(8, 1, 20.f, 1);
    readout = reader.poll(t + 46ms);
    assert(readout.yaw == 20.0 && readout.recenter);
    pose(9, 1, 20.f);
    readout = reader.poll(t + 3s);
    assert(readout.yaw == 20.0 && !readout.recenter);
    pose(10, 1, 20.f, 1);
    readout = reader.poll(t + 3s + 10ms);
    assert(readout.yaw == 20.0 && readout.recenter);
    pose(11, 1, 20.f, 0);
    readout = reader.poll(t + 3s + 20ms);
    assert(readout.yaw == 20.0 && !readout.recenter);
    pose(12, 1, 20.f, 1);
    readout = reader.poll(t + 3s + 30ms);
    assert(readout.yaw == 20.0 && readout.recenter);
    pose(0, 1, 20.f, 5);
    readout = reader.poll(t + 3s + 40ms);
    assert(!readout.yaw && !readout.recenter);
    pose(13, 1, 20.f, 5);
    readout = reader.poll(t + 3s + 50ms);
    assert(!readout.yaw && !readout.recenter);
    pose(14, 1, 20.f, 5);
    readout = reader.poll(t + 3s + 60ms);
    assert(readout.yaw == 20.0 && !readout.recenter);
    reader.stop();
    ::close(fd);

    assert(::chmod(path, 0666) == 0);
    HmdYaw writable(path);
    assert(!writable.start());
    assert(!writable.poll(t).yaw);
    assert(::chmod(path, 0600) == 0);

    const std::string hardlink = std::string(path) + "-link";
    assert(::link(path, hardlink.c_str()) == 0);
    HmdYaw linked(path);
    assert(!linked.start());
    assert(::unlink(hardlink.c_str()) == 0);

    assert(::unlink(path) == 0);
    std::cout << "HMD pose freshness, ownership checks and invalid-heading rejection: PASS\n";
}

static void test_uinput_batch_writes() {
    std::array<input_event, 5> events{};
    events[0].type = EV_ABS;
    events[0].code = ABS_X;
    events[0].value = 123;
    events[1].type = EV_ABS;
    events[1].code = ABS_Y;
    events[1].value = -456;
    events[2].type = EV_KEY;
    events[2].code = BTN_THUMBL;
    events[2].value = 1;
    events[3].type = EV_KEY;
    events[3].code = BTN_A;
    events[4].type = EV_SYN;
    events[4].code = SYN_REPORT;
    constexpr auto bytes = sizeof(input_event);
    int calls = 0;
    write_uinput_events(42, events, [&](int fd, const void* ptr, std::size_t size) -> ssize_t {
        assert(fd == 42 && ptr == events.data() && size == events.size() * bytes);
        ++calls;
        return static_cast<ssize_t>(size);
    });
    assert(calls == 1);

    calls = 0;
    write_uinput_events(42, events, [&](int fd, const void* ptr, std::size_t size) -> ssize_t {
        assert(fd == 42);
        ++calls;
        if (calls <= 2) {
            assert(ptr == events.data() && size == 5 * bytes);
            if (calls == 1) {
                errno = EINTR;
                return -1;
            }
            return static_cast<ssize_t>(2 * bytes);
        }
        assert(ptr == events.data() + 2 && size == 3 * bytes);
        return static_cast<ssize_t>(size);
    });
    assert(calls == 3);

    for (const auto result : {ssize_t{0}, ssize_t{1}, static_cast<ssize_t>(6 * bytes),
                              ssize_t{-1}}) {
        calls = 0;
        bool rejected = false;
        try {
            write_uinput_events(42, events, [&](int, const void*, std::size_t) -> ssize_t {
                ++calls;
                errno = EAGAIN;
                return result;
            });
        } catch (const std::system_error& error) {
            rejected = error.code().value() == (result < 0 ? EAGAIN : EIO);
        }
        assert(rejected && calls == 1);
    }
    std::cout << "uinput batch: one write, aligned partial progress, EINTR and failure guards PASS\n";
}

static void test_vr_output_paths() {
    char directory_name[] = "/tmp/katwalk-output-test-XXXXXX";
    const auto* created = ::mkdtemp(directory_name);
    assert(created);
    const fs::path directory(created);

    const auto unrelated = directory / "unrelated";
    std::ofstream(unrelated) << "keep this file";
    const auto symlink = directory / "symlink";
    const auto hardlink = directory / "hardlink";
    const auto fifo = directory / "fifo";

    fs::create_symlink(unrelated, symlink);
    fs::create_hard_link(unrelated, hardlink);
    assert(::mkfifo(fifo.c_str(), 0600) == 0);

    HmdYaw fifo_reader(fifo.string());
    assert(!fifo_reader.start());

    for (const auto& path : {symlink, hardlink, fifo}) {
        bool rejected = false;

        try {
            StickWriter writer({path});
        } catch (const std::runtime_error&) {
            rejected = true;
        }

        assert(rejected);
    }

    std::ifstream input(unrelated);
    std::string contents;
    std::getline(input, contents);
    assert(contents == "keep this file");

    const auto output = directory / "input";

    {
        StickWriter writer({output, output});
        writer.write(0.25, -0.5, true);
        std::array<std::uint8_t, 16> bytes{};
        std::ifstream stream(output, std::ios::binary);
        stream.read(reinterpret_cast<char*>(bytes.data()), bytes.size());

        assert(stream.good());
        assert(bytes == encode_stick_frame(0.25, -0.5, true, false, 2));
    }

    std::array<std::uint8_t, 16> final{};
    std::ifstream stream(output, std::ios::binary);
    stream.read(reinterpret_cast<char*>(final.data()), final.size());
    assert(stream.good());
    assert(final == encode_stick_frame(0, 0, false, false, 3));

    fs::remove_all(directory);
    std::cout << "VR output paths: unsafe targets rejected, neutral shutdown PASS\n";
}

static void test_heading_scale_invariance() {
    // A quaternion and a nonzero scalar multiple encode the same orientation.
    for (double yaw : {-179., -100., -45., 0., 45., 100., 179.}) {
        const double half = yaw * 3.14159265358979323846 / 360.;
        const std::array<double, 4> unit{std::cos(half), 0., std::sin(half), 0.};
        for (double scale : {0.95, 0.99, 1.01, 1.05, -1.0}) {
            auto q = unit;
            for (auto& v : q) v *= scale;
            assert(valid_quaternion(q));
            assert(std::abs(angle_confine(heading_deg(q) - heading_deg(unit))) < 1e-9);
        }
    }
}

static void test_gait_expiry_before_returning_step() {
    using Foot = std::pair<std::int16_t, std::int16_t>;
    const std::array<double, 4> q{1., 0., 0., 0.};
    const auto start = std::chrono::steady_clock::time_point{} + 100s;
    LocomotionParams p;
    p.pace_model = 1.;
    p.paired_steering = 1.;
    p.deadzone = 20.;
    p.accel_up = .6;
    p.accel_down = .8;
    for (int gap : {230, 231, 249}) {
        LocomotionModel model(p);
        auto at = start;
        for (int i = 0; i < 200; ++i, at += 10ms)
            model.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, at);
        const auto last = at - 10ms;
        for (int delay = 10; delay < gap; delay += 10)
            model.update(q, Foot{0, 0}, Foot{0, 0}, false, false, last + std::chrono::milliseconds(delay));
        auto state = model.update(q, Foot{30, 0}, Foot{0, 0}, true, false,
                                  last + std::chrono::milliseconds(gap));
        const auto [x, y] = stick_for_game(state, p, {}, 0., {}, 0);
        assert(x < 0. && std::abs(y) < 1e-9 && state.speed < .2 && !state.sprinting);
    }
}

static void test_shared_heading_and_pace_settings() {
    LocomotionParams p;
    p.pace_model = 1.0;
    p.speed_headroom = 1.2;
    LocomotionState state;
    state.heading = -78.0;
    state.direction = -78.0;
    state.speed = 2.5;
    auto stick = [&](std::optional<double> head, double body_reference,
                     std::optional<double> head_reference, std::uint32_t seq) {
        return stick_for_game(state, p, head, body_reference, head_reference, seq);
    };
    auto [x, y] = stick(120., 0., std::nullopt, 0);
    assert(std::abs(x) < 1e-10 && std::abs(y - .5) < 1e-10);
    // Body/head rotations cancel if the player is looking along the new body
    // heading. A gaze change alone changes the game-relative stick, not the
    // world direction. The calibration origins need not be equal.
    state.heading = -48.;
    state.direction = -48.;
    std::tie(x, y) = stick(62., -78., 32., 1);
    assert(std::abs(x) < 1e-10 && std::abs(y - .5) < 1e-10);
    std::tie(x, y) = stick(152., -78., 32., 1);
    assert(std::abs(x - .5) < 1e-10 && std::abs(y) < 1e-10);
    state.direction += 90.;
    std::tie(x, y) = stick(62., -78., 32., 1);
    assert(std::abs(x - .5) < 1e-10 && std::abs(y) < 1e-10);
    p.heading_mode = 1.;
    std::tie(x, y) = stick(-170., 170., 80., 2);
    assert(std::abs(x - .5) < 1e-10 && std::abs(y) < 1e-10);
    // Body-only recenter cannot acquire an unmeasured HMD reference.
    p.heading_mode = 0.;
    state.direction = state.heading;
    assert(stick(140., -78., std::nullopt, 1) ==
           stick(std::nullopt, -78., std::nullopt, 1));
    // Wrap crossings represent small physical rotations.
    state.heading = state.direction = -179.;
    std::tie(x, y) = stick(-179., 179., 179., 1);
    assert(std::abs(x) < 1e-10 && std::abs(y - .5) < 1e-10);

    p.heading_mode = 1.;
    double previous = 0.;
    for (int i = 0; i <= 700; ++i) {
        state.speed = i / 100.;
        const auto [sx, sy] = stick(std::nullopt, 0., std::nullopt, 0);
        const double magnitude = std::hypot(sx, sy);
        assert(magnitude >= previous - 1e-12 && magnitude <= 1. + 1e-12);
        if (i <= 400) assert(std::abs(magnitude - state.speed / 5.) < 1e-10);
        if (i == 500) assert(std::abs(magnitude - .95) < 1e-10);
        if (i >= 600) assert(std::abs(magnitude - 1.) < 1e-10);
        previous = magnitude;
    }
    state.speed = 5.;
    p.walk_speed_type = 1.;
    assert(std::abs(stick(std::nullopt, 0., std::nullopt, 0).second - 1.) < 1e-10);
    p.walk_speed_type = 0.;
    p.cruise_enabled = 1.;
    assert(std::abs(stick(std::nullopt, 0., std::nullopt, 0).second - 1.) < 1e-10);

    // Exercise effective profile merging, not merely direct parameter parsing.
    const Json store = {{"active", "default"},
        {"profiles", {{"default", {{"turn_slowdown", .25}, {"speed_headroom", 1.2}}}}},
        {"game_overrides", {{"611670", {{"heading_mode", 1.}, {"speed_headroom", 1.3}}}}}};
    const auto loaded = LocomotionParams::from_json(effective_profile(store, "611670"));
    assert(loaded.turn_slowdown == .25 && loaded.heading_mode == 1. &&
           loaded.speed_headroom == 1.3);

    using Foot = std::pair<std::int16_t, std::int16_t>;
    const auto start = std::chrono::steady_clock::time_point{} + 100s;
    auto orientation = [](double heading) {
        const double half = -heading * 3.14159265358979323846 / 360.;
        return std::array<double, 4>{std::cos(half), 0., std::sin(half), 0.};
    };
    for (bool sway : {false, true}) {
        LocomotionParams control;
        control.pace_model = 1.;
        control.paired_steering = 1.;
        control.deadzone = 20.;
        auto slowed = control;
        slowed.turn_slowdown = .25;
        LocomotionModel plain(control), compensated(slowed);
        LocomotionState a, b;
        for (int i = 0; i <= 200; ++i) {
            const double t = i * .01;
            const auto q = orientation(179. + (sway
                ? 4. * std::sin(t * 2. * 3.14159265358979323846 * 1.4) : 90. * t));
            const auto at = start + i * 10ms;
            a = plain.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, at);
            b = compensated.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, at);
            assert(std::abs(angle_confine(a.direction - b.direction)) < 1e-10);
            if (i >= 100)
                assert(std::abs(b.speed / a.speed - (sway ? 1. : .75)) < 1e-9);
        }
        const auto at = start + 2500ms;
        const auto q = orientation(-10.);
        a = plain.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, at);
        b = compensated.update(q, Foot{0, 1800}, Foot{0, 1800}, true, true, at);
        assert(std::abs(a.speed - b.speed) < 1e-10);
    }
    std::cout << "Shared profile heading mode, recenter, speed headroom and sway-safe turn pace: PASS\n";
}

static void test_setting_load_and_update() {
    LocomotionModel model;

    const std::pair<const char*, double LocomotionParams::*> settings[] = {
        {"speed_multiplier", &LocomotionParams::speed_multiplier},
        {"deadzone", &LocomotionParams::deadzone},
        {"accuracy", &LocomotionParams::accuracy},
        {"player_height", &LocomotionParams::player_height},
        {"forward_sens", &LocomotionParams::forward_sens},
        {"lateral_sens", &LocomotionParams::lateral_sens},
        {"back_sens", &LocomotionParams::back_sens},
        {"walk_speed_type", &LocomotionParams::walk_speed_type},
        {"constant_speed", &LocomotionParams::constant_speed},
        {"cruise_enabled", &LocomotionParams::cruise_enabled},
        {"cruise_speed", &LocomotionParams::cruise_speed},
        {"cruise_engage_s", &LocomotionParams::cruise_engage_s},
        {"sprint_threshold", &LocomotionParams::sprint_threshold},
        {"speed_scale", &LocomotionParams::speed_scale},
        {"base_scale", &LocomotionParams::base_scale},
        {"accel_up", &LocomotionParams::accel_up},
        {"accel_down", &LocomotionParams::accel_down},
        {"cadence_gain", &LocomotionParams::cadence_gain},
        {"min_cadence", &LocomotionParams::min_cadence},
        {"pace_model", &LocomotionParams::pace_model},
        {"paired_steering", &LocomotionParams::paired_steering},
        {"left_gait_yaw", &LocomotionParams::left_gait_yaw},
        {"right_gait_yaw", &LocomotionParams::right_gait_yaw},
        {"left_gait_yaw_fast", &LocomotionParams::left_gait_yaw_fast},
        {"right_gait_yaw_fast", &LocomotionParams::right_gait_yaw_fast},
        {"gait_yaw_fade_start", &LocomotionParams::gait_yaw_fade_start},
        {"gait_yaw_fade_end", &LocomotionParams::gait_yaw_fade_end},
        {"turn_slowdown", &LocomotionParams::turn_slowdown},
        {"speed_headroom", &LocomotionParams::speed_headroom},
        {"heading_mode", &LocomotionParams::heading_mode},
    };

    for (const auto& [key, member] : settings) {
        const auto loaded = LocomotionParams::from_json(Json{{key, "1.25"}});
        assert(loaded.*member == 1.25);

        assert(model.set(key, 1.25));
        assert(model.params().*member == 1.25);
    }

    assert(!model.set("unknown", 1.0));
    assert(!model.set("pace_model", 3.0));
    assert(!model.set("deadzone", std::numeric_limits<double>::quiet_NaN()));

    const auto defaults = LocomotionParams{};
    const auto malformed =
        LocomotionParams::from_json(Json{{"deadzone", "1.5junk"}, {"speed_multiplier", "1e999"}});
    assert(malformed.deadzone == defaults.deadzone);
    assert(malformed.speed_multiplier == defaults.speed_multiplier);
}

static void test_decoder_and_batch_properties() {
    uint64_t state = 0x123456789abcdefULL;
    auto next = [&] {
        state = state * 6364136223846793005ULL + 1442695040888963407ULL;
        return static_cast<uint32_t>(state >> 32);
    };
    SensorDecoder decoder;
    for (int iteration = 0; iteration < 5000; ++iteration) {
        std::array<std::uint8_t, 64> bytes{};
        const std::size_t length = next() % bytes.size();
        for (std::size_t i = 0; i < length; ++i)
            bytes[i] = static_cast<std::uint8_t>(next());
        if (iteration % 2 == 0 && length >= 8) {
            bytes[0] = 0x1f;
            bytes[1] = 0x55;
            bytes[2] = 0xaa;
            bytes[5] = (iteration % 3 == 0) ? 0x32 : 0x30;
            bytes[6] = static_cast<std::uint8_t>(next() % 3);
            if (bytes[5] == 0x32 && length >= 12 && (next() & 1))
                bytes[7] = static_cast<std::uint8_t>(next() % 4);
        }
        const auto frame = decoder.parse(std::span(bytes.data(), length));
        if (frame.quat) {
            for (const double value : *frame.quat)
                assert(std::isfinite(value) && std::abs(value) <= 2.0);
        }
        if (frame.battery)
            assert(*frame.battery <= 100);
        if (frame.recenter)
            assert(frame.quat && valid_quaternion(*frame.quat));
    }

    for (std::size_t count = 1; count <= 16; ++count) {
        std::vector<input_event> events(count);
        for (auto& event : events)
            event.value = static_cast<std::int32_t>(next());
        std::size_t next_event = 0;
        int calls = 0;
        write_uinput_events(42, events, [&](int fd, const void* ptr, std::size_t size) -> ssize_t {
            assert(fd == 42);
            assert(ptr == events.data() + next_event);
            assert(size == (count - next_event) * sizeof(input_event));
            assert(++calls < 100);
            const std::uint32_t roll = next();
            if (roll % 7 == 0) {
                errno = EINTR;
                return -1;
            }
            const std::size_t chunk = 1 + ((roll >> 8) % (count - next_event));
            next_event += chunk;
            return static_cast<ssize_t>(chunk * sizeof(input_event));
        });
        assert(next_event == count);
    }
    std::cout << "Randomized decoder and uinput batch properties PASS\n";
}

int main() {
    test_decoder_and_batch_properties();
    test_setting_load_and_update();
    parser_parity();
    optical_parity();
    paired_direction();
    gait_episode_safety();
    steering_and_sprint_consistency();
    test_shared_heading_and_pace_settings();
    test_heading_scale_invariance();
    test_gait_expiry_before_returning_step();
    locomotion_parity();
    test_legacy_stick_mapping();
    test_legacy_heading();
    test_legacy_direction_sensitivity();
    test_legacy_constant_speed();
    test_legacy_cadence();
    test_legacy_cruise();
    test_cruise_requires_continuous_motion();
    modern_response();
    hmd_pose_freshness();
    test_uinput_batch_writes();
    test_vr_output_paths();
    std::cout << "Independent captured-frame and locomotion parity checks: PASS\n";
}

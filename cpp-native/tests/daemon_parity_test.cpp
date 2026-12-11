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
        decoder.parse(hex("1f55aa0000300001004e20f71a05ffffffffffffff0000000000070000000000"));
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
    const auto aligned_frame = decoder.parse(aligned);
    assert(aligned_frame.kind == "body" && aligned_frame.raw.size() == aligned.size());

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
    auto pose = [&](std::uint32_t seq, std::uint32_t valid, float yaw) {
        std::array<std::uint8_t, 168> bytes{};
        auto put = [&](size_t offset, std::uint32_t value) {
            for (unsigned n = 0; n < 4; ++n)
                bytes[offset + n] = (value >> (8 * n)) & 255;
        };
        put(0, seq);
        put(4, valid);
        put(160, std::bit_cast<std::uint32_t>(yaw));
        assert(::pwrite(fd, bytes.data(), bytes.size(), 0) == static_cast<ssize_t>(bytes.size()));
    };
    pose(1, 1, 40.f);
    HmdYaw reader(path);
    assert(reader.start());
    const auto t = std::chrono::steady_clock::now();
    assert(!reader.poll(t));
    pose(2, 1, 42.f);
    assert(reader.poll(t + 11ms) == 42.0);
    pose(3, 0, 42.f);
    assert(!reader.poll(t + 22ms));
    pose(4, 1, std::numeric_limits<float>::quiet_NaN());
    assert(!reader.poll(t + 33ms));
    pose(5, 1, 20.f);
    assert(reader.poll(t + 44ms) == 20.0);
    assert(!reader.poll(t + 3s));
    reader.stop();
    ::close(fd);
    ::unlink(path);
    std::cout << "HMD pose freshness and invalid-heading rejection: PASS\n";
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

int main() {
    test_setting_load_and_update();
    parser_parity();
    locomotion_parity();
    test_legacy_stick_mapping();
    test_legacy_heading();
    test_legacy_direction_sensitivity();
    test_legacy_constant_speed();
    test_legacy_cadence();
    test_legacy_cruise();
    modern_response();
    hmd_pose_freshness();
    test_vr_output_paths();
    std::cout << "Independent captured-frame and locomotion parity checks: PASS\n";
}

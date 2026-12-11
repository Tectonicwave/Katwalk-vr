#include "daemon_core.hpp"
#include "katwalk_shm.h"

#include <cassert>
#include <cstddef>
#include <cmath>
#include <fstream>
#include <iostream>

using namespace kat;
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;

static_assert(sizeof(KatInput) == 16);
static_assert(offsetof(KatInput, seq) == 12);
static_assert(sizeof(KatHud) == 76);
static_assert(offsetof(KatHud, transform) == 24);
static_assert(offsetof(KatHud, seq_end) == 72);
static_assert(KATWALK_HUD_MAP_BYTES == 76 + 512 * 304 * 4);
static_assert(sizeof(KatLaser) == 24);
static_assert(offsetof(KatLaser, on_panel) == 20);

namespace {

struct TemporaryDirectory {
    fs::path path;

    TemporaryDirectory() {
        auto pattern = (fs::temp_directory_path() / "katwalk-reference-parity-XXXXXX").string();

        if (!::mkdtemp(pattern.data()))
            throw std::runtime_error("mkdtemp failed");

        path = pattern;
    }

    ~TemporaryDirectory() {
        std::error_code error;
        fs::remove_all(path, error);
    }
};

void require(bool condition, const char* message) {
    if (!condition)
        throw std::runtime_error(message);
}

void profile_migration_parity(const fs::path& root) {
    const auto legacy = root / "legacy-config.json";
    {
        std::ofstream file(legacy);
        file << R"({"params":{"speed_multiplier":1.2,"future_key":42},"metadata":"preserve"})";
    }

    const auto migrated = load_profile_store(legacy);
    require(migrated.at("active") == "default", "legacy profile active name");
    require(!migrated.contains("params"), "legacy params key removed from migrated view");
    require(migrated.at("profiles").at("default").at("speed_multiplier") == 1.2,
            "legacy parameter retained");
    require(migrated.at("profiles").at("default").at("future_key") == 42,
            "unknown legacy parameter retained");
    require(migrated.at("metadata") == "preserve", "unrelated top-level metadata retained");
    require(effective_profile(migrated).at("deadzone") == 60.0,
            "missing legacy parameter receives specified parameter default");

    set_profile_param("deadzone", 85.0, {}, legacy);
    const auto saved = read_json(legacy);
    require(!saved.contains("params") && saved.at("profiles").at("default").at("deadzone") == 85.0,
            "legacy migration is persisted on first update");
    require(saved.at("profiles").at("default").at("future_key") == 42 &&
                saved.at("metadata") == "preserve",
            "migration update preserves unknown data");

    const auto missing = root / "missing-config.json";
    require(load_profile_params({}, missing).at("speed_multiplier") == 1.0,
            "missing config uses default parameters");

    const auto fallback_order = root / "fallback-order.json";
    {
        std::ofstream file(fallback_order);
        file << R"({"profiles":{"zeta":{},"alpha":{}},"active":"deleted"})";
    }
    // Known compatibility difference: Insertion-ordered JSON preserves profile order and
    // would choose zeta nlohmann::json's ordered object chooses alpha.
    require(load_profile_store(fallback_order).at("active") == "alpha",
            "profile fallback ordering changed; review insertion-order compatibility");

    // Legacy finite numeric strings remain readable; invalid values fail closed.
    const auto string_value = root / "string-number.json";
    write_json(string_value, {{"active", "default"},
                              {"profiles", {{"default", {{"speed_multiplier", "1.25"}}}}}});
    require(load_profile_params({}, string_value).at("speed_multiplier") == 1.25,
            "legacy finite numeric string must migrate without changing its value");
    require(profile_number(" +1.25 ", "test") == 1.25, "signed decimal string");

    for (const Json& invalid :
         std::array<Json, 7>{"nan", "inf", "1.2junk", "1e100", "", nullptr, true}) {
        bool rejected = false;

        try {
            (void)profile_number(invalid, "test");
        } catch (const std::exception&) {
            rejected = true;
        }

        require(rejected, "invalid or overflowing profile number must fail closed");
    }
}

struct RecordingFixture {
    SensorFrame frame;
    std::chrono::milliseconds offset;
    const char* raw_hex;
    Json expected_fields;
};

SensorFrame recording_frame(const char* kind, std::uint8_t fixture_id) {
    SensorFrame frame;
    frame.kind = kind;
    frame.raw.assign(kFrameHeader.begin(), kFrameHeader.end());
    frame.raw.push_back(fixture_id);

    return frame;
}

std::array<RecordingFixture, 6> recording_fixtures() {
    auto body = recording_frame("body", 0);
    body.quat = std::array<double, 4>{1.123456, -0.123456, 0.5, -0.5};

    auto left_foot = recording_frame("foot_left", 1);
    left_foot.foot = std::make_pair<std::int16_t, std::int16_t>(12, -34);

    auto right_foot = recording_frame("foot_right", 2);
    right_foot.foot = left_foot.foot;

    auto left_status = recording_frame("status_left", 3);
    left_status.battery = 88;

    auto right_status = recording_frame("status_right", 4);
    right_status.firmware = 5;

    auto direction_status = recording_frame("status_direction", 5);
    direction_status.battery = 77;

    return {{{body, 0ms, "1f55aa00", {{"quat", {1.12346, -0.12346, 0.5, -0.5}}}},
             {left_foot, 1ms, "1f55aa01", {{"x", 12}, {"y", -34}}},
             {right_foot, 2ms, "1f55aa02", {{"x", 12}, {"y", -34}}},
             {left_status, 3ms, "1f55aa03", {{"battery", 88}}},
             {right_status, 4ms, "1f55aa04", Json::object()},
             {direction_status, 5ms, "1f55aa05", {{"battery", 77}}}}};
}

void recorder_semantics(const fs::path& root) {
    const auto directory = root / "recordings";
    MotionRecorder recorder;
    SensorFrame before_start;
    before_start.kind = "body";
    recorder.write(Clock::now(), before_start);
    require(recorder.status().at("count") == 0 && recorder.status().at("file").is_null() &&
                !recorder.status().at("recording").get<bool>(),
            "idle recorder must be a no-op");
    const auto path = recorder.start("reference-parity", directory);
    const auto first = Clock::now() + 123456us;
    const auto fixtures = recording_fixtures();

    for (const auto& fixture : fixtures) {
        recorder.write(first + fixture.offset, fixture.frame);
    }

    SensorFrame ignored;
    ignored.kind = "armband";
    ignored.raw = {0x00};
    recorder.write(first + 10ms, ignored);

    const auto active = recorder.status();
    require(active.at("recording") == true && active.at("label") == "reference-parity" &&
                active.at("count") == fixtures.size(),
            "recorder active status/count");
    require(active.at("file") == path, "recorder status path");

    recorder.stop();
    const auto stopped = recorder.status();
    require(stopped.at("recording") == false && stopped.at("label").is_null() &&
                stopped.at("count") == fixtures.size() && stopped.at("file") == path,
            "recorder stop preserves count/path and clears active label");
    recorder.write(first + 20ms, ignored);

    std::ifstream input(path);
    require(static_cast<bool>(input), "recorder output exists after stop/flush");
    std::vector<Json> rows;

    for (std::string line; std::getline(input, line);)
        if (!line.empty())
            rows.push_back(Json::parse(line));

    require(rows.size() == fixtures.size(),
            "recorder writes only the six supported recording kinds");

    constexpr double first_timestamp = 0.1235;
    constexpr double timestamp_tolerance = 0.0005;
    constexpr double timestamp_scale = 10000.0;

    for (std::size_t index = 0; index < rows.size(); ++index) {
        const auto& row = rows[index];
        const auto& fixture = fixtures[index];

        require(row.at("label") == "reference-parity" && row.at("kind") == fixture.frame.kind,
                "recorder label/kind schema");
        require(row.at("raw") == fixture.raw_hex, "recorder raw hex schema");

        const double timestamp = row.at("t").get<double>();
        const double expected_timestamp =
            first_timestamp + std::chrono::duration<double>(fixture.offset).count();

        require(std::abs(timestamp - expected_timestamp) < timestamp_tolerance,
                "recorder timestamp preserves elapsed time");
        require(std::abs(timestamp * timestamp_scale - std::round(timestamp * timestamp_scale)) <
                    1e-7,
                "recorder timestamp rounds to four decimal places");

        for (const auto& [key, expected] : fixture.expected_fields.items()) {
            require(row.at(key) == expected, "recorder optional decoded fields");
        }
    }

    const auto next_path = recorder.start("same-second", directory);
    require(next_path != path && fs::exists(path),
            "a second recording in the same second never truncates the previous recording");
    recorder.stop();
}

} // namespace

int main() {
    try {
        TemporaryDirectory temporary;
        profile_migration_parity(temporary.path);
        recorder_semantics(temporary.path);
        std::cout << "Legacy-reference parity audit: migration + recorder + shared HUD ABI PASS "
                     "(deterministic native fallback for missing active profile)\n";

        return 0;
    } catch (const std::exception& error) {
        std::cerr << "Legacy-reference parity audit: FAIL: " << error.what() << '\n';

        return 1;
    }
}

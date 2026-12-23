#include "config.hpp"
#include "katwalk_shm.h"
#include <cassert>
#include <bit>
#include <cstddef>
#include <iostream>
#include <thread>
#include <barrier>

// The runtime and VR drivers share these binary layouts.
static_assert(std::endian::native == std::endian::little);
static_assert(sizeof(KatInput) == 16);
static_assert(offsetof(KatInput, seq) == 12);
static_assert(sizeof(KatHud) == 76);
static_assert(offsetof(KatHud, seq_end) == 72);
static_assert(KATWALK_HUD_MAP_BYTES == 76 + 512 * 304 * 4);
static_assert(sizeof(KatLaser) == 24);
static_assert(offsetof(KatLaser, on_panel) == 20);
static_assert(sizeof(KatPoses) == 168);
static_assert(offsetof(KatPoses, hmd_yaw_deg) == 160);
static_assert(offsetof(KatPoses, recenter_seq) == 164);

namespace {
struct TemporaryDirectory {
    kat::fs::path path;

    TemporaryDirectory() {
        auto pattern = (kat::fs::temp_directory_path() / "katwalk-cpp-config-XXXXXX").string();

        if (!::mkdtemp(pattern.data()))
            throw std::runtime_error("mkdtemp failed");

        path = pattern;
    }

    ~TemporaryDirectory() {
        std::error_code ec;
        kat::fs::remove_all(path, ec);
    }
};

using namespace kat;

void test_profile_migration_and_overrides(const fs::path& path) {
    assert(load_profile_params({}, path).at("deadzone") == 60.0);

    write_json(path,
               {{"params", {{"speed_multiplier", 1.2}, {"pace_model", 2.0}, {"future_key", 123}}},
                {"metadata", "preserve"}});

    const auto store = load_profile_store(path);

    assert(store.at("active") == "default");
    assert(effective_profile(store).at("pace_model") == 2.0);

    set_profile_param("deadzone", 85.0, "1234", path);

    assert(load_profile_params("1234", path).at("deadzone") == 85.0);
    assert(load_profile_params({}, path).at("deadzone") == 60.0);
    assert(read_json(path).at("profiles").at("default").at("future_key") == 123);
    assert(read_json(path).at("metadata") == "preserve");
}

void test_concurrent_profile_updates(const fs::path& path) {
    // Two independently opened locks must serialize whole read-modify-write
    // transactions, rather than just protecting the final rename.
    std::barrier start(2);
    std::thread deadzone_writer([&] {
        start.arrive_and_wait();

        for (int i = 0; i < 32; ++i)
            set_profile_param("deadzone", 100 + i, "concurrent-a", path);
    });
    std::thread speed_writer([&] {
        start.arrive_and_wait();

        for (int i = 0; i < 32; ++i)
            set_profile_param("speed_multiplier", 1 + i / 100.0, "concurrent-b", path);
    });

    deadzone_writer.join();
    speed_writer.join();

    assert(load_profile_params("concurrent-a", path).at("deadzone") == 131.0);
    assert(load_profile_params("concurrent-b", path).at("speed_multiplier") == 1.31);
    assert(read_json(path).at("metadata") == "preserve");
}

void test_profile_adjustment_limits(const fs::path& path) {
    assert(adjust_profile_param("speed_multiplier", .05, .2, 3., 100., "repeat", path) == 1.25);
    assert(adjust_profile_param("speed_multiplier", .05, .2, 3., 100., "repeat", path) == 1.30);
    assert(adjust_profile_param("speed_multiplier", 100., .2, 3., 100., "repeat", path) == 3.0);
}

void test_profile_management(const fs::path& path) {
    save_profile("fast", {{"pace_model", 2.0}, {"speed_multiplier", 1.5}}, path);

    assert(list_profiles(path).first == "fast");
    assert(load_profile_params({}, path).at("speed_multiplier") == 1.5);

    assert(load_profile("default", path).has_value());
    assert(load_profile_params({}, path).at("speed_multiplier") == 1.2);

    assert(delete_profile("fast", path));
    assert(!delete_profile("default", path));
}

void test_device_resolution() {
    const std::vector<HidDevice> devices{{"/dev/hidraw0", "3F12", "receiver old", "a", "receiver"},
                                         {"/dev/hidraw1", "2F37", "receiver new", "b", "receiver"},
                                         {"/dev/hidraw2", "BF12", "seat", "c", "seat"}};

    assert(resolve_device("receiver", devices, {{"receiver", {{"serial", "b"}}}})->path ==
           "/dev/hidraw1");
    assert(!resolve_device("receiver", devices, {{"receiver", {{"serial", "absent"}}}}));
    const std::vector<Json> malformed_configs{
        Json::parse(R"({"receiver": "malformed"})"),
        Json::parse(R"({"receiver": {"serial": null}})"),
        Json::parse(R"({"receiver": {}})"), Json::array()};
    for (const auto& malformed : malformed_configs) {
        bool rejected = false;
        try {
            (void)resolve_device("receiver", devices, malformed);
        } catch (const std::runtime_error&) {
            rejected = true;
        }
        assert(rejected);
    }

    auto duplicate_serial = devices;
    duplicate_serial.push_back({"/dev/hidraw3", "3F12", "receiver duplicate", "b", "receiver"});
    bool ambiguous = false;

    try {
        (void)resolve_device("receiver", duplicate_serial, {{"receiver", {{"serial", "b"}}}});
    } catch (const std::runtime_error&) {
        ambiguous = true;
    }

    assert(ambiguous);

    assert(resolve_device("seat", devices)->path == "/dev/hidraw2");
    assert(!resolve_device("armband", devices));

    const std::vector<HidDevice> unknown{{"/dev/hidraw3", "FFFF", "KATVR", "", ""}};
    assert(!resolve_device("receiver", unknown));
    const std::vector<HidDevice> named_unknown{
        {"/dev/hidraw3", "FFFF", "KATVR Receiver", "", "receiver"}};
    const auto named = resolve_device("receiver", named_unknown);
    assert(named && !legacy_role_product("receiver", named->pid));
    assert(!legacy_role_product("receiver", "FFFF"));
    assert(legacy_role_product("receiver", "3F12"));
    assert(legacy_role_product("receiver", "2F37"));
    assert(legacy_role_product("receiver", "3F37"));
    assert(legacy_role_product("seat", "BF12"));
    assert(legacy_role_product("armband", "BF13"));
    assert(!legacy_role_product("seat", "FFFF"));
    assert(!legacy_role_product("armband", "FFFF"));
}

void test_profile_write_targets(const fs::path& path) {
    write_json(path, {{"profiles", {{"default", {{"deadzone", 60.0}, {"future_key", 17}}}}},
                      {"active", "default"},
                      {"game_overrides", {{"broken", nullptr}}}});

    bool rejected = false;
    try {
        (void)adjust_profile_param("deadzone", 1.0, 0.0, 100.0, 1.0, "broken", path);
    } catch (const std::runtime_error&) {
        rejected = true;
    }
    assert(rejected);
    assert(read_json(path).at("game_overrides").at("broken").is_null());

    set_profile_param("deadzone", 75.0, "broken", path);
    assert(load_profile_params("broken", path).at("deadzone") == 75.0);
    assert(adjust_profile_param("deadzone", 1.0, 0.0, 100.0, 1.0, "broken", path) == 76.0);
    assert(load_profile_params({}, path).at("deadzone") == 60.0);

    set_profile_param("deadzone", 65.0, {}, path);
    assert(adjust_profile_param("deadzone", 1.0, 0.0, 100.0, 1.0, {}, path) == 66.0);
    save_params({{"speed_multiplier", 1.5}}, path);
    save_profile("default", {{"constant_speed", 5.0}}, path);
    const auto profile = read_json(path).at("profiles").at("default");
    assert(profile.at("deadzone") == 66.0);
    assert(profile.at("future_key") == 17);
    assert(profile.at("speed_multiplier") == 1.5);
    assert(profile.at("constant_speed") == 5.0);
    assert(load_profile_params("broken", path).at("deadzone") == 76.0);
}

void test_parser_fuzz() {
    std::uint64_t state = 0x9e3779b97f4a7c15ULL;
    auto next = [&]() {
        state = state * 6364136223846793005ULL + 1442695040888963407ULL;
        return state >> 33;
    };
    auto random_text = [&](std::size_t limit) {
        std::string text;
        const auto length = next() % (limit + 1);
        for (std::size_t i = 0; i < length; ++i)
            text.push_back(static_cast<char>(next() & 0xff));
        return text;
    };
    for (int i = 0; i < 2000; ++i) {
        const auto text = random_text(96);
        try {
            const auto parsed = Json::parse(text);
            (void)parsed.is_object();
        } catch (const std::exception&) {
        }
    }
    for (int i = 0; i < 2000; ++i) {
        Json value;
        switch (next() % 10) {
        case 0: value = nullptr; break;
        case 1: value = (next() % 2) == 0; break;
        case 2: value = static_cast<std::int64_t>(next()); break;
        case 3: value = std::nan(""); break;
        case 4: value = random_text(24); break;
        case 5: value = "+1.25"; break;
        case 6: value = "--1"; break;
        case 7: value = Json::array({1, "x"}); break;
        case 8: value = Json::object({{"x", 1}}); break;
        default: value = static_cast<double>(next()) / 3.0; break;
        }
        bool accepted = false;
        double parsed = 0.0;
        try {
            parsed = profile_number(value, "fuzz");
            accepted = true;
        } catch (const std::exception&) {
        }
        if (accepted) {
            assert(std::isfinite(parsed));
            assert(std::abs(parsed) <= std::numeric_limits<float>::max());
        }
    }
    for (int i = 0; i < 1000; ++i) {
        Json overrides = Json::object();
        if (next() % 2 == 0)
            overrides["fuzz"] = Json::object({{"deadzone", random_text(8)}});
        Json store = {
            {"profiles", {{"default", {{"deadzone", random_text(8)}}}}},
            {"active", "default"},
            {"game_overrides", overrides},
        };
        try {
            const auto params = effective_profile(store, "fuzz");
            const Json defaults = default_params();
            for (auto it = defaults.begin(); it != defaults.end(); ++it) {
                const auto& key = it.key();
                assert(params.contains(key));
                assert(params.at(key).is_number());
                assert(std::isfinite(params.at(key).get<double>()));
            }
        } catch (const std::exception&) {
        }
    }
}

void test_malformed_profile_preserved(const fs::path& path) {
    {
        std::ofstream out(path);
        out << "{ invalid";
    }

    bool rejected = false;

    try {
        set_profile_param("deadzone", 75.0, {}, path);
    } catch (const std::exception&) {
        rejected = true;
    }

    assert(rejected);

    std::ifstream original(path);
    std::string contents;
    std::getline(original, contents);

    assert(contents == "{ invalid");
}

} // namespace

int main() {
    TemporaryDirectory temp;
    const auto path = temp.path / "config.json";

    // Exercise migration and subsequent transactions on the same committed store.
    test_profile_migration_and_overrides(path);
    test_concurrent_profile_updates(path);
    test_profile_adjustment_limits(path);
    test_profile_management(path);
    test_device_resolution();
    test_parser_fuzz();
    test_profile_write_targets(temp.path / "write-targets.json");
    test_malformed_profile_preserved(temp.path / "broken.json");

    std::cout << "Native config, atomic persistence, migration, overrides, device resolution and "
                 "OpenXR ABI: PASS\n";
}

#pragma once

#include "common.hpp"
#include <charconv>
#include <cmath>
#include <limits>

namespace kat {

// Serialize read-modify-write transactions on a separate, stable inode.
// Locking config.json itself would break when an atomic rename replaces it.
class ProfileLock {
    static safety::UniqueFd open_lock(const fs::path& path) {
        if (!path.parent_path().empty())
            fs::create_directories(path.parent_path());

        const auto lock_path = path.string() + ".lock";
        safety::UniqueFd fd(
            ::open(lock_path.c_str(), O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600));
        if (!fd)
            throw std::system_error(errno, std::generic_category(), "open profile lock");

        struct stat info{};

        if (::fstat(fd.get(), &info) != 0 || !S_ISREG(info.st_mode))
            throw std::runtime_error("profile lock is not a regular file");

        return fd;
    }

    safety::LockedFile lock_;

  public:
    explicit ProfileLock(const fs::path& path) : lock_(open_lock(path)) {}
};

inline Json default_params() {
    // Preserve the original profile defaults shared with the native settings app.
    return {{"speed_multiplier", 1.0}, {"deadzone", 60.0},       {"accuracy", 0.35},
            {"player_height", 1.78},   {"forward_sens", 1.0},    {"lateral_sens", 1.0},
            {"back_sens", 1.0},        {"walk_speed_type", 0.0}, {"constant_speed", 4.0},
            {"cruise_enabled", 0.0},   {"cruise_speed", 3.5},    {"cruise_engage_s", 1.0},
            {"sprint_threshold", 3.8}, {"speed_scale", 1.0},     {"base_scale", 1.0 / 350.0},
            {"accel_up", 0.15},        {"accel_down", 0.30},     {"cadence_gain", 1.5},
            {"min_cadence", 1.4},      {"pace_model", 0.0},      {"walking_vibration", 0.0},
            {"paired_steering", 0.0},  {"left_gait_yaw", 0.0},   {"right_gait_yaw", 0.0},
            {"left_gait_yaw_fast", 0.0}, {"right_gait_yaw_fast", 0.0},
            {"gait_yaw_fade_start", 0.0}, {"gait_yaw_fade_end", 0.0},
            {"turn_slowdown", 0.0}, {"speed_headroom", 1.0}, {"heading_mode", 0.0}};
}

inline Json load_profile_store(const fs::path& path = config_dir() / "config.json") {
    auto store = read_json(path);

    if (!store.contains("profiles")) {
        Json params = store.contains("params") ? store.at("params") : Json::object();

        if (!params.is_object())
            throw std::runtime_error("Invalid legacy params");

        store["profiles"] = {{"default", std::move(params)}};
        store["active"] = "default";
        store.erase("params");
    }

    auto& profiles = store.at("profiles");

    if (!profiles.is_object())
        throw std::runtime_error("Invalid profiles object");

    if (profiles.empty())
        profiles["default"] = default_params();

    for (const auto& entry : profiles)
        if (!entry.is_object())
            throw std::runtime_error("Invalid profile value");

    const auto active_entry = store.find("active");
    const auto active = active_entry != store.end() && active_entry->is_string()
                            ? active_entry->get<std::string>()
                            : std::string("default");

    if (!profiles.contains(active))
        store["active"] = profiles.begin().key();
    else
        store["active"] = active;

    if (!store.contains("game_overrides"))
        store["game_overrides"] = Json::object();

    if (!store.at("game_overrides").is_object())
        throw std::runtime_error("Invalid game_overrides object");

    return store;
}

// Accept finite decimal strings saved by the legacy profile implementation.
// Reject malformed or non-finite known fields
// instead of silently changing the user's locomotion settings to defaults.
inline double profile_number(const Json& value, const std::string& key) {
    double result = 0.0;

    if (value.is_number())
        result = value.get<double>();
    else if (value.is_string()) {
        auto text = trim(value.get<std::string>());

        if (!text.empty() && text.front() == '+') {
            text.erase(0, 1);

            if (!text.empty() && (text.front() == '+' || text.front() == '-'))
                throw std::runtime_error("Invalid numeric parameter: " + key);
        }

        const auto parsed = std::from_chars(text.data(), text.data() + text.size(), result,
                                            std::chars_format::general);

        if (parsed.ec != std::errc{} || parsed.ptr != text.data() + text.size())
            throw std::runtime_error("Invalid numeric parameter: " + key);
    } else
        throw std::runtime_error("Invalid numeric parameter: " + key);
    // The desktop runtime stores these parameters as float32; reject values
    // that would overflow there as well as non-finite JSON inputs.
    if (!std::isfinite(result) || std::abs(result) > std::numeric_limits<float>::max())
        throw std::runtime_error("Invalid numeric parameter: " + key);

    return result;
}

inline Json effective_profile(const Json& store, const std::string& appid = {}) {
    Json params = default_params();
    const auto& profile = store.at("profiles").at(store.at("active").get<std::string>());
    auto merge = [&](const Json& values) {
        if (!values.is_object())
            throw std::runtime_error("Invalid parameter object");

        for (const auto& [key, value] : values.items()) {
            if (!params.contains(key))
                continue; // unknown settings are preserved on disk

            params[key] = profile_number(value, key);
        }
    };
    merge(profile);
    const auto& overrides = store.at("game_overrides");

    if (!appid.empty() && overrides.contains(appid))
        merge(overrides.at(appid));

    return params;
}

inline Json load_profile_params(const std::string& appid = {},
                                const fs::path& path = config_dir() / "config.json") {
    return effective_profile(load_profile_store(path), appid);
}

namespace profile_detail {

inline Json& active_profile(Json& store) {
    return store["profiles"][store.at("active").get<std::string>()];
}

inline void merge_saved_values(Json& destination, const Json& values) {
    for (const auto& [key, value] : values.items())
        destination[key] = value;
}

// Both callers load a validated store under ProfileLock. The adjuster also
// resolves the effective parameters first, so a malformed override still fails
// before this write; the explicit setter retains its null-to-object behavior.
inline void write_parameter(Json& store, const std::string& key, double value,
                            const std::string& appid) {
    if (appid.empty()) {
        active_profile(store)[key] = value;
        return;
    }

    auto& game = store["game_overrides"][appid];

    if (game.is_null())
        game = Json::object();

    if (!game.is_object())
        throw std::runtime_error("Invalid game override object");

    game[key] = value;
}

} // namespace profile_detail

inline void set_profile_param(const std::string& key, double value, const std::string& appid = {},
                              const fs::path& path = config_dir() / "config.json") {
    if (!default_params().contains(key) || !std::isfinite(value))
        throw std::invalid_argument("Invalid locomotion parameter: " + key);

    ProfileLock lock(path);
    auto store = load_profile_store(path);

    profile_detail::write_parameter(store, key, value, appid);
    write_json(path, store);
}

// A stepper must increment the committed value, not a potentially stale HUD
// snapshot. Keep the read, clamp and write within the same settings lock.
inline double adjust_profile_param(const std::string& key, double delta, double minimum,
                                   double maximum, double scale, const std::string& appid = {},
                                   const fs::path& path = config_dir() / "config.json") {
    if (!default_params().contains(key) || !std::isfinite(delta) || !std::isfinite(minimum) ||
        !std::isfinite(maximum) || minimum > maximum || !std::isfinite(scale) || scale <= 0)
        throw std::invalid_argument("Invalid parameter adjustment: " + key);

    ProfileLock lock(path);
    auto store = load_profile_store(path);
    const auto current = effective_profile(store, appid).at(key).get<double>();
    const double value =
        std::clamp(std::round(std::clamp(current + delta, minimum, maximum) * scale) / scale,
                   minimum, maximum);

    profile_detail::write_parameter(store, key, value, appid);
    write_json(path, store);

    return value;
}

inline void save_params(const Json& params, const fs::path& path = config_dir() / "config.json") {
    if (!params.is_object())
        throw std::invalid_argument("Invalid parameters");

    ProfileLock lock(path);
    auto store = load_profile_store(path);
    profile_detail::merge_saved_values(profile_detail::active_profile(store), params);
    write_json(path, store);
}

inline std::pair<std::string, std::vector<std::string>>
list_profiles(const fs::path& path = config_dir() / "config.json") {
    const auto store = load_profile_store(path);
    std::vector<std::string> names;

    for (const auto& [name, value] : store.at("profiles").items()) {
        (void)value;
        names.push_back(name);
    }

    return {store.at("active").get<std::string>(), names};
}

inline void save_profile(const std::string& name, const Json& params,
                         const fs::path& path = config_dir() / "config.json") {
    if (name.empty() || !params.is_object())
        throw std::invalid_argument("Invalid profile");

    ProfileLock lock(path);
    auto store = load_profile_store(path);
    auto& dest = store["profiles"][name];

    if (dest.is_null())
        dest = Json::object();

    profile_detail::merge_saved_values(dest, params);

    store["active"] = name;
    write_json(path, store);
}

inline std::optional<Json> load_profile(const std::string& name,
                                        const fs::path& path = config_dir() / "config.json") {
    ProfileLock lock(path);
    auto store = load_profile_store(path);

    if (!store.at("profiles").contains(name))
        return std::nullopt;

    store["active"] = name;
    auto params = effective_profile(store);
    write_json(path, store);

    return params;
}

inline bool delete_profile(const std::string& name,
                           const fs::path& path = config_dir() / "config.json") {
    ProfileLock lock(path);
    auto store = load_profile_store(path);
    auto& profiles = store["profiles"];

    if (profiles.size() <= 1 || !profiles.contains(name))
        return false;

    profiles.erase(name);

    if (store["active"] == name)
        store["active"] = profiles.begin().key();

    write_json(path, store);

    return true;
}

} // namespace kat

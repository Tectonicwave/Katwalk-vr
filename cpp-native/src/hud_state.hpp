#pragma once

#include "common.hpp"

#include <cmath>

namespace kat::hud {

// Telemetry fields may be absent while the daemon reconnects.
inline const Json& field(const Json& state, const char* key) {
    static const Json missing;

    if (state.is_object() && state.contains(key)) {
        return state.at(key);
    }

    return missing;
}

inline double number(const Json& state, const char* key, double fallback = 0) {
    const auto& value = field(state, key);

    if (!value.is_number()) {
        return fallback;
    }

    const double result = value.get<double>();

    return std::isfinite(result) ? result : fallback;
}

inline std::string string_field(const Json& state, const char* key,
                                const std::string& fallback = "") {
    const auto& value = field(state, key);

    return value.is_string() ? value.get<std::string>() : fallback;
}

inline double round_to(double value, double scale) {
    return std::round(value * scale) / scale;
}

} // namespace kat::hud

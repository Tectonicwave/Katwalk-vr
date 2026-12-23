#pragma once

#include "nlohmann/system_json.hpp"
#include "safety.hpp"
#include "katwalk_session.h"
#include "katwalk_protocol.h"
#include <algorithm>
#include <cerrno>
#include <cctype>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <map>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <system_error>
#include <vector>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace kat {
namespace fs = std::filesystem;
using Json = nlohmann::json;

inline fs::path config_dir() {
    if (const char* base = std::getenv("XDG_CONFIG_HOME"); base && *base)
        return fs::path(base) / "katwalk";

    if (const char* home = std::getenv("HOME"); home && *home)
        return fs::path(home) / ".config" / "katwalk";

    throw std::runtime_error("Neither XDG_CONFIG_HOME nor HOME is set");
}

inline Json read_json(const fs::path& path) {
    std::ifstream in(path);

    if (!in) {
        std::error_code ec;

        if (!fs::exists(path, ec) && !ec)
            return Json::object();

        throw std::runtime_error("Cannot read " + path.string());
    }
    Json value = Json::parse(in);

    if (!value.is_object())
        throw std::runtime_error("Expected JSON object in " + path.string());

    return value;
}

// Publish a complete file atomically; never truncate an existing config
// or share a fixed temporary filename with the desktop process.
inline void write_json(const fs::path& path, const Json& value) {
    if (!path.parent_path().empty())
        fs::create_directories(path.parent_path());

    const std::string bytes = value.dump(2) + "\n";
    std::string pattern = path.string() + ".tmp.XXXXXX";
    std::vector<char> tmp(pattern.begin(), pattern.end());
    tmp.push_back('\0');
    safety::UniqueFd fd(::mkstemp(tmp.data()));

    if (!fd)
        throw std::system_error(errno, std::generic_category(), "mkstemp");

    try {
        const int descriptor_flags = ::fcntl(fd.get(), F_GETFD);

        if (descriptor_flags < 0 || ::fcntl(fd.get(), F_SETFD, descriptor_flags | FD_CLOEXEC) < 0)
            throw std::system_error(errno, std::generic_category(),
                                    "set temporary JSON close-on-exec");

        struct stat st{};

        if (::stat(path.c_str(), &st) == 0) {
            if (::fchmod(fd.get(), st.st_mode & 0777) < 0)
                throw std::system_error(errno, std::generic_category(), "fchmod");
        } else if (errno != ENOENT) {
            throw std::system_error(errno, std::generic_category(), "stat existing JSON");
        }
        safety::write_all(fd.get(), std::as_bytes(std::span(bytes.data(), bytes.size())));
        const int result = fd.close();

        if (result < 0) {
            const int error = errno;

            throw std::system_error(error, std::generic_category(), "close JSON");
        }
        fs::rename(tmp.data(), path);
    } catch (...) {
        ::unlink(tmp.data());

        throw;
    }
}

inline std::string lower(std::string text) {
    for (char& c : text)
        c = static_cast<char>(std::tolower(static_cast<unsigned char>(c)));

    return text;
}

inline std::string upper(std::string text) {
    for (char& c : text)
        c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));

    return text;
}

inline std::string trim(std::string text) {
    const auto first = text.find_first_not_of(" \t\r\n");

    if (first == std::string::npos)
        return {};

    return text.substr(first, text.find_last_not_of(" \t\r\n") - first + 1);
}

struct HidDevice {
    std::string path;
    std::string pid;
    std::string name;
    std::string serial;
    std::string role;
};

// Only known legacy interfaces may use their existing hardware commands.
inline bool legacy_receiver_product(const std::string& pid) {
    return pid == "3F12" || pid == "2F37" || pid == "3F37";
}

inline bool legacy_role_product(const std::string& role, const std::string& pid) {
    return (role == "receiver" && legacy_receiver_product(pid)) ||
           (role == "seat" && pid == "BF12") || (role == "armband" && pid == "BF13");
}

inline std::vector<HidDevice> scan_devices() {
    std::vector<HidDevice> result;
    std::error_code ec;
    fs::directory_iterator node("/sys/class/hidraw", ec), end;

    if (ec)
        throw std::system_error(ec, "enumerate /sys/class/hidraw");

    for (; node != end; node.increment(ec)) {
        if (ec)
            throw std::system_error(ec, "enumerate /sys/class/hidraw");

        const auto uevent = node->path() / "device/uevent";
        std::ifstream in(uevent);

        if (!in) {
            std::error_code vanished;

            if (!fs::exists(node->path(), vanished) && !vanished)
                continue;

            throw std::runtime_error("Cannot read HID identity: " + uevent.string());
        }

        std::map<std::string, std::string> fields;

        for (std::string line; std::getline(in, line);) {
            auto at = line.find('=');

            if (at != std::string::npos)
                fields[line.substr(0, at)] = line.substr(at + 1);
        }

        const auto id = upper(fields["HID_ID"]);
        const auto vendor = id.find(':');
        const auto product = id.rfind(':');

        if (vendor == std::string::npos || vendor == product ||
            id.substr(vendor + 1, product - vendor - 1) != "0000C4F4" ||
            id.size() - product - 1 < 4)
            continue;

        const auto name = fields["HID_NAME"];
        const auto low = lower(name);
        std::string role;

        if (low.find("receiver") != std::string::npos)
            role = "receiver";
        else if (low.find("position") != std::string::npos)
            role = "seat";
        else if (low.find("armband") != std::string::npos)
            role = "armband";

        result.push_back({(fs::path("/dev") / node->path().filename()).string(),
                          id.substr(id.size() - 4), name, fields["HID_UNIQ"], role});
    }

    if (ec)
        throw std::system_error(ec, "enumerate /sys/class/hidraw");

    std::sort(result.begin(), result.end(),
              [](const auto& a, const auto& b) { return a.path < b.path; });

    return result;
}

inline std::optional<HidDevice> resolve_device(const std::string& role,
                                               const std::vector<HidDevice>& devices,
                                               const Json& config = Json::object()) {
    if (!config.is_object())
        throw std::runtime_error("device configuration root must be an object");

    if (config.contains(role)) {
        const auto& role_config = config.at(role);

        if (!role_config.is_object())
            throw std::runtime_error("device configuration entry '" + role +
                                     "' must be an object");

        if (!role_config.contains("serial"))
            throw std::runtime_error("device configuration entry '" + role +
                                     "' is missing its serial field");

        if (!role_config.at("serial").is_string())
            throw std::runtime_error("device configuration entry '" + role +
                                     "'.serial must be a string");

        const auto pinned = role_config.value("serial", std::string{});

        if (!pinned.empty()) {
            std::optional<HidDevice> match;

            for (const auto& d : devices) {
                if (d.serial != pinned)
                    continue;

                if (match)
                    throw std::runtime_error("Ambiguous configured device identity for " + role);

                match = d;
            }

            return match; // a missing explicit pin must not select another device
        }
    }

    for (const auto& d : devices)
        if (d.role == role)
            return d;

    const std::string pid = role == "receiver"  ? "3F12"
                            : role == "seat"    ? "BF12"
                            : role == "armband" ? "BF13"
                                                : "";

    if (!pid.empty())
        for (const auto& d : devices)
            if (d.pid == pid)
                return d;

    if (role == "receiver")
        for (const auto& d : devices)
            if (legacy_receiver_product(d.pid))
                return d;

    return std::nullopt;
}

} // namespace kat

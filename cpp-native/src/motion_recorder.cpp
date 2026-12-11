#include "daemon_core.hpp"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <ctime>
#include <iostream>
#include <string_view>
#include <unistd.h>

namespace kat {

using Clock = std::chrono::steady_clock;

static std::string hex_bytes(const std::vector<std::uint8_t>& bytes) {
    static constexpr char digits[] = "0123456789abcdef";
    std::string out;
    out.reserve(bytes.size() * 2);

    for (const auto byte : bytes) {
        out.push_back(digits[byte >> 4]);
        out.push_back(digits[byte & 0x0f]);
    }

    return out;
}

static std::string local_timestamp() {
    const std::time_t now = std::time(nullptr);
    std::tm local{};
    localtime_r(&now, &local);
    char text[32]{};
    std::strftime(text, sizeof(text), "%Y%m%d-%H%M%S", &local);

    return text;
}

static fs::path recordings_directory() {
    std::array<char, 4096> executable{};
    const auto length = ::readlink("/proc/self/exe", executable.data(), executable.size());

    if (length > 0) {
        const fs::path binary(std::string(executable.data(), static_cast<std::size_t>(length)));

        return binary.parent_path().parent_path().parent_path() / "recordings";
    }

    return fs::current_path() / "recordings";
}

MotionRecorder::~MotionRecorder() {
    try {
        stop();
    } catch (const std::exception& error) {
        std::cerr << "motion recorder destructor: " << error.what() << '\n';
    } catch (...) {
        std::cerr << "motion recorder destructor: unknown flush error\n";
    }
}

std::string MotionRecorder::start(const std::string& label, const fs::path& directory) {
    stop();

    if (label.empty())
        throw std::invalid_argument("recording label must not be empty");

    fs::path root = directory;

    if (root.empty())
        root = recordings_directory();

    fs::create_directories(root);
    static std::atomic<std::uint64_t> recording_sequence{0};
    const auto path = root / ("motion-" + local_timestamp() + "-" + std::to_string(::getpid()) +
                              "-" + std::to_string(recording_sequence.fetch_add(1)) + ".jsonl");
    file_.open(path, std::ios::out | std::ios::trunc);

    if (!file_)
        throw std::runtime_error("Cannot open motion recording: " + path.string());

    label_ = label;
    path_ = path.string();
    count_ = 0;
    started_ = Clock::now();

    return path_;
}

void MotionRecorder::stop() {
    std::string failure;

    if (file_.is_open()) {
        file_.flush();

        if (!file_)
            failure = "motion recording flush failed: " + path_;

        file_.close();

        if (file_.fail() && failure.empty())
            failure = "motion recording close failed: " + path_;
    }

    label_.clear();

    if (!failure.empty())
        throw std::runtime_error(failure);
}

void MotionRecorder::write(Clock::time_point now, const SensorFrame& frame) {
    if (label_.empty() || !file_.is_open())
        return;

    constexpr std::array<std::string_view, 6> recorded_kinds{
        "body", "foot_left", "foot_right", "status_left", "status_right", "status_direction"};

    if (std::find(recorded_kinds.begin(), recorded_kinds.end(), frame.kind) == recorded_kinds.end())
        return;

    constexpr double timestamp_scale = 10000.0;
    constexpr double quaternion_scale = 100000.0;
    constexpr std::uint64_t flush_interval = 64;

    const double elapsed = std::chrono::duration<double>(now - started_).count();
    Json row = {{"t", std::nearbyint(elapsed * timestamp_scale) / timestamp_scale},
                {"label", label_},
                {"kind", frame.kind}};

    if (frame.foot) {
        row["x"] = frame.foot->first;
        row["y"] = frame.foot->second;
    }

    if (frame.quat) {
        Json values = Json::array();

        for (const auto value : *frame.quat)
            values.push_back(std::nearbyint(value * quaternion_scale) / quaternion_scale);

        row["quat"] = std::move(values);
    }

    if (frame.battery)
        row["battery"] = *frame.battery;

    row["raw"] = hex_bytes(frame.raw);
    file_ << row.dump() << '\n';

    if (!file_)
        throw std::runtime_error("motion recording write failed: " + path_);

    ++count_;

    if ((count_ % flush_interval) == 0) {
        file_.flush();

        if (!file_)
            throw std::runtime_error("motion recording flush failed: " + path_);
    }
}

Json MotionRecorder::status() const {
    return {{"recording", !label_.empty() && file_.is_open()},
            {"label", label_.empty() ? Json(nullptr) : Json(label_)},
            {"count", count_},
            {"file", path_.empty() ? Json(nullptr) : Json(path_)}};
}

} // namespace kat

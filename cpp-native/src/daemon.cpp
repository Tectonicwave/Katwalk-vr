#include "daemon_core.hpp"
#include "tools.hpp"
#include "katwalk_shm.h"
#include "wire_bytes.hpp"

#include <algorithm>
#include <array>
#include <atomic>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <csignal>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <exception>
#include <deque>
#include <fcntl.h>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <iterator>
#include <limits>
#include <memory>
#include <mutex>
#include <poll.h>
#include <sstream>
#include <stdexcept>
#include <string>
#include <string_view>
#include <sys/file.h>
#include <sys/stat.h>
#include <thread>
#include <unistd.h>
#include <utility>
#include <vector>

namespace {

using namespace kat;

using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;

constexpr std::array<std::uint8_t, 6> kInitA{0x1f, 0x55, 0xaa, 0, 0, 0x31};
constexpr std::array<std::uint8_t, 6> kInitB{0x1f, 0x55, 0xaa, 0, 0, 0x05};
constexpr std::array<std::uint8_t, 6> kInitC{0x1f, 0x55, 0xaa, 0, 0, 0x21};
constexpr std::array<std::uint8_t, 6> kPoll{0x1f, 0x55, 0xaa, 0, 0, 0x30};
constexpr std::array<std::uint8_t, 6> kStop{0x1f, 0x55, 0xaa, 0, 0, 0x31};
constexpr std::array<std::uint8_t, 6> kSleep{0x1f, 0x55, 0xaa, 0, 0, 0xa0};
constexpr auto kSensorFreshness = 250ms;
constexpr auto kStatePublishPeriod = 16ms;
constexpr auto kInitCommandInterval = 50ms;
constexpr auto kReceiverSettleTime = 3500ms;
constexpr auto kSleepToStopInterval = 100ms;
constexpr auto kReceiverQuietTime = 5s;
constexpr auto kRecenterCheckInterval = 200ms;
constexpr auto kRecenterRequestMaxAge = 2s;
constexpr auto kReceiverPollInterval = 1s;
constexpr auto kSeatKeepaliveInterval = 300ms;
// Bound the reports consumed per poll wake so one wakeup cannot starve the
// loop; every report keeps its own timestamp and is processed immediately.
constexpr std::size_t kHidBatchMax = 8;

constexpr const char* kHudStatePath = "/tmp/katwalk/state.json";

std::atomic_bool g_stop{false};

bool wait_unless_stopped(Clock::duration duration) {
    const auto deadline = Clock::now() + duration;
    while (Clock::now() < deadline) {
        if (g_stop.load(std::memory_order_relaxed))
            return false;
        const auto remaining = deadline - Clock::now();
        std::this_thread::sleep_for(std::min<Clock::duration>(remaining, 25ms));
    }

    return !g_stop.load(std::memory_order_relaxed);
}

using UniqueFd = safety::UniqueFd;

class RuntimeLock {
    static safety::LockedFile acquire() {
        const auto path = config_dir() / "ui.lock";
        fs::create_directories(path.parent_path());
        safety::UniqueFd fd(::open(path.c_str(), O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0600));

        if (!fd)
            throw std::system_error(errno, std::generic_category(), "open KatWalk runtime lock");

        try {
            struct stat info{};

            if (::fstat(fd.get(), &info) != 0 || !S_ISREG(info.st_mode))
                throw std::runtime_error("KatWalk runtime lock is not a regular file");

            return safety::LockedFile(std::move(fd), LOCK_EX | LOCK_NB);
        } catch (const std::system_error& error) {
            if (error.code().value() == EWOULDBLOCK || error.code().value() == EAGAIN)
                throw std::runtime_error("KatWalk UI or another runtime already owns " +
                                         path.string());

            throw;
        }
    }

  public:
    RuntimeLock() : lock_(acquire()) {}

  private:
    safety::LockedFile lock_;
};

// The receiver uses a report ID followed by a fixed 32-byte payload.
constexpr std::size_t command_payload_bytes = 32;
using CommandReport = std::array<std::uint8_t, 1 + command_payload_bytes>;

void send_report(int fd, const CommandReport& report, const char* operation) {
    if (fd < 0)
        throw std::system_error(EBADF, std::generic_category(), operation);

    try {
        safety::write_frame_once(fd, std::as_bytes(std::span(report)));
    } catch (const std::system_error& error) {
        throw std::system_error(error.code(), operation);
    }
}

template <std::size_t N>
void checked_write_command(int fd, const std::array<std::uint8_t, N>& command,
                           const char* operation) {
    static_assert(N <= command_payload_bytes);
    CommandReport report{};
    std::copy(command.begin(), command.end(), report.begin() + 1);

    send_report(fd, report, operation);
}

void checked_keepalive(int fd) {
    send_report(fd, CommandReport{}, "write seat keepalive");
}

struct RateMeter {
    std::deque<Clock::time_point> samples;

    void observe(Clock::time_point now) {
        while (!samples.empty() && now - samples.front() > 1s)
            samples.pop_front();

        samples.push_back(now);
    }

    int hz(Clock::time_point now) const {
        if (samples.size() < 2 || now - samples.back() > 250ms)
            return 0;

        const double elapsed =
            std::chrono::duration<double>(samples.back() - samples.front()).count();

        if (elapsed < 0.05)
            return 0;

        return static_cast<int>(std::clamp(
            std::nearbyint(static_cast<double>(samples.size() - 1) / elapsed), 0.0, 65535.0));
    }
};

bool sensor_fresh(const std::optional<Clock::time_point>& last, Clock::time_point now,
                  Clock::duration limit = kSensorFreshness) {
    return last && now >= *last && now - *last <= limit;
}

bool all_sensors_fresh(const std::optional<Clock::time_point>& body,
                       const std::optional<Clock::time_point>& left,
                       const std::optional<Clock::time_point>& right, Clock::time_point now) {
    return sensor_fresh(body, now) && sensor_fresh(left, now) && sensor_fresh(right, now);
}

Json make_hud_state(const Json& params, const std::string& status) {
    return {{"connected", false},
            {"status", status},
            {"speed", 0.0},
            {"heading", 0.0},
            {"direction", 0.0},
            {"cadence_spm", 0},
            {"sensor_rate_hz", Json::array({0, 0, 0})},
            {"motion_rate_hz", 0},
            {"output_rate_hz", 0},
            {"moving", false},
            {"sprinting", false},
            {"footL", Json::array({0, 0})},
            {"footR", Json::array({0, 0})},
            {"groundedL", false},
            {"groundedR", false},
            {"battery", nullptr},
            {"left_battery", nullptr},
            {"right_battery", nullptr},
            {"fw", nullptr},
            {"left_ready", false},
            {"right_ready", false},
            {"hr", nullptr},
            {"hmd_yaw", nullptr},
            {"stick", Json::array({0.0, 0.0})},
            {"recenter_seq", 0},
            {"cal_offset", 0.0},
            {"cal_hmd_offset", nullptr},
            {"haptics_supported", false},
            {"haptics_level", 0},
            {"haptics_error", nullptr},
            {"game_appid", nullptr},
            {"game_name", nullptr},
            {"params", params}};
}

void neutralize_hud_state(Json& state, const std::string& status) {
    state["connected"] = false;
    state["status"] = status;
    state["speed"] = 0.0;
    state["heading"] = 0.0;
    state["direction"] = 0.0;
    state["cadence_spm"] = 0;
    state["moving"] = false;
    state["sprinting"] = false;
    state["footL"] = Json::array({0, 0});
    state["footR"] = Json::array({0, 0});
    state["groundedL"] = false;
    state["groundedR"] = false;
    state["left_ready"] = false;
    state["right_ready"] = false;
    state["battery"] = nullptr;
    state["left_battery"] = nullptr;
    state["right_battery"] = nullptr;
    state["fw"] = nullptr;
    state["hr"] = nullptr;
    state["hmd_yaw"] = nullptr;
    state["stick"] = Json::array({0.0, 0.0});
    state["sensor_rate_hz"] = Json::array({0, 0, 0});
    state["motion_rate_hz"] = 0;
    state["output_rate_hz"] = 0;
    // Calibration belongs to the current runtime session, not the connection.
    // Retain it through a transient sensor stall; a reset counter creates a
    // false recenter notification when telemetry resumes.
}

// Never kill another process or detach/rebind USB implicitly.
UniqueFd open_verified(const HidDevice& device) {
    const std::vector<std::string> paths{device.path, usbfs_node_for_hid_device(device)};
    require_no_other_hid_owners(paths);
    UniqueFd fd(::open(device.path.c_str(), O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW));

    if (!fd)
        throw std::system_error(errno, std::generic_category(), "open verified KATVR HID device");

    verify_hid_device(fd.get(), device);
    require_no_other_hid_owners(paths);

    return fd;
}

void require(bool condition, const std::string& message) {
    if (!condition)
        throw std::runtime_error("self-test: " + message);
}

std::vector<std::uint8_t> decode_hex(const std::string& text) {
    if (text.size() % 2)
        throw std::runtime_error("invalid hex fixture");

    std::vector<std::uint8_t> result;
    result.reserve(text.size() / 2);

    for (std::size_t i = 0; i < text.size(); i += 2)
        result.push_back(static_cast<std::uint8_t>(std::stoul(text.substr(i, 2), nullptr, 16)));

    return result;
}

int run_self_test();

// The filesystem is not the real-time transport. Coalesce display snapshots
// on a separate thread, preserving the latest final state on shutdown.
class StatePublisher {
  public:
    explicit StatePublisher(fs::path path) : path_(std::move(path)), worker_([this] { run(); }) {}

    ~StatePublisher() {
        try {
            stop();
        } catch (const std::exception& error) {
            std::cerr << "HUD state publisher shutdown: " << error.what() << '\n';
        } catch (...) {
            std::cerr << "HUD state publisher shutdown: unknown failure\n";
        }
    }

    void stop() {
        {
            std::lock_guard lock(mutex_);
            stopping_ = true;
        }

        wake_.notify_one();

        if (worker_.joinable())
            worker_.join();

        if (failure_ && !failure_reported_) {
            failure_reported_ = true;
            std::rethrow_exception(failure_);
        }
    }

    void submit(const Json& state) {
        std::lock_guard lock(mutex_);

        if (failure_)
            std::rethrow_exception(failure_);

        if (stopping_)
            throw std::runtime_error("HUD state publisher is stopped");

        pending_ = state;
        wake_.notify_one();
    }

  private:
    void run() noexcept {
        std::unique_lock lock(mutex_);

        try {
            for (;;) {
                wake_.wait(lock, [&] { return stopping_ || pending_.has_value(); });

                if (!pending_)
                    return;

                auto state = std::move(*pending_);
                pending_.reset();
                lock.unlock();

                try {
                    write_json(path_, state);
                } catch (...) {
                    lock.lock();
                    failure_ = std::current_exception();

                    return;
                }

                lock.lock();

                if (stopping_ && !pending_)
                    return;
            }
        } catch (...) {
            if (!lock.owns_lock())
                lock.lock();

            failure_ = std::current_exception();
        }
    }

    fs::path path_;
    std::mutex mutex_;
    std::condition_variable wake_;
    std::optional<Json> pending_;
    bool stopping_ = false;
    std::exception_ptr failure_;
    bool failure_reported_ = false;
    std::jthread worker_;
};

struct ShoeReading {
    std::optional<std::pair<std::int16_t, std::int16_t>> position;
    std::optional<Clock::time_point> last_sample;
    double confidence = 0.0;
    int contact_count = 0;
    bool grounded = false;

    void expire() {
        position.reset();
        confidence = 0.0;
        contact_count = 0;
        grounded = false;
    }

    void invalidate() {
        last_sample.reset();
        expire();
    }

    void update_contact(bool idle, bool modern, bool responsive, bool quality_supported = false) {
        constexpr int contact_samples = 2;
        constexpr double confidence_gain = 0.2;
        constexpr double grounded_threshold = 0.65;

        contact_count = idle ? 0 : std::min(contact_samples, contact_count + 1);
        confidence += confidence_gain * ((idle ? 0.0 : 1.0) - confidence);
        grounded = responsive ? contact_count >= contact_samples
                              : ((!modern && !quality_supported) || !idle) &&
                                    confidence > grounded_threshold;
    }
};

struct MotionSnapshot {
    LocomotionState state;
    double stick_x{0.0};
    double stick_y{0.0};
};

class Receiver {
  public:
    explicit Receiver(LocomotionModel model, std::string output, Json params,
                      std::string record_label, fs::path hud_path = kHudStatePath)
        : model_(std::move(model)), output_(std::move(output)), params_(std::move(params)),
          record_label_(std::move(record_label)), publisher_(std::move(hud_path)) {
        latest_ = make_hud_state(params_, "Starting");
    }

    int run() {
        publish_state(true);

        if (!record_label_.empty()) {
            const auto path = recorder_.start(record_label_);
            std::cout << "recording: " << record_label_ << " -> " << path << '\n';
        }

        auto devices = scan_devices();
        const Json device_config = read_json(config_dir() / "device.json");
        auto receiver = resolve_device("receiver", devices, device_config);
        auto seat = resolve_device("seat", devices, device_config);

        if (!receiver) {
            const std::string status =
                "No KATVR receiver found - check base power and USB hub authorization";
            neutralize_hud_state(latest_, status);
            publish_state(true);
            std::cerr << status << '\n';

            return 1;
        }

        if (!legacy_role_product("receiver", receiver->pid)) {
            const std::string status =
                "Receiver PID " + receiver->pid +
                " is unsupported by the standalone daemon; no hardware commands sent";
            neutralize_hud_state(latest_, status);
            publish_state(true);
            std::cerr << status << '\n';
            return 1;
        }

        std::cout << "receiver: " << receiver->name << " (c4f4:" << lower(receiver->pid) << ")\n";
        optical_quality_supported_ = lower(receiver->pid) == "2f37";
        UniqueFd seat_fd;

        if (seat) {
            if (!legacy_role_product("seat", seat->pid))
                throw std::runtime_error("Unsupported seat PID " + seat->pid);
            if (seat->path == receiver->path)
                throw std::runtime_error("Receiver and seat resolve to the same device");

            seat_fd = open_verified(*seat);
        }

        const auto armband = resolve_device("armband", devices, device_config);
        UniqueFd arm_fd;

        if (armband) {
            if (!legacy_role_product("armband", armband->pid))
                throw std::runtime_error("Unsupported armband PID " + armband->pid);
            if (armband->path == receiver->path || (seat && armband->path == seat->path))
                throw std::runtime_error("Duplicate physical device role");

            try {
                arm_fd = open_verified(*armband);
            } catch (const std::exception& error) {
                std::cerr << "Optional armband unavailable: " << error.what() << '\n';
            }
        }

        setup_outputs();

        UniqueFd receiver_fd;

        try {
            initialize_receiver(*receiver, receiver_fd);
            stream_receiver(receiver_fd, seat_fd, arm_fd);
        } catch (const std::exception& error) {
            std::cerr << "receiver loop: " << error.what() << '\n';
            fail(error.what());
        }

        return shutdown(receiver_fd);
    }

    void fail(const std::string& message) noexcept {
        terminal_error_ = message;

        try {
            neutral_output();
        } catch (const std::exception& error) {
            std::cerr << "neutral output after failure: " << error.what() << '\n';
        } catch (...) {
            std::cerr << "neutral output after failure: unknown error\n";
        }

        last_body_.reset();
        left_shoe_.last_sample.reset();
        right_shoe_.last_sample.reset();
        left_shoe_.position.reset();
        right_shoe_.position.reset();

        for (auto& rate : sensor_rates_)
            rate.samples.clear();

        motion_rate_.samples.clear();
        streaming_ = false;
        neutralize_hud_state(latest_, "Runtime error: " + message);

        try {
            publish_state(true, false);
        } catch (const std::exception& error) {
            std::cerr << "could not publish failure state: " << error.what() << '\n';
        }
    }

  private:
    friend void test_receiver_expiry(const fs::path& directory);

    void setup_outputs() {
        // Set up outputs before the receiver's init/quiet/poll handshake. Extra work
        // between the final init command and the first poll can let the sensors sleep.
        if (output_ == "gamepad") {
            pad_ = std::make_unique<VirtualGamepad>();
            std::cout << "output: virtual Xbox gamepad (uinput)\n";
        } else if (output_ == "vr") {
            writer_ = std::make_unique<StickWriter>();
            std::cout << "output: VR driver (shared-memory stick)\n";
        }

        if (output_ != "none") {
            hmd_ = std::make_unique<HmdYaw>();
            hmd_openvr_ = std::make_unique<HmdYaw>("/tmp/katwalk/poses_openvr");

            const bool primary_ready = hmd_->start();
            const bool fallback_ready = hmd_openvr_->start();
            if (primary_ready || fallback_ready)
                std::cout << "HMD yaw ON (head-relative direction)\n";
            else
                std::cout
                    << "HMD yaw not up yet (no live VR pose producer) - body-heading for now\n";
        }
    }

    void initialize_receiver(const HidDevice& receiver, UniqueFd& receiver_fd) {
        constexpr int recovery_attempts = 3;
        const std::array<std::array<std::uint8_t, 6>, 4> init{kInitA, kInitB, kInitC, kInitA};

        for (int attempt = 1; attempt <= recovery_attempts; ++attempt) {
            receiver_fd = open_verified(receiver);

            for (const auto& command : init) {
                checked_write_command(receiver_fd.get(), command, "initialize KATVR receiver");
                if (!wait_unless_stopped(kInitCommandInterval))
                    return;
            }

            if (!wait_unless_stopped(kReceiverSettleTime))
                return;
            const auto verdict = assess(receiver_fd.get());

            if (verdict == "ok") {
                if (attempt > 1)
                    std::cout << "[init] sensors recovered on attempt " << attempt << '\n';

                break;
            }

            if (attempt < recovery_attempts) {
                std::cout << "[init] " << verdict << " (attempt " << attempt << '/'
                          << recovery_attempts << ") - sleeping + re-waking\n";
                checked_write_command(receiver_fd.get(), kSleep,
                                      "sleep KATVR receiver during recovery");
                (void)wait_unless_stopped(kSleepToStopInterval);
                checked_write_command(receiver_fd.get(), kStop,
                                      "stop KATVR receiver during recovery");
                (void)wait_unless_stopped(kReceiverQuietTime);
                receiver_fd.reset();
                if (g_stop.load(std::memory_order_relaxed))
                    return;
            } else {
                std::cerr << "[init] WARNING: " << verdict << " after " << recovery_attempts
                          << " attempts - continuing; invalid shoe readings are ignored\n";
            }
        }
    }

    void stream_receiver(UniqueFd& receiver_fd, UniqueFd& seat_fd, UniqueFd& arm_fd) {
        auto last_poll = Clock::time_point{};
        auto last_keepalive = Clock::time_point{};
        auto last_recenter_check = Clock::time_point{};
        last_body_.reset();
        left_shoe_.last_sample.reset();
        right_shoe_.last_sample.reset();
        SensorDecoder decoder;
        SensorDecoder arm_decoder;

        while (!g_stop.load(std::memory_order_relaxed)) {
            const auto now = Clock::now();
            expire_inputs(now);
            const bool inputs_ready = inputs_fresh(now);

            if (!inputs_ready) {
                const auto status = waiting_status(now);
                publish_waiting_if_changed(status, now);
            }

            check_recenter_request(now, last_recenter_check, inputs_ready);

            if (now - last_poll >= kReceiverPollInterval) {
                checked_write_command(receiver_fd.get(), kPoll, "poll KATVR receiver");
                last_poll = now;
            }

            if (seat_fd && now - last_keepalive >= kSeatKeepaliveInterval) {
                try {
                    checked_keepalive(seat_fd.get());
                } catch (const std::exception& error) {
                    std::cerr << "seat keepalive disabled: " << error.what() << '\n';
                    seat_fd.reset();
                }

                last_keepalive = now;
            }

            std::array<pollfd, 2> poll_fds{
                {{receiver_fd.get(), POLLIN, 0}, {arm_fd ? arm_fd.get() : -1, POLLIN, 0}}};
            const nfds_t count = arm_fd ? 2 : 1;
            const int ready = ::poll(poll_fds.data(), count, next_poll_timeout(now));

            if (ready < 0) {
                if (errno == EINTR)
                    continue;

                throw std::system_error(errno, std::generic_category(), "poll KATVR receiver");
            }

            if (ready == 0) {
                const auto tick = Clock::now();
                expire_inputs(tick);
                if (!inputs_fresh(tick))
                    publish_waiting_if_changed(waiting_status(tick), tick);
                publish_state(false);
                continue;
            }

            if (poll_fds[0].revents & (POLLERR | POLLHUP | POLLNVAL))
                throw std::runtime_error("KATVR receiver disconnected");

            read_armband(arm_fd, poll_fds[1].revents, arm_decoder, now);

            if (!(poll_fds[0].revents & POLLIN))
                continue;

            // Drain up to kHidBatchMax reports per wake: fewer poll syscalls,
            // while every report keeps its own timestamp and is processed
            // immediately. EAGAIN ends the drain; EOF and hard errors still
            // fail the stream.
            for (std::size_t batch = 0;
                 batch < kHidBatchMax && !g_stop.load(std::memory_order_relaxed); ++batch) {
                std::array<std::uint8_t, 64> bytes{};
                const auto count_read = ::read(receiver_fd.get(), bytes.data(), bytes.size());

                if (count_read < 0) {
                    if (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR)
                        break;

                    throw std::system_error(errno, std::generic_category(),
                                            "read KATVR receiver");
                }

                if (count_read == 0)
                    throw std::runtime_error("KATVR receiver returned EOF");

                const auto sample_now = Clock::now();
                const auto frame =
                    decoder.parse(std::span(bytes.data(), static_cast<std::size_t>(count_read)),
                                  recorder_.recording());
                process_frame(frame, sample_now);
            }
        }
    }

    void check_recenter_request(Clock::time_point now, Clock::time_point& last_check,
                                bool inputs_ready) {
        if (now - last_check >= kRecenterCheckInterval) {
            last_check = now;
            std::error_code ec;
            const fs::path flag("/tmp/katwalk/recenter");

            if (fs::exists(flag, ec) && !ec) {
                const auto stamp = fs::last_write_time(flag, ec);
                const auto age = fs::file_time_type::clock::now() - stamp;
                const bool recent = !ec && age >= fs::file_time_type::duration::zero() &&
                                    age <= kRecenterRequestMaxAge;

                // Keep a fresh request until locomotion is usable; discard only
                // stale or consumed notifications.
                if ((!recent || inputs_ready) && fs::remove(flag, ec) && !ec && recent)
                    recenter_pending_ = true;
            }
        }
    }

    void read_armband(UniqueFd& arm_fd, short events, SensorDecoder& decoder,
                      Clock::time_point now) {
        if (arm_fd && (events & (POLLERR | POLLHUP | POLLNVAL))) {
            std::cerr << "armband disconnected; heart-rate input disabled\n";
            arm_fd.reset();
            heart_rate_.reset();
        }

        if (arm_fd && (events & POLLIN)) {
            std::array<std::uint8_t, 64> bytes{};
            const auto count_read = ::read(arm_fd.get(), bytes.data(), bytes.size());

            if (count_read > 0) {
                const auto frame =
                    decoder.parse(std::span(bytes.data(), static_cast<std::size_t>(count_read)));

                if (frame.kind == "armband" && frame.heart_rate && *frame.heart_rate) {
                    heart_rate_ = frame.heart_rate;
                    heart_rate_time_ = now;
                }
            } else if (count_read == 0 ||
                       (errno != EAGAIN && errno != EINTR && errno != EWOULDBLOCK)) {
                std::cerr << "Armband read failed; heart-rate input disabled\n";
                arm_fd.reset();
                heart_rate_.reset();
            }
        }
    }

    void process_frame(const SensorFrame& frame, Clock::time_point sample_now) {
        // Expire the old measurements before this report can renew a timestamp
        // or change the adaptive freshness window. This also covers batched reads.
        expire_inputs(sample_now);
        recorder_.write(sample_now, frame);

        bool measurement = false;
        const bool modern = model_.params().pace_model >= .5;
        const bool responsive = model_.params().pace_model >= 1.5;

        if (frame.kind == "foot_left") {
            update_foot(frame, sample_now, FootSide::left, modern, responsive);
            measurement = modern;
        } else if (frame.kind == "foot_right") {
            update_foot(frame, sample_now, FootSide::right, modern, responsive);
            measurement = modern;
        } else if (frame.kind == "status_direction" || frame.kind == "status_left" ||
                   frame.kind == "status_right") {
            update_sensor_status(frame, sample_now);
        } else if (frame.kind == "body") {
            if (!frame.quat || !valid_quaternion(*frame.quat)) {
                invalidate_direction_epoch();
                publish_disconnected("Invalid direction sensor orientation", sample_now);
                return;
            }

            last_body_ = sample_now;
            sensor_rates_[0].observe(sample_now);
            body_quat_ = frame.quat;
            measurement = true;
        }

        if (measurement) {
            if (!inputs_fresh(sample_now)) {
                const auto status = waiting_status(sample_now);

                publish_waiting_if_changed(status, sample_now);
                publish_state(false);
                return;
            }

            update_motion(frame, sample_now);
        }

        if (streaming_ && !inputs_fresh(sample_now))
            publish_disconnected(waiting_status(sample_now), sample_now);

        publish_state(false);
    }

    int shutdown(UniqueFd& receiver_fd) {
        // Keep the receiver open until the sleep/stop handshake has settled.
        auto shutdown_step = [&](auto&& action) {
            try {
                action();
            } catch (const std::exception& error) {
                std::cerr << "shutdown: " << error.what() << '\n';

                if (terminal_error_.empty())
                    terminal_error_ = error.what();
            }
        };
        // A failed shutdown step must not prevent the remaining steps.
        shutdown_step([&] { neutral_output(); });

        if (receiver_fd) {
            shutdown_step(
                [&] { checked_write_command(receiver_fd.get(), kSleep, "sleep KATVR receiver"); });
            std::this_thread::sleep_for(kSleepToStopInterval);
            shutdown_step(
                [&] { checked_write_command(receiver_fd.get(), kStop, "stop KATVR receiver"); });
            std::this_thread::sleep_for(kReceiverQuietTime);
        }

        receiver_fd.reset();
        shutdown_step([&] {
            if (pad_)
                pad_->close();
        });
        shutdown_step([&] {
            if (hmd_)
                hmd_->stop();
            if (hmd_openvr_)
                hmd_openvr_->stop();
        });
        shutdown_step([&] {
            if (writer_)
                writer_->close();
        });
        shutdown_step([&] { recorder_.stop(); });
        streaming_ = false;
        neutralize_hud_state(latest_, terminal_error_.empty()
                                          ? "Stopped (device asleep)"
                                          : "Stopped after error: " + terminal_error_);
        publish_state(true, false);

        return terminal_error_.empty() ? 0 : 1;
    }

    enum class FootSide { left, right };

    void update_foot(const SensorFrame& frame, Clock::time_point sample_now, FootSide side,
                     bool modern, bool responsive) {
        const bool left = side == FootSide::left;
        const std::size_t channel = left ? 1 : 2;
        auto& shoe = left ? left_shoe_ : right_shoe_;

        sensor_rates_[channel].observe(sample_now);
        if (!frame.foot) {
            shoe.invalidate();
            return;
        }

        if (!fresh(shoe.last_sample, channel, sample_now))
            shoe.expire();

        shoe.position = frame.foot;
        shoe.last_sample = sample_now;
        shoe.update_contact(optical_contact_idle(frame, optical_quality_supported_), modern,
                            responsive, optical_quality_supported_);
    }

    void update_sensor_status(const SensorFrame& frame, Clock::time_point sample_now) {
        if (frame.changed) {
            // A reassigned slot invalidates the previous sensor measurements.
            last_body_.reset();
            left_shoe_.last_sample.reset();
            right_shoe_.last_sample.reset();
            body_quat_.reset();
            left_shoe_.position.reset();
            right_shoe_.position.reset();
            left_shoe_.contact_count = right_shoe_.contact_count = 0;
            sensor_rates_ = {};
            motion_rate_ = {};
            batteries_ = {};
            battery_.reset();
            firmware_.reset();
            publish_disconnected("Identifying sensor channels", sample_now);
        }

        if (frame.battery) {
            const std::size_t index = frame.role == 1 ? 0u : frame.role == 2 ? 1u : 2u;
            batteries_[index] = frame.battery;

            if (index == 0)
                battery_ = frame.battery;
        }

        if (frame.role == 1 && frame.firmware)
            firmware_ = frame.firmware;
    }

    void update_motion(const SensorFrame& frame, Clock::time_point sample_now) {
        motion_rate_.observe(sample_now);
        const auto state = model_.update(body_quat_, left_shoe_.position, right_shoe_.position,
                                         left_shoe_.grounded, right_shoe_.grounded, sample_now);

        if (hmd_) {
            hmd_yaw_ = hmd_->poll(sample_now);
            // Observe both sequences so a live fallback is already warm when
            // the primary fails; a pre-existing pose file alone is not live.
            const auto openvr_yaw = hmd_openvr_->poll(sample_now);
            if (!hmd_yaw_)
                hmd_yaw_ = openvr_yaw;
        }

        if (frame.recenter || (recenter_pending_ && hmd_yaw_)) {
            recenter();
            recenter_pending_ = false;
        }

        const auto [stick_x, stick_y] = stick_for_game(
            state, model_.params(), hmd_yaw_, calibrated_heading_, calibrated_hmd_,
            recenter_sequence_);
        write_motion_output(stick_x, stick_y, state.sprinting);
        // Motion fields are published on the state tick; capturing them here
        // keeps per-frame JSON traffic out of the hot path.
        motion_snapshot_ = MotionSnapshot{state, stick_x, stick_y};
        streaming_ = true;
    }

    void apply_motion_snapshot() {
        const auto now = Clock::now();
        const auto& state = motion_snapshot_.state;
        const auto fresh_hr =
            heart_rate_ && now - heart_rate_time_ < 5s ? heart_rate_ : std::optional<int>{};
        latest_["connected"] = true;
        latest_["status"] = "Streaming";
        latest_["heading"] = state.heading;
        latest_["direction"] = state.direction;
        latest_["speed"] = state.speed;
        latest_["cadence_spm"] = state.cadence_spm;
        latest_["moving"] = state.moving;
        latest_["sprinting"] = state.sprinting;
        latest_["footL"] = state.foot_left;
        latest_["footR"] = state.foot_right;
        latest_["groundedL"] = left_shoe_.grounded;
        latest_["groundedR"] = right_shoe_.grounded;
        latest_["battery"] = battery_ ? Json(*battery_) : Json(nullptr);
        latest_["left_battery"] = batteries_[1] ? Json(*batteries_[1]) : Json(nullptr);
        latest_["right_battery"] = batteries_[2] ? Json(*batteries_[2]) : Json(nullptr);
        latest_["fw"] = firmware_ ? Json(*firmware_) : Json(nullptr);
        latest_["left_ready"] = true;
        latest_["right_ready"] = true;
        latest_["hr"] = fresh_hr ? Json(*fresh_hr) : Json(nullptr);
        latest_["hmd_yaw"] = hmd_yaw_ ? Json(*hmd_yaw_) : Json(nullptr);
        latest_["stick"] = {motion_snapshot_.stick_x, motion_snapshot_.stick_y};
    }

    void publish_state(bool force = false, bool include_rates = true) {
        const auto now = Clock::now();

        if (!force && last_state_publish_ != Clock::time_point{} &&
            now - last_state_publish_ < kStatePublishPeriod)
            return;

        if (streaming_)
            apply_motion_snapshot();

        latest_["params"] = params_;
        latest_["recenter_seq"] = recenter_sequence_;
        latest_["cal_offset"] = calibrated_heading_;
        latest_["cal_hmd_offset"] = calibrated_hmd_ ? Json(*calibrated_hmd_) : Json(nullptr);
        if (include_rates)
            update_rate_fields(now);
        publisher_.submit(latest_);
        last_state_publish_ = now;
    }

    void update_rate_fields(Clock::time_point now) {
        latest_["sensor_rate_hz"] = Json::array(
            {sensor_rates_[0].hz(now), sensor_rates_[1].hz(now), sensor_rates_[2].hz(now)});
        latest_["motion_rate_hz"] = motion_rate_.hz(now);
        latest_["output_rate_hz"] = output_rate_.hz(now);
        latest_["left_ready"] = shoe_ready(left_shoe_, 1, now);
        latest_["right_ready"] = shoe_ready(right_shoe_, 2, now);
    }

    Clock::duration freshness_window(std::size_t channel, Clock::time_point now) const {
        const auto rate = sensor_rates_[channel].hz(now);

        if (rate == 0)
            return 50ms;

        return std::chrono::duration_cast<Clock::duration>(
            std::chrono::duration<double>(std::clamp(4.0 / rate, .020, .250)));
    }

    bool fresh(const std::optional<Clock::time_point>& last, std::size_t channel,
               Clock::time_point now) const {
        return sensor_fresh(last, now, freshness_window(channel, now));
    }

    bool body_ready(Clock::time_point now) const {
        return body_quat_.has_value() && fresh(last_body_, 0, now);
    }

    bool shoe_ready(const ShoeReading& shoe, std::size_t channel, Clock::time_point now) const {
        return shoe.position.has_value() && fresh(shoe.last_sample, channel, now);
    }

    bool inputs_fresh(Clock::time_point now) const {
        return body_ready(now) && shoe_ready(left_shoe_, 1, now) &&
               shoe_ready(right_shoe_, 2, now);
    }

    void invalidate_direction_epoch() {
        body_quat_.reset();
        last_body_.reset();
        left_shoe_.invalidate();
        right_shoe_.invalidate();
        sensor_rates_ = {};
        motion_rate_ = {};
    }

    void expire_inputs(Clock::time_point now) {
        if (body_quat_ && !body_ready(now)) {
            invalidate_direction_epoch();
            publish_disconnected(waiting_status(now), now);
            return;
        }

        // Discard expired measurements even while already waiting. Retained
        // timestamps are useful for rate accounting, but cannot restore readiness.
        if (left_shoe_.position && !shoe_ready(left_shoe_, 1, now))
            left_shoe_.expire();
        if (right_shoe_.position && !shoe_ready(right_shoe_, 2, now))
            right_shoe_.expire();
        if (streaming_ && !inputs_fresh(now))
            publish_disconnected(waiting_status(now), now);
    }

    int next_poll_timeout(Clock::time_point now) const {
        // poll wakes immediately on actual HID input. On quiet streams,
        // wake at the earliest expiry rather than adding another 50 ms.
        if (!inputs_fresh(now))
            return 50;

        const auto deadline = std::min({*last_body_ + freshness_window(0, now),
                                        *left_shoe_.last_sample + freshness_window(1, now),
                                        *right_shoe_.last_sample + freshness_window(2, now)});

        return static_cast<int>(std::clamp<std::int64_t>(
            std::chrono::ceil<std::chrono::milliseconds>(deadline - now).count(), 1, 50));
    }

    void neutral_output() {
        std::exception_ptr failure;

        try {
            if (writer_)
                writer_->write(0.0, 0.0, false, false);
        } catch (...) {
            failure = std::current_exception();
        }

        try {
            if (pad_)
                pad_->set_locomotion(0.0, 0.0, false, false);
        } catch (...) {
            if (!failure)
                failure = std::current_exception();
        }

        if (!failure && (writer_ || pad_))
            output_rate_.observe(Clock::now());

        if (failure)
            std::rethrow_exception(failure);
    }

    void write_motion_output(double x, double y, bool sprint) {
        if (writer_)
            writer_->write(x, y, sprint, false);

        if (pad_)
            pad_->set_locomotion(x, y, sprint, false);

        if (writer_ || pad_)
            output_rate_.observe(Clock::now());
    }

    std::string waiting_status(Clock::time_point now) const {
        std::string missing;

        if (!body_ready(now))
            missing += "direction";

        if (!shoe_ready(left_shoe_, 1, now)) {
            if (!missing.empty())
                missing += ", ";

            missing += "left shoe";
        }

        if (!shoe_ready(right_shoe_, 2, now)) {
            if (!missing.empty())
                missing += ", ";

            missing += "right shoe";
        }

        return missing.empty() ? "Waiting for sensor stream" : "Waiting for " + missing;
    }

    void publish_waiting_if_changed(const std::string& status, Clock::time_point now) {
        if (streaming_ || latest_.value("connected", false) ||
            latest_.value("status", std::string{}) != status ||
            latest_.value("moving", false))
            publish_disconnected(status, now);
    }

    void publish_disconnected(const std::string& status, Clock::time_point now) {
        streaming_ = false;
        recenter_pending_ = false;
        neutral_output();
        model_.reset_motion();
        if (!body_ready(now))
            body_quat_.reset();

        if (!shoe_ready(left_shoe_, 1, now))
            left_shoe_.expire();

        if (!shoe_ready(right_shoe_, 2, now))
            right_shoe_.expire();

        neutralize_hud_state(latest_, status);
        latest_["footL"] = Json::array({0, 0});
        latest_["footR"] = Json::array({0, 0});
        latest_["left_ready"] = false;
        latest_["right_ready"] = false;
        publish_state(true);
    }

    std::string assess(int fd) {
        const auto end = Clock::now() + 1500ms;
        std::vector<double> quaternion_magnitudes;
        std::array<int, 2> good{};
        std::array<int, 2> bad{};
        auto last_poll = Clock::time_point{};
        SensorDecoder decoder;

        while (Clock::now() < end) {
            const auto now = Clock::now();

            if (now - last_poll >= 300ms) {
                checked_write_command(fd, kPoll, "poll receiver during sensor assessment");
                last_poll = now;
            }
            pollfd descriptor{fd, POLLIN, 0};
            const int ready = ::poll(&descriptor, 1, 50);

            if (ready < 0) {
                if (errno == EINTR)
                    continue;

                throw std::system_error(errno, std::generic_category(),
                                        "poll receiver during assessment");
            }

            if (ready == 0)
                continue;

            if (descriptor.revents & (POLLERR | POLLHUP | POLLNVAL))
                throw std::runtime_error("receiver disconnected during sensor assessment");

            if (!(descriptor.revents & POLLIN))
                continue;

            std::array<std::uint8_t, 64> bytes{};
            const auto count = ::read(fd, bytes.data(), bytes.size());

            if (count < 0 && (errno == EAGAIN || errno == EINTR))
                continue;

            if (count <= 0)
                throw std::runtime_error("receiver returned EOF during sensor assessment");

            const auto frame =
                decoder.parse(std::span(bytes.data(), static_cast<std::size_t>(count)));

            if (frame.kind == "body" && frame.quat) {
                double norm = 0.0;

                for (const auto value : *frame.quat)
                    norm += value * value;

                quaternion_magnitudes.push_back(std::sqrt(norm));
            } else if (frame.kind == "foot_left" || frame.kind == "foot_right") {
                const std::size_t index = frame.kind == "foot_left" ? 0u : 1u;
                (frame.foot ? good : bad)[index]++;
            }
        }

        if (!quaternion_magnitudes.empty()) {
            double average = 0.0;

            for (const auto value : quaternion_magnitudes)
                average += value;

            average /= static_cast<double>(quaternion_magnitudes.size());

            if (!(average >= 0.9 && average <= 1.1)) {
                std::ostringstream message;
                message << "waist sensor mis-moded (|q|=" << std::fixed << std::setprecision(2)
                        << average << ')';
                return message.str();
            }
        }

        for (std::size_t i = 0; i < 2; ++i) {
            if (bad[i] && !good[i])
                return i == 0 ? "left mis-moded (IMU, not position)"
                              : "right mis-moded (IMU, not position)";
        }

        return "ok";
    }

    void recenter() {
        calibrated_heading_ = model_.heading();
        calibrated_hmd_ = hmd_yaw_;
        ++recenter_sequence_;
    }

    LocomotionModel model_;
    std::string output_;
    Json params_;
    std::string record_label_;
    Json latest_;
    StatePublisher publisher_;
    std::string terminal_error_;
    ShoeReading left_shoe_;
    ShoeReading right_shoe_;
    std::optional<Clock::time_point> last_body_;
    std::optional<std::array<double, 4>> body_quat_;
    Clock::time_point last_state_publish_{};
    std::array<RateMeter, 3> sensor_rates_{};
    RateMeter motion_rate_{};
    RateMeter output_rate_{};
    bool recenter_pending_{false};
    std::optional<int> battery_;
    std::optional<int> firmware_;
    std::array<std::optional<int>, 3> batteries_{};
    std::optional<int> heart_rate_;
    Clock::time_point heart_rate_time_{};
    std::optional<double> hmd_yaw_;
    double calibrated_heading_{0.0};
    std::optional<double> calibrated_hmd_;
    std::uint32_t recenter_sequence_{0};
    bool optical_quality_supported_{false};
    MotionSnapshot motion_snapshot_;
    bool streaming_{false};
    std::unique_ptr<VirtualGamepad> pad_;
    std::unique_ptr<StickWriter> writer_;
    std::unique_ptr<HmdYaw> hmd_;
    std::unique_ptr<HmdYaw> hmd_openvr_;
    MotionRecorder recorder_;
};

void signal_stop(int) {
    g_stop.store(true, std::memory_order_relaxed);
}

void test_sensor_decoding() {
    constexpr const char* left_status =
        "1f55aa000032000200f71a05ffffffffffffff00000000000800000000000000";
    constexpr const char* right_status =
        "1f55aa000032010300006205ffffffffffffff00000000002400000000000000";
    constexpr const char* direction_status =
        "1f55aa0000320201007e570426000000000000ffffff00000000000000000000";
    constexpr const char* left = "1f55aa0000300001004e20f71a05ffffffffffffff0000000000070000000000";
    constexpr const char* right =
        "1f55aa0000300101000745006205ffffffffffffff0000000000240000000000";
    constexpr const char* body = "1f55aa0000300204dcab1af7e64126000000000000ffffff0000000000000000";

    SensorDecoder decoder;
    const auto left_info = decoder.parse(decode_hex(left_status));
    const auto right_info = decoder.parse(decode_hex(right_status));
    const auto direction_info = decoder.parse(decode_hex(direction_status));
    require(left_info.kind == "status_left" && left_info.role == 2 && left_info.battery == 26 &&
                left_info.changed,
            "left role/battery assignment");
    require(right_info.kind == "status_right" && right_info.role == 3 && right_info.battery == 98,
            "right role/battery assignment");
    require(direction_info.kind == "status_direction" && direction_info.role == 1 &&
                direction_info.battery == 87,
            "direction role/battery assignment");
    const auto left_frame = decoder.parse(decode_hex(left));
    const auto right_frame = decoder.parse(decode_hex(right));
    const auto body_frame = decoder.parse(decode_hex(body));
    require(left_frame.kind == "foot_left" && left_frame.foot &&
                *left_frame.foot == std::make_pair<std::int16_t, std::int16_t>(0, 0) &&
                left_frame.idle,
            "left position/idle decode");
    require(right_frame.kind == "foot_right" && right_frame.foot && !right_frame.idle,
            "right position decode");
    require(body_frame.kind == "body" && body_frame.quat && valid_quaternion(*body_frame.quat),
            "direction quaternion decode");
    auto wrong_mode = decode_hex(left);
    wrong_mode[7] = 0x34;
    const auto guarded = decoder.parse(wrong_mode);
    require(guarded.kind == "foot_left" && !guarded.foot,
            "wrong shoe mode must not become a position");
    auto bad_battery = decode_hex(right_status);
    bad_battery[10] = 255;
    require(!decoder.parse(bad_battery).battery, "invalid battery must remain unknown");
}

void test_recenter_button() {
    SensorDecoder recenter_decoder;
    recenter_decoder.parse(
        decode_hex("1f55aa00003200010066510426000000000000ffffff00000000000000000000"));
    auto pressed = decode_hex("1f55aa00003000aadb4a1a90e79126000000000000ffffff0080000000000000");
    auto released = decode_hex("1f55aa00003000aadb481a91e79326000000000000ffffff0000000000000000");
    require(!recenter_decoder.parse(pressed).recenter,
            "joining while recenter button is held must not trigger");
    recenter_decoder.parse(released);
    require(recenter_decoder.parse(pressed).recenter, "physical recenter rising edge");
    require(!recenter_decoder.parse(pressed).recenter, "held recenter button must trigger once");
}

void test_stick_mapping() {
    const auto forward = stick_from_state(0.0, 5.0);
    const auto rightward = stick_from_state(90.0, 5.0);
    const auto head_relative = stick_from_state(0.0, 5.0, 90.0);
    require(std::abs(forward.first) < 1e-9 && std::abs(forward.second - 1.0) < 1e-9,
            "forward stick direction");
    require(std::abs(rightward.first - 1.0) < 1e-9 && std::abs(rightward.second) < 1e-9,
            "right stick direction");
    require(std::abs(head_relative.first + 1.0) < 1e-9, "HMD-relative direction");
}

void test_locomotion_model() {
    const auto start = Clock::time_point{} + 100s;
    const std::array<double, 4> identity{1.0, 0.0, 0.0, 0.0};
    const std::pair<std::int16_t, std::int16_t> stationary{0, 0};
    LocomotionParams cadence_params;
    cadence_params.deadzone = 100000.0;
    LocomotionModel cadence_model(cadence_params);
    cadence_model.update(identity, stationary, stationary, false, false, start);
    cadence_model.update(identity, stationary, stationary, true, false, start + 200ms);
    const auto cadence =
        cadence_model.update(identity, stationary, stationary, true, true, start + 700ms);
    require(cadence.steps == 2 && cadence.cadence_spm == 60, "alternating-step cadence");

    LocomotionParams slow_params;
    slow_params.deadzone = 0.0;
    slow_params.accel_up = 10.0;
    slow_params.speed_scale = 1.0;
    LocomotionParams fast_params = slow_params;
    fast_params.speed_scale = 2.0;
    const std::pair<std::int16_t, std::int16_t> forward_slip{0, 350};
    LocomotionModel slow_model(slow_params);
    LocomotionModel fast_model(fast_params);
    const auto slow = slow_model.update(identity, forward_slip, std::nullopt, true, false, start);
    const auto fast = fast_model.update(identity, forward_slip, std::nullopt, true, false, start);
    require(slow.speed > 0.0 && std::abs(fast.speed - slow.speed * 2.0) < 1e-9,
            "foot-slip speed scale");

    LocomotionParams cruise_params;
    cruise_params.deadzone = 0.0;
    cruise_params.accel_up = 10.0;
    cruise_params.cruise_enabled = 1.0;
    cruise_params.cruise_speed = 3.5;
    cruise_params.cruise_engage_s = 1.0;
    LocomotionModel cruise_model(cruise_params);
    cruise_model.update(identity, forward_slip, std::nullopt, true, false, start);
    const auto cruising =
        cruise_model.update(identity, forward_slip, std::nullopt, true, false, start + 1100ms);
    require(cruising.moving && cruising.speed >= 3.5, "sustained-forward cruise latch");
}

void test_stick_abi() {
    const auto abi = encode_stick_frame(0.25, -0.5, true, true, 0x12345678u);
    require(std::abs(read_f32_le(abi.data()) - 0.25f) < 1e-6f &&
                std::abs(read_f32_le(abi.data() + 4) + 0.5f) < 1e-6f,
            "shared-memory float layout");
    require(read_u32_le(abi.data() + 8) == 3u && read_u32_le(abi.data() + 12) == 0x12345678u,
            "shared-memory button/sequence layout");
}

Json test_hud_state() {
    Json hud_params = default_params();
    hud_params["pace_model"] = 0.0;
    hud_params["walking_vibration"] = 0.0;
    Json hud = make_hud_state(hud_params, "Offline self-test");
    constexpr std::array<const char*, 31> hud_fields{"connected",
                                                     "status",
                                                     "speed",
                                                     "heading",
                                                     "direction",
                                                     "cadence_spm",
                                                     "sensor_rate_hz",
                                                     "motion_rate_hz",
                                                     "output_rate_hz",
                                                     "moving",
                                                     "sprinting",
                                                     "footL",
                                                     "footR",
                                                     "groundedL",
                                                     "groundedR",
                                                     "battery",
                                                     "left_battery",
                                                     "right_battery",
                                                     "fw",
                                                     "left_ready",
                                                     "right_ready",
                                                     "hr",
                                                     "hmd_yaw",
                                                     "stick",
                                                     "recenter_seq",
                                                     "cal_offset",
                                                     "cal_hmd_offset",
                                                     "haptics_supported",
                                                     "haptics_level",
                                                     "haptics_error",
                                                     "params"};
    for (const auto* key : hud_fields)
        require(hud.contains(key), std::string("HUD schema field missing: ") + key);

    require(hud["params"].value("pace_model", -1.0) == 0.0 &&
                hud["params"].contains("walking_vibration") && hud["sensor_rate_hz"].is_array() &&
                hud["sensor_rate_hz"].size() == 3,
            "HUD effective parameter and sensor-rate schema");
    hud["connected"] = true;
    hud["speed"] = 2.5;
    hud["moving"] = true;
    hud["sprinting"] = true;
    hud["stick"] = {0.25, 0.75};
    neutralize_hud_state(hud, "Offline disconnect");
    require(!hud.value("connected", true) && hud.value("speed", -1.0) == 0.0 &&
                !hud.value("moving", true) && !hud.value("sprinting", true) &&
                hud["stick"] == Json::array({0.0, 0.0}),
            "disconnect state is fail-closed and neutral");

    return hud;
}

void test_shoe_reading() {
    ShoeReading shoe;
    const auto now = Clock::time_point{} + 1s;
    shoe.position = std::pair<std::int16_t, std::int16_t>{12, -34};
    shoe.last_sample = now;

    shoe.update_contact(false, true, true);
    require(shoe.contact_count == 1 && !shoe.grounded, "first contact is not confirmed");
    shoe.update_contact(false, true, true);
    require(shoe.contact_count == 2 && shoe.grounded, "second contact is confirmed");
    shoe.update_contact(true, true, true);
    require(shoe.contact_count == 0 && !shoe.grounded, "idle clears contact");

    shoe.expire();
    require(!shoe.position && shoe.last_sample == now && shoe.confidence == 0.0 && !shoe.grounded &&
                shoe.contact_count == 0,
            "expiry clears movement but preserves sample timestamp");

    shoe.invalidate();
    require(!shoe.last_sample, "invalid report clears sample timestamp");

    // The 2F37 gate rejects contact immediately even when legacy confidence
    // would still indicate ground contact. Old receiver behavior is unchanged.
    ShoeReading legacy;
    ShoeReading optical;
    for (int i = 0; i < 16; ++i) {
        legacy.update_contact(false, false, false);
        optical.update_contact(false, false, false, true);
    }
    require(legacy.grounded && optical.grounded, "established shoe contact");
    legacy.update_contact(true, false, false);
    optical.update_contact(true, false, false, true);
    require(legacy.grounded && !optical.grounded && optical.contact_count == 0,
            "2F37 optical rejection clears legacy contact immediately");
    optical.expire();
    optical.update_contact(false, false, false, true);
    require(!optical.grounded && optical.contact_count == 1,
            "first report after expiry cannot inherit confidence");
}

void test_sensor_freshness() {
    const auto fresh_at = Clock::time_point{} + 101s;
    const std::optional<Clock::time_point> fresh_body = fresh_at;
    const std::optional<Clock::time_point> fresh_left = fresh_at - 100ms;
    const std::optional<Clock::time_point> fresh_right = fresh_at - 250ms;
    require(all_sensors_fresh(fresh_body, fresh_left, fresh_right, fresh_at),
            "all three fresh inputs accepted at freshness boundary");
    require(!all_sensors_fresh(fresh_body, fresh_left, fresh_right, fresh_at + 1ms),
            "stale shoe input rejects locomotion");
    require(!all_sensors_fresh(fresh_body, fresh_left, std::nullopt, fresh_at),
            "missing shoe input rejects locomotion");
}

void test_receiver_expiry(const fs::path& directory) {
    LocomotionParams params;
    params.pace_model = 1.0;
    params.deadzone = 20.0;
    params.accel_up = .6;
    Receiver receiver(LocomotionModel(params), "none", default_params(), "",
                      directory / "receiver-state.json");
    const auto input_path = directory / "receiver-input";
    receiver.writer_ = std::make_unique<StickWriter>(std::vector<fs::path>{input_path});

    SensorFrame body, left, right;
    body.kind = "body";
    body.quat = std::array<double, 4>{1., 0., 0., 0.};
    left.kind = "foot_left";
    right.kind = "foot_right";
    left.foot = right.foot = std::pair<std::int16_t, std::int16_t>{0, 1800};
    const auto start = Clock::now() - 1s;
    for (int i = 0; i < 10; ++i) {
        const auto at = start + i * 10ms;
        receiver.body_quat_ = body.quat;
        receiver.last_body_ = at;
        receiver.sensor_rates_[0].observe(at);
        receiver.update_foot(left, at, Receiver::FootSide::left, true, false);
        receiver.update_foot(right, at, Receiver::FootSide::right, true, false);
        receiver.update_motion(body, at);
    }
    require(receiver.streaming_ && receiver.motion_snapshot_.state.speed > 0.0 &&
                receiver.left_shoe_.grounded && receiver.right_shoe_.grounded,
            "fixture establishes active movement and contact");

    // No outer poll tick between these reports: a returning direction packet
    // must not renew the expired tracking epoch before it is neutralized.
    receiver.process_frame(left, start + 120ms);
    receiver.process_frame(right, start + 120ms);
    require(receiver.inputs_fresh(start + 130ms), "direction freshness boundary is inclusive");
    require(!receiver.inputs_fresh(start + 131ms), "old direction expires before return");
    receiver.process_frame(body, start + 131ms);
    require(!receiver.streaming_ && !receiver.inputs_fresh(start + 131ms) &&
                !receiver.left_shoe_.position && !receiver.right_shoe_.position &&
                !receiver.left_shoe_.last_sample && !receiver.right_shoe_.last_sample &&
                !receiver.left_shoe_.grounded && !receiver.right_shoe_.grounded &&
                receiver.body_quat_ == body.quat && receiver.last_body_ == start + 131ms,
            "returning direction ends old epoch before accepting new body");
    {
        std::array<std::uint8_t, sizeof(KatInput)> bytes{};
        std::ifstream stream(input_path, std::ios::binary);
        stream.read(reinterpret_cast<char*>(bytes.data()), bytes.size());
        require(stream.good() && read_f32_le(bytes.data()) == 0.f &&
                    read_f32_le(bytes.data() + 4) == 0.f && read_u32_le(bytes.data() + 8) == 0u,
                "direction expiry writes neutral axes and buttons");
    }
    receiver.process_frame(left, start + 132ms);
    require(!receiver.streaming_, "only one reacquired shoe cannot resume movement");
    receiver.process_frame(right, start + 133ms);
    require(receiver.streaming_ && receiver.motion_snapshot_.state.speed == 0.0 &&
                !receiver.left_shoe_.grounded && !receiver.right_shoe_.grounded,
            "both shoes must reacquire contact without old movement history");

    // A rate window can widen after expiry; timestamps alone are insufficient.
    receiver.left_shoe_.expire();
    require(receiver.left_shoe_.last_sample && !receiver.left_shoe_.position &&
                !receiver.inputs_fresh(start + 133ms),
            "expired position cannot become ready from timestamp alone");

    // Invalid direction reports end an epoch just like timeout, even if the
    // next valid body report arrives within the old shoe freshness windows.
    for (int i = 0; i < 10; ++i) {
        const auto at = start + 140ms + i * 10ms;
        receiver.process_frame(body, at);
        receiver.process_frame(left, at);
        receiver.process_frame(right, at);
    }
    require(receiver.streaming_ && receiver.motion_snapshot_.state.speed > 0.0 &&
                receiver.left_shoe_.grounded && receiver.right_shoe_.grounded,
            "invalid direction fixture establishes active movement");
    for (bool missing : {false, true}) {
        const auto at = start + (missing ? 350ms : 231ms);
        SensorFrame invalid = body;
        if (missing)
            invalid.quat.reset();
        else
            invalid.quat = std::array<double, 4>{0., 0., 0., 0.};
        require(receiver.inputs_fresh(at), "invalid direction arrives before expiry");
        receiver.process_frame(invalid, at);
        require(!receiver.streaming_ && !receiver.body_quat_ && !receiver.last_body_ &&
                    !receiver.left_shoe_.position && !receiver.right_shoe_.position &&
                    !receiver.left_shoe_.last_sample && !receiver.right_shoe_.last_sample &&
                    !receiver.left_shoe_.grounded && !receiver.right_shoe_.grounded &&
                    receiver.left_shoe_.confidence == 0.0 && receiver.right_shoe_.confidence == 0.0,
                "invalid direction clears old shoe epoch");
        {
            std::array<std::uint8_t, sizeof(KatInput)> bytes{};
            std::ifstream stream(input_path, std::ios::binary);
            stream.read(reinterpret_cast<char*>(bytes.data()), bytes.size());
            require(stream.good() && read_f32_le(bytes.data()) == 0.f &&
                        read_f32_le(bytes.data() + 4) == 0.f && read_u32_le(bytes.data() + 8) == 0u,
                    "invalid direction writes neutral axes and buttons");
        }
        receiver.process_frame(body, at + 1ms);
        require(!receiver.streaming_ && !receiver.inputs_fresh(at + 1ms),
                "immediate valid direction cannot restore old shoe epoch");
        receiver.process_frame(left, at + 2ms);
        require(!receiver.streaming_, "invalid direction recovery needs both shoes");
        receiver.process_frame(right, at + 3ms);
        require(receiver.streaming_ && receiver.motion_snapshot_.state.speed == 0.0 &&
                    !receiver.left_shoe_.grounded && !receiver.right_shoe_.grounded,
                "invalid direction recovery starts with fresh contact");
        if (!missing) {
            for (int i = 0; i < 11; ++i) {
                const auto next = start + 240ms + i * 10ms;
                receiver.process_frame(body, next);
                receiver.process_frame(left, next);
                receiver.process_frame(right, next);
            }
        }
    }
    receiver.publisher_.stop();
}

void test_recorder_and_publisher(const Json& hud) {
    char directory_template[] = "/tmp/katwalk-daemon-selftest-XXXXXX";
    char* directory = ::mkdtemp(directory_template);
    require(directory != nullptr, "create temporary recorder directory");
    const fs::path temporary(directory);
    {
        MotionRecorder recorder;
        const auto path = recorder.start("offline-self-test", temporary);
        SensorFrame sample;
        sample.kind = "foot_left";
        sample.foot = std::make_pair<std::int16_t, std::int16_t>(12, -34);
        sample.battery = 88;
        sample.raw = {0x1f, 0x55, 0xaa};
        recorder.write(Clock::now(), sample);
        require(recorder.status().value("recording", false) &&
                    recorder.status().value("count", std::uint64_t{0}) == 1,
                "recorder status");
        recorder.stop();
        std::ifstream file(path);
        std::string line;
        require(static_cast<bool>(std::getline(file, line)), "recorder JSONL line");
        const auto row = Json::parse(line);
        require(row.value("label", std::string{}) == "offline-self-test" &&
                    row.value("kind", std::string{}) == "foot_left" && row.value("x", 0) == 12 &&
                    row.value("y", 0) == -34 && row.value("battery", 0) == 88 &&
                    row.value("raw", std::string{}) == "1f55aa",
                "recorder JSONL content");
    }

    const auto state_path = temporary / "state.json";
    {
        StatePublisher publisher(state_path);

        for (int i = 0; i < 200; ++i)
            publisher.submit({{"progress", i}});

        publisher.submit(hud);
    }
    {
        std::ifstream file(state_path);
        const auto published = Json::parse(file);
        require(published.value("status", std::string{}) == "Offline disconnect" &&
                    !published.value("connected", true) &&
                    published["params"].value("pace_model", -1.0) == 0.0,
                "atomic HUD state publication");
    }

    const auto blocked_parent = temporary / "not-a-directory";
    {
        std::ofstream blocker(blocked_parent);
        require(static_cast<bool>(blocker), "create state-publisher failure fixture");
    }
    bool publication_failure_reported = false;
    {
        StatePublisher failing_publisher(blocked_parent / "state.json");
        failing_publisher.submit(hud);

        try {
            failing_publisher.stop();
        } catch (const std::exception&) {
            publication_failure_reported = true;
        }
    }

    require(publication_failure_reported,
            "publisher joins worker and reports filesystem failure during shutdown");
    test_receiver_expiry(temporary);
    fs::remove_all(temporary);
}

int run_self_test() {
    try {
        test_sensor_decoding();
        test_recenter_button();
        test_stick_mapping();
        test_locomotion_model();
        test_stick_abi();

        const auto hud = test_hud_state();
        test_sensor_freshness();
        test_shoe_reading();
        test_recorder_and_publisher(hud);

        std::cout << "daemon self-test: PASS (parser, channel roles, mode guard, recenter, "
                     "fusion, cadence, speed scale, cruise, recorder, HUD state, stale-input "
                     "guards, shared ABI)\n";

        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';

        return 1;
    }
}

} // namespace

namespace kat {

int daemon_main(int argc, char** argv) {
    std::string output = "vr";
    std::optional<std::string> record_label;
    bool self_test = false;
    bool legacy_model = false;
    auto usage = [&] {
        std::cout
            << "Usage: katwalkd [--output vr|gamepad|none] [--record LABEL] [--legacy-model] "
               "[--self-test]\n"
               "Read the KAT Walk C2+ and publish locomotion. Default output is the OpenXR "
               "shared-memory stick.\n"
               "--record LABEL writes raw motion frames to a timestamped JSONL recording.\n"
               "Uses the active profile's legacy, gait-adaptive or responsive movement model.\n"
               "--legacy-model selects the original locomotion model for this run only.\n";
    };

    for (int i = 1; i < argc; ++i) {
        const std::string argument(argv[i]);

        if (argument == "--help" || argument == "-h") {
            usage();

            return 0;
        }

        if (argument == "--self-test") {
            self_test = true;
            continue;
        }

        if (argument == "--legacy-model") {
            legacy_model = true;
            continue;
        }

        if (argument == "--record") {
            if (i + 1 >= argc || std::string(argv[i + 1]).empty() ||
                std::string(argv[i + 1]).rfind("--", 0) == 0) {
                std::cerr << "--record requires a non-empty LABEL\n";
                usage();

                return 2;
            }

            if (record_label) {
                std::cerr << "--record may be specified only once\n";

                return 2;
            }

            record_label = argv[++i];
            continue;
        }

        if (argument == "--output" && i + 1 < argc) {
            output = argv[++i];

            if (output == "vr" || output == "gamepad" || output == "none")
                continue;

            std::cerr << "invalid --output value: " << output << '\n';
            usage();

            return 2;
        }

        std::cerr << "unknown argument: " << argument << '\n';
        usage();

        return 2;
    }

    if (self_test)
        return run_self_test();

    try {
        RuntimeLock lock;

        if (retired_daemon_running()) {
            std::cerr << "A retired KatWalk daemon is already running; stop it before starting "
                         "katwalkd\n";

            return 1;
        }

        auto configured_params = load_profile_params();
        const double pace_model = configured_params.value("pace_model", 0.0);

        if (pace_model != 0.0 && pace_model != 1.0 && pace_model != 2.0)
            throw std::runtime_error("Invalid pace_model in active profile");

        if (legacy_model)
            configured_params["pace_model"] = 0.0;

        const auto params = LocomotionParams::from_json(configured_params);
        std::signal(SIGINT, signal_stop);
        std::signal(SIGTERM, signal_stop);
        std::cout << "katwalkd: output=" << output << "; Ctrl-C to stop\n";
        Receiver receiver(LocomotionModel(params), output, configured_params,
                          record_label.value_or(std::string{}));
        try {
            return receiver.run();
        } catch (const std::exception& error) {
            receiver.fail(error.what());

            throw;
        }
    } catch (const std::exception& error) {
        std::cerr << "katwalkd: " << error.what() << '\n';

        return 1;
    }
}

} // namespace kat

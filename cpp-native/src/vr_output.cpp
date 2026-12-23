#include "daemon_core.hpp"

#include "katwalk_shm.h"
#include "wire_bytes.hpp"

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <iostream>

#include <fcntl.h>
#include <linux/input.h>
#include <linux/uinput.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <thread>
#include <unistd.h>

namespace kat {

using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;
using safety::UniqueFd;

// Read the wire format by field offset, without mapping a live producer file.
static_assert(sizeof(KatPoses) == 168);
static_assert(sizeof(KatInput) == 16);
constexpr std::size_t kPoseBytes = sizeof(KatPoses);
constexpr std::uint32_t kSprintButton = 1u;
constexpr std::uint32_t kJumpButton = 2u;
constexpr std::chrono::seconds kHmdStale{2};
constexpr std::chrono::seconds kHmdRetry{3};

HmdYaw::~HmdYaw() {
    drop();
}

bool HmdYaw::attach() {
    if (fd_)
        return true;
    if (!safety::trusted_shared_parent(path_))
        return false;

    UniqueFd fd(::open(path_.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK));

    if (!fd)
        return false;

    struct stat info{};
    struct stat path_info{};

    if (::fstat(fd.get(), &info) != 0 || ::lstat(path_.c_str(), &path_info) != 0 ||
        !safety::owned_shared_file(info) || !safety::owned_shared_file(path_info) ||
        info.st_size < static_cast<off_t>(kPoseBytes) || info.st_dev != path_info.st_dev ||
        info.st_ino != path_info.st_ino)
        return false;

    fd_ = std::move(fd);
    next_identity_check_ = Clock::now() + 1s;

    return true;
}

bool HmdYaw::start() {
    return attach();
}

bool RecenterTracker::observe(std::uint32_t sequence) {
    const bool trigger = last_ && sequence > *last_;
    last_ = sequence;
    return trigger;
}

void RecenterTracker::reset() {
    last_.reset();
}

PoseReadout HmdYaw::poll(Clock::time_point now) {
    if (!fd_) {
        if (now < next_try_)
            return {};

        next_try_ = now + kHmdRetry;

        if (!attach())
            return {};
    }

    if (now >= next_identity_check_) {
        next_identity_check_ = now + 1s;
        struct stat opened{};
        struct stat path{};

        if (::fstat(fd_.get(), &opened) != 0 ||
            !safety::trusted_shared_parent(path_) || ::lstat(path_.c_str(), &path) != 0 ||
            !safety::owned_shared_file(path) || opened.st_dev != path.st_dev ||
            opened.st_ino != path.st_ino) {
            drop();

            return {};
        }
    }

    std::array<std::uint8_t, kPoseBytes> first{};
    std::array<std::uint8_t, kPoseBytes> second{};

    try {
        safety::pread_exact(fd_.get(), std::as_writable_bytes(std::span(first)), 0);
        safety::pread_exact(fd_.get(), std::as_writable_bytes(std::span(second)), 0);
    } catch (const std::system_error&) {
        drop();
        return {};
    }

    // Require matching snapshots before accepting a new pose sequence.
    if (first != second)
        return {};

    const auto* bytes = first.data();
    const auto sequence = read_u32_le(bytes + offsetof(KatPoses, seq));
    const auto valid = read_u32_le(bytes + offsetof(KatPoses, hmd_valid));
    const double yaw = static_cast<double>(read_f32_le(bytes + offsetof(KatPoses, hmd_yaw_deg)));
    const auto recenter_seq = read_u32_le(bytes + offsetof(KatPoses, recenter_seq));

    if (!sequence) {
        last_sequence_.reset();
        yaw_.reset();
        recenter_.reset();

        return {};
    }

    const bool recenter = recenter_.observe(recenter_seq);

    if (!last_sequence_) {
        // An existing file does not prove a live producer.
        last_sequence_ = sequence;
        last_change_ = now;

        return PoseReadout{std::nullopt, recenter};
    }

    if (sequence != *last_sequence_) {
        last_sequence_ = sequence;
        last_change_ = now;

        if (valid && std::isfinite(yaw))
            yaw_ = yaw;
        else
            yaw_.reset();
    }

    if (!valid || !std::isfinite(yaw))
        yaw_.reset();

    if (now - last_change_ > kHmdStale) {
        // Reopen on a stale producer so atomic file replacement can recover.
        drop();
    }

    return PoseReadout{yaw_, recenter};
}

void HmdYaw::drop() {
    (void)fd_.reset();
    yaw_.reset();
    last_sequence_.reset();
    next_try_ = Clock::now() + kHmdRetry;
    next_identity_check_ = {};
}

void HmdYaw::stop() {
    drop();
}

HmdReaders::HmdReaders() : openvr_("/tmp/katwalk/poses_openvr") {}

bool HmdReaders::start() {
    const bool primary_ready = openxr_.start();
    const bool fallback_ready = openvr_.start();
    return primary_ready || fallback_ready;
}

PoseReadout HmdReaders::poll(Clock::time_point now) {
    const auto primary = openxr_.poll(now);
    const auto fallback = openvr_.poll(now);
    return PoseReadout{primary.yaw ? primary.yaw : fallback.yaw,
                       primary.recenter || fallback.recenter};
}

void HmdReaders::stop() {
    openxr_.stop();
    openvr_.stop();
}

std::array<std::uint8_t, 16> encode_stick_frame(double x, double y, bool sprint, bool jump,
                                                std::uint32_t sequence) {
    std::array<std::uint8_t, sizeof(KatInput)> data{};
    const float stick_x = static_cast<float>(x);
    const float stick_y = static_cast<float>(y);
    std::uint32_t bits = 0;

    std::memcpy(&bits, &stick_x, sizeof(bits));
    put_u32_le(data.data() + offsetof(KatInput, x), bits);

    std::memcpy(&bits, &stick_y, sizeof(bits));
    put_u32_le(data.data() + offsetof(KatInput, y), bits);

    const std::uint32_t buttons = (sprint ? kSprintButton : 0u) | (jump ? kJumpButton : 0u);
    put_u32_le(data.data() + offsetof(KatInput, buttons), buttons);
    put_u32_le(data.data() + offsetof(KatInput, seq), sequence);

    return data;
}

static std::vector<fs::path> default_input_paths() {
    std::vector<fs::path> paths;

    if (const char* runtime = std::getenv("XDG_RUNTIME_DIR"); runtime && *runtime)
        paths.emplace_back(fs::path(runtime) / "katwalk" / "input");
    // The fallback is also accessible to VR games inside the Steam sandbox.
    paths.emplace_back("/tmp/katwalk/input");
    return paths;
}

StickWriter::StickWriter() : StickWriter(default_input_paths()) {}

StickWriter::StickWriter(const std::vector<fs::path>& paths) {
    std::vector<std::string> seen;

    for (const auto& path : paths) {
        if (std::find(seen.begin(), seen.end(), path.string()) != seen.end())
            continue;

        seen.push_back(path.string());
        std::error_code ec;
        const auto parent = path.parent_path().string();
        fs::create_directories(path.parent_path(), ec);
        if (!safety::trusted_shared_parent(path.string()))
            (void)safety::ensure_owned_directory(parent);
        if (!safety::trusted_shared_parent(path.string()))
            continue;
        const int raw_fd =
            ::open(path.c_str(), O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600);

        if (raw_fd < 0)
            continue;

        UniqueFd fd(raw_fd);
        struct stat info{};

        if (::fstat(fd.get(), &info) != 0 || !S_ISREG(info.st_mode) || info.st_uid != geteuid() ||
            info.st_nlink != 1 || (info.st_mode & 0022))
            continue;

        if (info.st_size != static_cast<off_t>(sizeof(KatInput)) &&
            ::ftruncate(fd.get(), sizeof(KatInput)) != 0)
            continue;

        output_files_.push_back(std::move(fd));
    }

    if (output_files_.empty())
        throw std::runtime_error("VR shared-memory input is unavailable: no writable input file");

    try {
        write(0.0, 0.0);
    } catch (...) {
        close();

        throw;
    }
}

StickWriter::~StickWriter() {
    close();
}

void StickWriter::write(double x, double y, bool sprint, bool jump) {
    if (output_files_.empty())
        throw std::runtime_error("VR shared-memory input is not available");

    if (!std::isfinite(x) || !std::isfinite(y))
        throw std::invalid_argument("Non-finite stick output");

    ++sequence_;
    const auto bytes = encode_stick_frame(x, y, sprint, jump, sequence_);
    int failure = 0;

    for (auto& file : output_files_) {
        try {
            safety::pwrite_frame_once(file.get(), std::as_bytes(std::span(bytes)), 0);
        } catch (const std::system_error& error) {
            if (!failure)
                failure = error.code().value();
        }
    }

    if (failure)
        throw std::system_error(failure, std::generic_category(), "write complete VR input frame");
}

void StickWriter::close() {
    if (!output_files_.empty()) {
        try {
            write(0.0, 0.0);
        } catch (const std::exception& e) {
            std::cerr << "VR output shutdown: " << e.what() << '\n';
        }
    }

    output_files_.clear();
}

VirtualGamepad::VirtualGamepad(const std::string& name) {
    fd_.reset(::open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW));

    if (!fd_)
        throw std::system_error(errno, std::generic_category(), "open /dev/uinput");

    struct stat device_stat{};

    if (::fstat(fd_.get(), &device_stat) < 0)
        throw std::system_error(errno, std::generic_category(), "fstat /dev/uinput");

    if (!S_ISCHR(device_stat.st_mode))
        throw std::runtime_error("/dev/uinput is not a character device");

    try {
        for (const int event : {EV_KEY, EV_ABS, EV_SYN}) {
            if (::ioctl(fd_.get(), UI_SET_EVBIT, event) < 0)
                throw std::system_error(errno, std::generic_category(), "UI_SET_EVBIT");
        }
        constexpr std::array<int, 11> buttons{BTN_A,    BTN_B,      BTN_X,      BTN_Y,
                                              BTN_TL,   BTN_TR,     BTN_SELECT, BTN_START,
                                              BTN_MODE, BTN_THUMBL, BTN_THUMBR};
        for (const int button_code : buttons) {
            if (::ioctl(fd_.get(), UI_SET_KEYBIT, button_code) < 0)
                throw std::system_error(errno, std::generic_category(), "UI_SET_KEYBIT");
        }

        struct Axis {
            int code;
            int minimum;
            int maximum;
        };

        constexpr Axis axes[] = {{ABS_X, -32768, 32767},  {ABS_Y, -32768, 32767},
                                 {ABS_RX, -32768, 32767}, {ABS_RY, -32768, 32767},
                                 {ABS_Z, 0, 255},         {ABS_RZ, 0, 255},
                                 {ABS_HAT0X, -1, 1},      {ABS_HAT0Y, -1, 1}};

        for (const auto& axis : axes) {
            if (::ioctl(fd_.get(), UI_SET_ABSBIT, axis.code) < 0)
                throw std::system_error(errno, std::generic_category(), "UI_SET_ABSBIT");

            uinput_abs_setup setup{};
            setup.code = static_cast<std::uint16_t>(axis.code);
            setup.absinfo.minimum = axis.minimum;
            setup.absinfo.maximum = axis.maximum;

            if (::ioctl(fd_.get(), UI_ABS_SETUP, &setup) < 0)
                throw std::system_error(errno, std::generic_category(), "UI_ABS_SETUP");
        }
        uinput_setup setup{};
        setup.id.bustype = BUS_USB;
        setup.id.vendor = 0x045e;
        setup.id.product = 0x028e;
        setup.id.version = 0x0110;
        std::strncpy(setup.name, name.c_str(), sizeof(setup.name) - 1);

        if (::ioctl(fd_.get(), UI_DEV_SETUP, &setup) < 0)
            throw std::system_error(errno, std::generic_category(), "UI_DEV_SETUP");

        if (::ioctl(fd_.get(), UI_DEV_CREATE) < 0)
            throw std::system_error(errno, std::generic_category(), "UI_DEV_CREATE");

        created_ = true;
        std::this_thread::sleep_for(100ms);
    } catch (...) {
        const auto original = std::current_exception();

        try {
            close();
        } catch (const std::exception& error) {
            std::cerr << "uinput constructor cleanup: " << error.what() << '\n';
        }

        std::rethrow_exception(original);
    }
}

VirtualGamepad::~VirtualGamepad() {
    try {
        close();
    } catch (const std::exception& error) {
        std::cerr << "uinput destructor cleanup: " << error.what() << '\n';
    } catch (...) {
        std::cerr << "uinput destructor cleanup: unknown error\n";
    }
}

// Axis scaling is shared by left_stick, set_locomotion and the neutralization
// path so a batched write can never drift from the single-event path.
int scale_axis(double value) {
    value = std::clamp(value, -1.0, 1.0);

    return static_cast<int>(std::nearbyint(value * (value >= 0.0 ? 32767.0 : 32768.0)));
}

void VirtualGamepad::queue(std::uint16_t type, std::uint16_t code, std::int32_t value) {
    if (!fd_)
        return;

    // Bounded batching: a full batch is flushed so no event is ever dropped
    // and the buffer cannot grow without limit.
    if (batch_size_ == batch_.size())
        flush();

    input_event& event = batch_[batch_size_];
    event.type = type;
    event.code = code;
    event.value = value;
    ++batch_size_;
}

void VirtualGamepad::flush() {
    if (!fd_ || batch_size_ == 0)
        return;

    const std::size_t count = batch_size_;
    // Consume the batch up front: a failed flush must not leave stale events
    // that a later batch would resend out of order.
    batch_size_ = 0;

    write_uinput_events(fd_.get(), std::span<const input_event>(batch_.data(), count), ::write);
}

void VirtualGamepad::left_stick(double x, double y) {
    queue(EV_ABS, ABS_X, scale_axis(x));
    queue(EV_ABS, ABS_Y, scale_axis(-y));
    flush();
}

void VirtualGamepad::button(std::uint16_t code, bool pressed) {
    queue(EV_KEY, code, pressed ? 1 : 0);
    flush();
}

void VirtualGamepad::set_locomotion(double x, double y, bool sprint, bool jump) {
    queue(EV_ABS, ABS_X, scale_axis(x));
    queue(EV_ABS, ABS_Y, scale_axis(-y));
    queue(EV_KEY, BTN_THUMBL, sprint ? 1 : 0);
    queue(EV_KEY, BTN_A, jump ? 1 : 0);
    queue(EV_SYN, SYN_REPORT, 0);
    flush();
}

void VirtualGamepad::close() {
    if (!fd_)
        return;

    std::exception_ptr failure;

    if (created_) {
        try {
            queue(EV_ABS, ABS_X, 0);
            queue(EV_ABS, ABS_Y, 0);
            queue(EV_KEY, BTN_THUMBL, 0);
            queue(EV_KEY, BTN_A, 0);
            queue(EV_SYN, SYN_REPORT, 0);
            flush();
        } catch (...) {
            failure = std::current_exception();
        }
    }

    if (created_ && ::ioctl(fd_.get(), UI_DEV_DESTROY) < 0 && !failure)
        failure = std::make_exception_ptr(
            std::system_error(errno, std::generic_category(), "UI_DEV_DESTROY"));

    const int close_result = fd_.reset();

    if (close_result < 0 && !failure)
        failure = std::make_exception_ptr(
            std::system_error(errno, std::generic_category(), "close /dev/uinput"));

    created_ = false;

    if (failure)
        std::rethrow_exception(failure);
}

} // namespace kat

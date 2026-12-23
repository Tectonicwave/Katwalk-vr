#include "common.hpp"
#include "harness_capture.hpp"
#include "tools.hpp"
#include "usb_tools.hpp"
#include "vibration_protocol.hpp"

#include <algorithm>
#include <array>
#include <cerrno>
#include <cctype>
#include <chrono>
#include <cmath>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <exception>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <iterator>
#include <limits>
#include <map>
#include <optional>
#include <span>
#include <sstream>
#include <stdexcept>
#include <string>
#include <system_error>
#include <thread>
#include <utility>
#include <vector>

#include <fcntl.h>
#include <linux/hidraw.h>
#include <poll.h>
#include <sys/file.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace {

using namespace kat;

namespace fs = std::filesystem;
using Clock = std::chrono::steady_clock;
using vibration_protocol::Bytes;

constexpr std::uint16_t katvr_vendor_id = 0xc4f4;
constexpr int capture_poll_timeout_ms = 250;

volatile std::sig_atomic_t interrupted = 0;

void mark_interrupted(int) {
    interrupted = 1;
}

void install_interrupt_handlers() {
    interrupted = 0;
    std::signal(SIGINT, mark_interrupted);
    std::signal(SIGTERM, mark_interrupted);
}

using Fd = safety::UniqueFd;

std::string errno_text(const std::string& operation) {
    return operation + ": " + std::strerror(errno);
}

double parse_seconds(const char* value, const char* option) {
    char* end = nullptr;
    errno = 0;
    const double result = std::strtod(value, &end);

    if (errno || end == value || *end != '\0' || !std::isfinite(result) || result < 0.0)
        throw std::invalid_argument(std::string(option) + " must be a finite non-negative number");

    return result;
}

int parse_integer(const char* value, const char* option) {
    char* end = nullptr;
    errno = 0;
    const long result = std::strtol(value, &end, 10);

    if (errno || end == value || *end != '\0' || result < std::numeric_limits<int>::min() ||
        result > std::numeric_limits<int>::max())
        throw std::invalid_argument(std::string("invalid value for ") + option);

    return static_cast<int>(result);
}

void usage_configure() {
    std::cout << "Usage: katwalk-tools configure [--auto]\n"
                 "Confirm or pin receiver, seat and armband devices by serial.\n";
}

std::string device_text(const HidDevice& device) {
    return device.name + "  \033[2m(c4f4:" + lower(device.pid) + "  serial " + device.serial +
           "  " + device.path + ")\033[0m";
}

class NativeLock {
    static safety::LockedFile acquire(const fs::path& path) {
        fs::create_directories(path.parent_path());
        safety::UniqueFd fd(::open(path.c_str(), O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, 0600));

        if (!fd)
            throw std::runtime_error(errno_text("open native application lock"));

        struct stat info{};

        if (::fstat(fd.get(), &info) < 0 || !S_ISREG(info.st_mode))
            throw std::runtime_error("native application lock is not a regular file");

        try {
            return safety::LockedFile(std::move(fd), LOCK_EX | LOCK_NB);
        } catch (const std::system_error& error) {
            if (error.code().value() == EWOULDBLOCK || error.code().value() == EAGAIN)
                throw std::runtime_error(
                    "Close KatWalk first; the native application owns the receiver.");

            throw;
        }
    }

  public:
    explicit NativeLock(const fs::path& path = config_dir() / "ui.lock") : lock_(acquire(path)) {}

  private:
    safety::LockedFile lock_;
};

bool has_duplicate_role_assignments(const std::map<std::string, HidDevice>& chosen) {
    for (auto left = chosen.begin(); left != chosen.end(); ++left) {
        for (auto right = std::next(left); right != chosen.end(); ++right) {
            if (left->second.path == right->second.path ||
                (!left->second.serial.empty() && left->second.serial == right->second.serial))
                return true;
        }
    }

    return false;
}

struct DeviceRole {
    const char* name;
    bool required;
};

std::optional<HidDevice> prompt_for_device(const DeviceRole& role,
                                           const std::vector<HidDevice>& devices,
                                           const std::optional<HidDevice>& automatic_match,
                                           std::istream& input, std::ostream& output) {
    std::optional<std::size_t> default_index;

    if (automatic_match) {
        for (std::size_t i = 0; i < devices.size(); ++i) {
            if (devices[i].path == automatic_match->path) {
                default_index = i + 1;
                break;
            }
        }
    }

    for (;;) {
        std::ostringstream hint;

        if (default_index)
            hint << "auto = #" << *default_index;
        else if (role.required)
            hint << "REQUIRED - pick a number";
        else
            hint << "none found";

        output << "  " << std::left << std::setw(9) << role.name << " [" << hint.str() << "] > "
               << std::flush;
        std::string answer;

        if (!std::getline(input, answer)) {
            if (automatic_match || !role.required)
                return automatic_match;

            throw std::runtime_error(
                "input ended before a required receiver was selected; nothing saved");
        }

        answer = lower(trim(answer));

        if (answer.empty() && (automatic_match || !role.required))
            return automatic_match;

        if (answer == "s" && !role.required) {
            output << "           \033[2mskipped " << role.name << "\033[0m\n";
            return std::nullopt;
        }

        const bool digits =
            !answer.empty() && std::all_of(answer.begin(), answer.end(),
                                           [](unsigned char c) { return std::isdigit(c); });

        if (digits) {
            const long index = std::strtol(answer.c_str(), nullptr, 10);

            if (index >= 1 && static_cast<std::size_t>(index) <= devices.size())
                return devices[static_cast<std::size_t>(index - 1)];
        }

        output << "    \033[0;31menter 1-" << devices.size()
               << (role.required ? "" : ", or s to skip") << ", or Enter for auto\033[0m\n";
    }
}

int configure_command(int argc, char** argv) {
    bool automatic_only = false;

    for (int i = 1; i < argc; ++i) {
        const std::string arg(argv[i]);

        if (arg == "--auto")
            automatic_only = true;
        else if (arg == "--help" || arg == "-h") {
            usage_configure();

            return 0;
        } else {
            throw std::invalid_argument("unknown configure option: " + arg);
        }
    }

    NativeLock lock;
    std::cout << "\033[0;34m== katwalk-linux device setup ==\033[0m\n";
    const auto devices = scan_devices();

    if (devices.empty()) {
        std::cerr
            << "\033[0;31mNo KATVR (c4f4) HID devices found.\033[0m\n"
               "Is the base powered on and the USB hub authorized? Check with: lsusb | grep c4f4\n";

        return 1;
    }

    std::cout << "\nFound " << devices.size() << " KATVR device(s):\n";

    for (std::size_t i = 0; i < devices.size(); ++i) {
        const auto& device = devices[i];
        std::cout << "  " << (i + 1) << ") " << device_text(device);

        if (!device.role.empty())
            std::cout << " \033[2m[" << device.role << "]\033[0m";
        else
            std::cout << " \033[1;33m[unrecognised]\033[0m";

        std::cout << '\n';
    }

    constexpr std::array<DeviceRole, 3> roles{
        {{"receiver", true}, {"seat", false}, {"armband", false}}};
    const Json no_pins = Json::object();
    std::map<std::string, std::optional<HidDevice>> automatic;

    for (const auto& role : roles)
        automatic.emplace(role.name, resolve_device(role.name, devices, no_pins));

    const bool non_interactive = automatic_only || !::isatty(STDIN_FILENO);
    std::map<std::string, HidDevice> chosen;

    if (non_interactive) {
        for (const auto& role : roles) {
            const auto& match = automatic.at(role.name);

            if (match)
                chosen.emplace(role.name, *match);
        }

        if (chosen.find("receiver") == chosen.end()) {
            std::cerr << "\033[0;31mCould not auto-detect a receiver; run interactively to pick "
                         "one.\033[0m\n";

            return 1;
        }

        std::cout << "\n\033[2m(non-interactive: accepting auto-detection)\033[0m\n";
    } else {
        std::cout
            << "\n\033[0;34mAssign roles\033[0m (Enter = accept auto; a number picks another; "
               "'s' skips an optional one):\n";

        for (const auto& role : roles) {
            const auto selected =
                prompt_for_device(role, devices, automatic.at(role.name), std::cin, std::cout);

            if (selected)
                chosen[role.name] = *selected;
        }
    }

    if (chosen.find("receiver") == chosen.end()) {
        std::cerr << "\033[0;31mA receiver is required. Nothing saved.\033[0m\n";

        return 1;
    }

    if (has_duplicate_role_assignments(chosen))
        throw std::runtime_error(
            "The same physical HID device was assigned to multiple roles. Nothing saved.");

    Json config = Json::object();

    for (const auto& [role, device] : chosen) {
        config[role] = {{"serial", device.serial}, {"pid", device.pid}, {"name", device.name}};
    }

    const fs::path path = config_dir() / "device.json";
    write_json(path, config);
    std::cout << "\n\033[0;32m✓ Saved\033[0m to " << path.string() << '\n';

    for (const auto& [role, device] : chosen)
        std::cout << "    " << std::left << std::setw(9) << role << " -> " << device.name
                  << " (serial " << device.serial << ")\n";

    std::cout << "\nStart it with: \033[0;34m./run\033[0m\n";

    return 0;
}

int sleep_command(int argc, char** argv) {
    double hold = 12.0;

    if (argc > 1) {
        if (std::string(argv[1]) == "--help" || std::string(argv[1]) == "-h") {
            std::cout
                << "Usage: katwalk-tools sleep [hold_seconds]\n"
                   "Detach KATVR USB interface 0, SET_IDLE where possible, hold, then close.\n";

            return 0;
        }

        if (argc != 2)
            throw std::invalid_argument("sleep accepts at most one hold_seconds argument");

        hold = parse_seconds(argv[1], "hold_seconds");
    }
    NativeLock lock;

    return sleep_devices(hold);
}

struct OpenedHid {
    HidDevice device;
    Fd fd;
    std::uint64_t count = 0;
};

std::uint16_t parse_hid_product(const std::string& pid) {
    if (pid.size() != 4 ||
        !std::all_of(pid.begin(), pid.end(), [](unsigned char c) { return std::isxdigit(c); }))
        throw std::runtime_error("Invalid scanned HID product ID: " + pid);

    char* end = nullptr;
    errno = 0;
    const unsigned long value = std::strtoul(pid.c_str(), &end, 16);

    if (errno || end == pid.c_str() || *end != '\0' || value > 0xffff)
        throw std::runtime_error("Invalid scanned HID product ID: " + pid);

    return static_cast<std::uint16_t>(value);
}

bool hid_identity_matches(const HidDevice& expected, dev_t path_device, dev_t fd_device,
                          std::uint16_t vendor, std::uint16_t product, const std::string& name,
                          const std::optional<std::string>& serial) {
    const bool serial_matches = expected.serial.empty() ? (!serial || serial->empty())
                                                        : (serial && *serial == expected.serial);

    return path_device == fd_device && vendor == katvr_vendor_id &&
           product == parse_hid_product(expected.pid) && name == expected.name && serial_matches;
}

void verify_opened_hid_fd(int fd, const HidDevice& expected) {
    struct stat path_stat{}, fd_stat{};

    if (::lstat(expected.path.c_str(), &path_stat) < 0)
        throw std::system_error(errno, std::generic_category(),
                                "stat scanned HID path " + expected.path);

    if (::fstat(fd, &fd_stat) < 0)
        throw std::system_error(errno, std::generic_category(), "fstat opened HID descriptor");

    if (!S_ISCHR(path_stat.st_mode) || !S_ISCHR(fd_stat.st_mode) ||
        path_stat.st_rdev != fd_stat.st_rdev)
        throw std::runtime_error("Opened HID descriptor no longer identifies " + expected.path);

    hidraw_devinfo info{};

    if (::ioctl(fd, HIDIOCGRAWINFO, &info) < 0)
        throw std::system_error(errno, std::generic_category(), "query opened HID vendor/product");

    std::array<char, 256> raw_name{};

    if (::ioctl(fd, HIDIOCGRAWNAME(raw_name.size()), raw_name.data()) < 0)
        throw std::system_error(errno, std::generic_category(), "query opened HID name");

    std::array<char, 256> raw_serial{};
    std::optional<std::string> serial;

    if (::ioctl(fd, HIDIOCGRAWUNIQ(raw_serial.size()), raw_serial.data()) >= 0) {
        serial = std::string(raw_serial.data(), ::strnlen(raw_serial.data(), raw_serial.size()));
    } else if (!expected.serial.empty()) {
        throw std::system_error(errno, std::generic_category(), "query opened HID serial");
    }

    const std::string name(raw_name.data(), ::strnlen(raw_name.data(), raw_name.size()));

    if (!hid_identity_matches(expected, path_stat.st_rdev, fd_stat.st_rdev,
                              static_cast<std::uint16_t>(info.vendor),
                              static_cast<std::uint16_t>(info.product), name, serial))
        throw std::runtime_error("Opened HID descriptor identity does not match scanned device " +
                                 expected.path + " (vendor/product/name/serial mismatch)");
}

std::vector<OpenedHid> open_hid_devices() {
    const auto devices = scan_devices();

    if (devices.empty())
        throw std::runtime_error("No KATVR HID device found.");

    std::vector<OpenedHid> handles;
    handles.reserve(devices.size());

    for (const auto& device : devices) {
        Fd fd(::open(device.path.c_str(), O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW));

        if (!fd)
            throw std::runtime_error(errno_text(device.path));

        verify_opened_hid_fd(fd.get(), device);
        std::cout << "Source: " << device.name << " (" << device.path << ", PID " << device.pid
                  << ")\n"
                  << std::flush;
        handles.push_back({device, std::move(fd), 0});
    }

    return handles;
}

std::optional<Bytes> read_report(int fd, const HidDevice& device) {
    std::array<std::uint8_t, 4096> buffer{};

    for (;;) {
        const auto count = ::read(fd, buffer.data(), buffer.size());

        if (count < 0 && errno == EINTR && !interrupted)
            continue;

        if (count < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))
            return std::nullopt;

        if (count < 0 && errno == EINTR && interrupted)
            return std::nullopt;

        if (count < 0)
            throw std::runtime_error(errno_text(device.path));

        if (count == 0)
            throw std::runtime_error(device.path + " disconnected");

        return Bytes(buffer.begin(), buffer.begin() + count);
    }
}

int poll_timeout_ms(Clock::time_point deadline, int maximum) {
    const auto remaining =
        std::chrono::duration_cast<std::chrono::milliseconds>(deadline - Clock::now()).count();

    return static_cast<int>(std::clamp<long long>(remaining, 0, maximum));
}

std::vector<pollfd> capture_pollers(const std::vector<OpenedHid>& handles, bool include_stdin) {
    std::vector<pollfd> pollers;
    pollers.reserve(handles.size() + (include_stdin ? 1 : 0));

    for (const auto& handle : handles)
        pollers.push_back({handle.fd.get(), POLLIN, 0});

    if (include_stdin)
        pollers.push_back({STDIN_FILENO, POLLIN, 0});

    return pollers;
}

void probe_devices() {
    install_interrupt_handlers();
    auto handles = open_hid_devices();
    std::cout << "Probing KATVR reports for 3 seconds…\n" << std::flush;
    const auto deadline = Clock::now() + std::chrono::seconds(3);

    while (Clock::now() < deadline && !interrupted) {
        auto pollers = capture_pollers(handles, false);

        const int ready = ::poll(pollers.data(), pollers.size(),
                                 poll_timeout_ms(deadline, capture_poll_timeout_ms));

        if (ready < 0 && errno == EINTR)
            continue;

        if (ready < 0)
            throw std::runtime_error(errno_text("poll HID devices"));

        for (std::size_t i = 0; i < pollers.size(); ++i) {
            if (pollers[i].revents & (POLLIN | POLLHUP | POLLERR)) {
                if (read_report(handles[i].fd.get(), handles[i].device))
                    ++handles[i].count;
            }
        }
    }

    if (interrupted)
        throw std::runtime_error("probe interrupted");

    bool receiver_data = false;

    for (const auto& handle : handles) {
        std::cout << handle.device.path << ": " << handle.count << " reports in 3 seconds\n";

        if (handle.device.role == "receiver" && handle.count)
            receiver_data = true;
    }

    if (!receiver_data)
        throw std::runtime_error("No live receiver data. Leave KatWalk open and wake the sensors.");
}

std::string timestamp_now() {
    const auto now = std::chrono::system_clock::now();
    const auto micros =
        std::chrono::duration_cast<std::chrono::microseconds>(now.time_since_epoch()).count() %
        1000000;
    const std::time_t seconds = std::chrono::system_clock::to_time_t(now);
    std::tm local{};
    localtime_r(&seconds, &local);
    std::ostringstream out;
    out << std::put_time(&local, "%Y%m%d-%H%M%S") << '-' << std::setw(6) << std::setfill('0')
        << micros;
    return out.str();
}

void write_csv_row(FILE* file, const std::vector<std::string>& cells) {
    std::string line;

    for (std::size_t i = 0; i < cells.size(); ++i) {
        if (i)
            line.push_back(',');

        line += harness_capture::csv_cell(cells[i]);
    }

    line.push_back('\n');

    if (std::fwrite(line.data(), 1, line.size(), file) != line.size())
        throw std::runtime_error(errno_text("write capture CSV"));
}

void flush_capture(FILE* file) {
    if (std::fflush(file) != 0)
        throw std::runtime_error(errno_text("flush capture CSV"));

    if (::fsync(::fileno(file)) < 0)
        throw std::runtime_error(errno_text("sync capture CSV"));
}

struct CaptureFile {
    safety::UniqueFile file;
    std::string path;
};

CaptureFile create_capture_csv(const fs::path& folder, const std::string& purpose) {
    fs::create_directories(folder);
    const std::string pattern = (folder / (purpose + "-" + timestamp_now() + "-XXXXXX")).string();
    std::vector<char> temp(pattern.begin(), pattern.end());
    temp.push_back('\0');
    Fd raw_fd(::mkstemp(temp.data()));

    if (!raw_fd)
        throw std::runtime_error(errno_text("create capture CSV"));

    const std::string temporary_path(temp.data());
    std::string output_path = temporary_path + ".csv";
    FILE* raw_file = ::fdopen(raw_fd.get(), "w");

    if (!raw_file) {
        ::unlink(temporary_path.c_str());

        throw std::runtime_error(errno_text("open capture CSV stream"));
    }
    (void)raw_fd.release();
    safety::UniqueFile file(raw_file);

    if (::link(temporary_path.c_str(), output_path.c_str()) < 0) {
        const int saved_errno = errno;
        ::unlink(temporary_path.c_str());
        errno = saved_errno;

        throw std::runtime_error(
            errno_text("publish capture CSV without replacing an existing file"));
    }
    (void)::unlink(temporary_path.c_str());
    write_csv_row(file.get(), {"sequence", "elapsed_ns", "wall_time_ns", "device_path", "vendor_id",
                               "product_id", "role", "device_name", "serial", "length", "raw_hex"});
    flush_capture(file.get());

    return {std::move(file), std::move(output_path)};
}

void record_capture_report(FILE* file, OpenedHid& handle, const Bytes& packet,
                           Clock::time_point start, std::uint64_t& sequence) {
    const auto now = Clock::now();
    const auto elapsed = std::chrono::duration_cast<std::chrono::nanoseconds>(now - start).count();
    const auto wall = std::chrono::duration_cast<std::chrono::nanoseconds>(
                          std::chrono::system_clock::now().time_since_epoch())
                          .count();
    ++sequence;
    ++handle.count;
    const auto& device = handle.device;
    write_csv_row(file, {std::to_string(sequence), std::to_string(elapsed), std::to_string(wall),
                         device.path, "C4F4", device.pid, device.role, device.name, device.serial,
                         std::to_string(packet.size()), harness_capture::raw_hex(packet)});
}

void record_capture_reports(FILE* file, std::vector<OpenedHid>& handles, Clock::time_point start,
                            std::uint64_t& sequence) {
    auto last_print = start;
    bool stop = false;

    while (!stop && !interrupted) {
        auto pollers = capture_pollers(handles, true);
        const int ready = ::poll(pollers.data(), pollers.size(), capture_poll_timeout_ms);

        if (ready < 0 && errno == EINTR)
            continue;

        if (ready < 0)
            throw std::runtime_error(errno_text("poll capture inputs"));

        for (std::size_t i = 0; i < handles.size(); ++i) {
            if (!(pollers[i].revents & (POLLIN | POLLHUP | POLLERR)))
                continue;

            auto& handle = handles[i];
            auto packet = read_report(handle.fd.get(), handle.device);

            if (packet)
                record_capture_report(file, handle, *packet, start, sequence);
        }

        if (pollers.back().revents & (POLLIN | POLLHUP)) {
            std::string stop_line;
            std::getline(std::cin, stop_line);
            stop = true;
        }

        const auto now = Clock::now();

        if (now - last_print >= std::chrono::seconds(1)) {
            flush_capture(file);
            const double elapsed = std::chrono::duration<double>(now - start).count();
            std::cout << '\r' << std::fixed << std::setprecision(1) << elapsed << "s | " << sequence
                      << " reports" << std::flush;
            last_print = now;
        }
    }
}

std::string finalize_capture_file(safety::UniqueFile& file) {
    std::string failure;

    try {
        flush_capture(file.get());
    } catch (const std::exception& error) {
        failure = error.what();
    }

    if (file.close() != 0) {
        const auto close_error = errno_text("close capture CSV");
        if (!failure.empty())
            failure += "; ";

        failure += close_error;
    }

    return failure;
}

void require_complete_capture(const std::exception_ptr& capture_failure,
                              const std::string& finalization_failure, std::uint64_t sequence) {
    if (!finalization_failure.empty()) {
        if (capture_failure) {
            try {
                std::rethrow_exception(capture_failure);
            } catch (const std::exception& error) {
                throw std::runtime_error(
                    std::string(error.what()) +
                    "; capture finalization also failed: " + finalization_failure);
            } catch (...) {
                throw std::runtime_error("capture failed; finalization also failed: " +
                                         finalization_failure);
            }
        }

        throw std::runtime_error("capture finalization failed: " + finalization_failure);
    }

    if (capture_failure)
        std::rethrow_exception(capture_failure);

    if (!sequence)
        throw std::runtime_error("Recording contained no reports.");
}

void capture_devices(const fs::path& folder, const std::string& purpose) {
    probe_devices();
    std::cout << "\nKeep the KatWalk app running. This recorder only reads; it sends no device "
                 "commands.\n";

    if (purpose == "recenter") {
        std::cout << "Keep shoes still. Hold a fixed facing direction for 3 seconds, then press "
                     "the physical "
                     "direction calibration button once. Wait 3 seconds. Turn to another "
                     "direction, hold still, "
                     "press again. Repeat once, then stop.\n";
    } else {
        std::cout << "Keep rotation fixed and shoes still. Move the harness slowly up/down; hold "
                     "at bottom, "
                     "middle and top for several seconds each. Repeat as desired.\n";
    }

    std::cout << "Press ENTER to START recording: " << std::flush;
    std::string answer;

    if (!std::getline(std::cin, answer))
        throw std::runtime_error("no start confirmation received");

    if (interrupted)
        throw std::runtime_error("capture interrupted before recording started");

    // Fresh descriptors after the start key prevent queued pre-start reports
    // from entering the physical-test capture.
    auto handles = open_hid_devices();
    auto [file, output_path] = create_capture_csv(folder, purpose);

    std::cout << "RECORDING NOW: " << output_path << '\n'
              << "Press ENTER again (or Ctrl+C) to STOP. No time limit.\n"
              << std::flush;
    const auto start = Clock::now();
    std::uint64_t sequence = 0;
    std::exception_ptr capture_failure;

    try {
        record_capture_reports(file.get(), handles, start, sequence);
    } catch (...) {
        capture_failure = std::current_exception();
    }

    const auto finalization_failure = finalize_capture_file(file);

    const bool complete = !capture_failure && finalization_failure.empty() && sequence != 0;
    std::cout << (complete ? "\nSaved raw data: " : "\nIncomplete raw data: ") << output_path
              << '\n';

    for (const auto& handle : handles)
        std::cout << handle.device.path << ": " << handle.count << " reports\n";

    std::cout << "Total: " << sequence << " reports\n" << std::flush;

    require_complete_capture(capture_failure, finalization_failure, sequence);
}

void usage_capture() {
    std::cout
        << "Usage: katwalk-tools harness-capture [--purpose harness|recenter] [--probe] "
           "[--output-dir PATH]\n"
           "Capture raw KATVR HID reports. Opens hidraw read-only and sends no device commands.\n";
}

struct CaptureOptions {
    std::string purpose = "harness";
    fs::path output;
    bool probe_only = false;
};

std::optional<CaptureOptions> parse_capture_options(int argc, char** argv) {
    CaptureOptions options;
    std::optional<fs::path> custom_output;

    for (int i = 1; i < argc; ++i) {
        const std::string arg(argv[i]);

        if (arg == "--help" || arg == "-h") {
            return std::nullopt;
        } else if (arg == "--probe") {
            options.probe_only = true;
        } else if (arg == "--purpose" && i + 1 < argc) {
            options.purpose = argv[++i];

            if (options.purpose != "harness" && options.purpose != "recenter")
                throw std::invalid_argument("--purpose must be harness or recenter");
        } else if (arg == "--output-dir" && i + 1 < argc) {
            custom_output = fs::path(argv[++i]);
        } else {
            throw std::invalid_argument("unknown or incomplete harness-capture option: " + arg);
        }
    }

    options.output = custom_output.value_or(fs::path("captures") / options.purpose);
    return options;
}

int harness_capture_command(int argc, char** argv) {
    const auto options = parse_capture_options(argc, argv);

    if (!options) {
        usage_capture();
        return 0;
    }

    if (options->probe_only) {
        probe_devices();

        return 0;
    }

    capture_devices(options->output, options->purpose);

    return 0;
}

std::optional<HidDevice> resolve_vibration_receiver(const std::vector<HidDevice>& devices,
                                                    const Json& config) {
    return resolve_device("receiver", devices, config);
}

HidDevice vibration_receiver() {
    const auto devices = scan_devices();
    const Json config = read_json(config_dir() / "device.json");
    const auto found = resolve_vibration_receiver(devices, config);

    if (!found || found->role != "receiver")
        throw std::runtime_error("No identified KATVR receiver. Check USB connection.");

    if (found->pid != "3F12" && found->pid != "2F37")
        throw std::runtime_error("Receiver PID " + found->pid + " is not covered by this test.");

    return *found;
}

void send_command(int fd, const Bytes& command) {
    const auto packet = vibration_protocol::report(command);

    try {
        safety::write_frame_once(fd, std::as_bytes(std::span(packet)));
    } catch (const std::system_error& error) {
        throw std::system_error(error.code(),
                                "write HID output report; command delivery unconfirmed");
    }
}

void wait_interruptible(std::chrono::duration<double> duration) {
    constexpr auto interrupt_check_interval = std::chrono::milliseconds(50);
    const auto deadline = Clock::now() + std::chrono::duration_cast<Clock::duration>(duration);

    while (Clock::now() < deadline) {
        if (interrupted)
            throw std::runtime_error("interrupted");

        const auto remaining = deadline - Clock::now();
        std::this_thread::sleep_for(std::min(
            remaining, std::chrono::duration_cast<Clock::duration>(interrupt_check_interval)));
    }

    if (interrupted)
        throw std::runtime_error("interrupted");
}

void initialize_receiver(int fd) {
    constexpr auto init_command_interval = std::chrono::milliseconds(50);
    constexpr auto receiver_settle_time = std::chrono::milliseconds(3500);
    constexpr auto stream_start_timeout = std::chrono::seconds(6);
    constexpr auto stream_poll_interval = std::chrono::seconds(1);
    constexpr int stream_read_timeout_ms = 100;

    for (const auto& command : vibration_protocol::init_commands()) {
        send_command(fd, command);
        wait_interruptible(init_command_interval);
    }

    wait_interruptible(receiver_settle_time);
    send_command(fd, vibration_protocol::poll_command());
    const auto deadline = Clock::now() + stream_start_timeout;
    auto next_poll = Clock::now() + stream_poll_interval;
    std::array<std::uint8_t, 64> buffer{};

    while (Clock::now() < deadline) {
        if (interrupted)
            throw std::runtime_error("interrupted");

        const auto now = Clock::now();

        if (now >= next_poll) {
            send_command(fd, vibration_protocol::poll_command());
            next_poll = now + stream_poll_interval;
        }
        pollfd descriptor{fd, POLLIN, 0};
        const int ready = ::poll(&descriptor, 1, poll_timeout_ms(deadline, stream_read_timeout_ms));

        if (ready < 0 && errno == EINTR)
            continue;

        if (ready < 0)
            throw std::runtime_error(errno_text("poll receiver initialization"));

        if (!ready)
            continue;

        if (descriptor.revents & (POLLERR | POLLHUP | POLLNVAL))
            throw std::runtime_error("Receiver disconnected during initialization");

        if (!(descriptor.revents & POLLIN))
            continue;

        const auto count = ::read(fd, buffer.data(), buffer.size());

        if (count < 0 && (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR))
            continue;

        if (count < 0)
            throw std::runtime_error(errno_text("read receiver initialization"));

        if (count == 0)
            throw std::runtime_error("Receiver disconnected during initialization");

        Bytes raw(buffer.begin(), buffer.begin() + count);

        if (vibration_protocol::is_stream_report(raw))
            return;
    }

    throw std::runtime_error("No streaming receiver reports. Wake the sensors and try again.");
}

void pulse(int fd, double duration, int level) {
    vibration_protocol::pulse(
        [fd](const Bytes& command) { send_command(fd, command); },
        [](double seconds) { wait_interruptible(std::chrono::duration<double>(seconds)); },
        duration, level);
}

template <class Send, class Wait> void shutdown_receiver_with(Send&& send, Wait&& wait) {
    constexpr auto sleep_to_stop_interval = std::chrono::milliseconds(100);
    // Keep the connection open during the idle window observed in Gateway shutdown captures.
    constexpr auto shutdown_quiet_hold = std::chrono::milliseconds(5000);

    struct ShutdownStep {
        const char* name;
        const Bytes* command;
        std::chrono::milliseconds delay_after;
    };

    std::vector<std::string> failures;
    const std::array<ShutdownStep, 3> steps{
        {{"motor off", &vibration_protocol::motor_off_command(), {}},
         {"sleep", &vibration_protocol::sleep_command(), sleep_to_stop_interval},
         {"stop stream", &vibration_protocol::stop_stream_command(), {}}}};

    for (const auto& [name, command, delay_after] : steps) {
        try {
            send(*command);
        } catch (const std::exception& error) {
            failures.push_back(std::string(name) + ": " + error.what());
        }

        if (delay_after.count() != 0)
            wait(delay_after);
    }

    wait(shutdown_quiet_hold);

    if (!failures.empty()) {
        std::ostringstream message;
        message << "Shutdown write(s) failed; motor stop not confirmed: ";

        for (std::size_t i = 0; i < failures.size(); ++i) {
            if (i)
                message << "; ";

            message << failures[i];
        }

        throw std::runtime_error(message.str());
    }
}

void shutdown_receiver(int fd) {
    shutdown_receiver_with([fd](const Bytes& command) { send_command(fd, command); },
                           [](auto duration) { std::this_thread::sleep_for(duration); });
}

std::string spaced_hex(const vibration_protocol::OutputReport& packet) {
    std::ostringstream out;
    out << std::hex << std::setfill('0');

    for (std::size_t i = 0; i < packet.size(); ++i) {
        if (i)
            out << ' ';

        out << std::setw(2) << static_cast<unsigned>(packet[i]);
    }

    return out.str();
}

std::string parse_enable_state(const std::string& value);
[[noreturn]] void reject_enable_toggle_option();

void check_protocol(int& passed, bool condition, const char* label) {
    if (!condition)
        throw std::runtime_error(std::string("protocol self-test failed: ") + label);

    ++passed;
}

template <class Parser>
auto parse_test_arguments(Parser parser, std::vector<std::string> arguments) {
    std::vector<char*> argv;
    argv.reserve(arguments.size());
    for (auto& argument : arguments)
        argv.push_back(argument.data());
    return parser(static_cast<int>(argv.size()), argv.data());
}

void test_capture_options(int& passed) {
    const auto parse = [](std::vector<std::string> arguments) {
        return parse_test_arguments(parse_capture_options, std::move(arguments));
    };
    const auto defaults = parse({"harness-capture"});
    check_protocol(passed,
                   defaults && defaults->purpose == "harness" &&
                       defaults->output == "captures/harness" && !defaults->probe_only,
                   "capture CLI uses harness defaults");
    const auto recenter = parse({"harness-capture", "--purpose", "recenter"});
    check_protocol(passed, recenter && recenter->output == "captures/recenter",
                   "capture CLI derives the recenter output directory");
    const auto custom =
        parse({"harness-capture", "--output-dir", "custom", "--purpose", "recenter"});
    check_protocol(passed, custom && custom->output == "custom" && custom->purpose == "recenter",
                   "explicit capture directory survives a later purpose option");
    const auto probe = parse({"harness-capture", "--probe", "--output-dir", ""});
    check_protocol(
        passed, probe && probe->probe_only && probe->output.empty(),
        "probe flag and explicitly empty output directory remain distinct from defaults");
    check_protocol(passed, !parse({"harness-capture", "--help", "--invalid"}),
                   "capture help short-circuits later options");
    const std::vector<std::vector<std::string>> invalid{{"harness-capture", "--purpose", "unknown"},
                                                        {"harness-capture", "--purpose"},
                                                        {"harness-capture", "--output-dir"},
                                                        {"harness-capture", "--invalid", "--help"}};
    for (const auto& arguments : invalid) {
        bool rejected = false;
        try {
            (void)parse(arguments);
        } catch (const std::invalid_argument&) {
            rejected = true;
        }
        check_protocol(passed, rejected, "capture CLI rejects invalid or incomplete options");
    }
    std::uint64_t state = 0x9e3779b97f4a7c15ULL;
    auto next = [&]() {
        state = state * 6364136223846793005ULL + 1442695040888963407ULL;
        return state >> 33;
    };
    const std::vector<std::string> tokens{"--probe", "--purpose", "harness", "recenter",
                                           "--output-dir", "dir", "--help", "--invalid", "junk",
                                           ""};
    bool fuzz_ok = true;
    for (int iteration = 0; iteration < 1000 && fuzz_ok; ++iteration) {
        std::vector<std::string> arguments{"harness-capture"};
        const int count = static_cast<int>(next() % 6);
        for (int i = 0; i < count; ++i)
            arguments.push_back(tokens[next() % tokens.size()]);
        try {
            const auto parsed = parse(arguments);
            if (parsed && parsed->purpose != "harness" && parsed->purpose != "recenter")
                fuzz_ok = false;
        } catch (const std::invalid_argument&) {
        } catch (...) {
            fuzz_ok = false;
        }
        std::string enable = tokens[next() % tokens.size()];
        bool accepted = false;
        try {
            (void)parse_enable_state(enable);
            accepted = true;
        } catch (const std::invalid_argument&) {
        } catch (...) {
            fuzz_ok = false;
        }
        if (accepted && enable != "preserve")
            fuzz_ok = false;
    }
    check_protocol(passed, fuzz_ok, "capture and enable-state option parsers survive random input");
}

void test_report_encoding(int& passed) {
    const auto one = vibration_protocol::report(vibration_protocol::level_one_command());
    const std::array<std::uint8_t, 11> expected{
        {0x00, 0x1f, 0x55, 0xaa, 0x00, 0x00, 0xa1, 0x00, 0x02, 0x00, 0xa6}};
    check_protocol(passed, std::equal(expected.begin(), expected.end(), one.begin()),
                   "level-one report prefix");
    check_protocol(passed,
                   std::all_of(one.begin() + expected.size(), one.end(),
                               [](std::uint8_t byte) { return byte == 0; }),
                   "output report zero padding");
    const auto five = vibration_protocol::report(vibration_protocol::level_five_command());
    constexpr std::size_t intensity_high_offset = 9; // includes the leading HID report ID
    constexpr std::size_t intensity_low_offset = 10;
    check_protocol(passed,
                   five[intensity_high_offset] == 0x03 && five[intensity_low_offset] == 0x41,
                   "level-five command bytes");

    bool oversized_rejected = false;

    try {
        (void)vibration_protocol::report(Bytes(33, 0));
    } catch (const std::invalid_argument&) {
        oversized_rejected = true;
    }

    check_protocol(passed, oversized_rejected, "reject oversized HID payload");
}

void test_stream_reports(int& passed) {
    // Keep the captured layout independent of the parser being tested.
    constexpr std::size_t frame_size = 32;
    constexpr std::size_t header_size = 3;
    constexpr std::size_t first_reserved_offset = 3;
    constexpr std::size_t second_reserved_offset = 4;
    constexpr std::size_t type_offset = 5;
    constexpr std::size_t subtype_offset = 6;

    auto stream_frame = [](std::uint8_t type, std::uint8_t subtype) {
        Bytes frame(frame_size, 0);
        std::copy_n(vibration_protocol::header.begin(), header_size, frame.begin());
        frame[type_offset] = type;
        frame[subtype_offset] = subtype;

        return frame;
    };
    check_protocol(passed, vibration_protocol::is_stream_report(stream_frame(0x30, 0x00)),
                   "accept receiver stream marker 0x30");
    check_protocol(passed, vibration_protocol::is_stream_report(stream_frame(0x32, 0x02)),
                   "accept receiver stream marker 0x32");
    check_protocol(passed, !vibration_protocol::is_stream_report(stream_frame(0x31, 0x00)),
                   "reject unrelated receiver marker");
    check_protocol(passed, !vibration_protocol::is_stream_report(stream_frame(0x30, 0x03)),
                   "reject undocumented receiver subtype");
    auto shifted_stream = stream_frame(0x30, 0x00);
    std::rotate(shifted_stream.begin(), shifted_stream.begin() + 1, shifted_stream.end());
    check_protocol(passed, !vibration_protocol::is_stream_report(shifted_stream),
                   "reject embedded/shifted receiver header");
    auto reserved_stream = stream_frame(0x30, 0x00);
    reserved_stream[first_reserved_offset] = 0x05;
    check_protocol(passed, !vibration_protocol::is_stream_report(reserved_stream),
                   "reject nonzero receiver reserved field");
    reserved_stream = stream_frame(0x32, 0x01);
    reserved_stream[second_reserved_offset] = 0x01;
    check_protocol(passed, !vibration_protocol::is_stream_report(reserved_stream),
                   "reject nonzero second receiver reserved field");
    auto truncated_stream = stream_frame(0x30, 0x00);
    truncated_stream.pop_back();
    check_protocol(passed, !vibration_protocol::is_stream_report(truncated_stream),
                   "reject truncated receiver frame");
    auto oversized_stream = stream_frame(0x30, 0x00);
    oversized_stream.push_back(0);
    check_protocol(passed, !vibration_protocol::is_stream_report(oversized_stream),
                   "reject oversized receiver frame");
}

void test_enable_options(int& passed) {
    check_protocol(passed, parse_enable_state("preserve") == "preserve",
                   "preserve enable state without sending toggle");
    bool unsafe_enable_state_rejected = false;

    try {
        (void)parse_enable_state("enabled");
    } catch (const std::invalid_argument&) {
        unsafe_enable_state_rejected = true;
    }

    check_protocol(passed, unsafe_enable_state_rejected,
                   "reject enable-state request without absolute protocol command/readback");
    bool unsafe_disable_state_rejected = false;

    try {
        (void)parse_enable_state("disabled");
    } catch (const std::invalid_argument&) {
        unsafe_disable_state_rejected = true;
    }

    check_protocol(passed, unsafe_disable_state_rejected,
                   "reject disable-state request without absolute protocol command/readback");
    bool legacy_toggle_rejected = false;

    try {
        reject_enable_toggle_option();
    } catch (const std::invalid_argument&) {
        legacy_toggle_rejected = true;
    }

    check_protocol(passed, legacy_toggle_rejected, "reject the former --enable toggle option");
}

void test_receiver_identity(int& passed) {
    const HidDevice expected_hid{"/dev/hidraw0", "3F12", "KATVR receiver", "SERIAL-123",
                                 "receiver"};
    const HidDevice alternate_hid{"/dev/hidraw2", "2F37", "KATVR receiver variant", "SERIAL-456",
                                  "receiver"};
    const std::vector<HidDevice> receiver_candidates{expected_hid, alternate_hid};
    const auto unpinned_receiver = resolve_vibration_receiver(receiver_candidates, Json::object());
    check_protocol(passed, unpinned_receiver && unpinned_receiver->serial == expected_hid.serial,
                   "unconfigured receiver uses normal role resolution");
    const Json missing_pin{{"receiver", {{"serial", "SERIAL-MISSING"}}}};
    check_protocol(passed, !resolve_vibration_receiver(receiver_candidates, missing_pin),
                   "missing pinned receiver serial does not fall back to another receiver");
    const Json exact_pin{{"receiver", {{"serial", alternate_hid.serial}}}};
    const auto pinned_receiver = resolve_vibration_receiver(receiver_candidates, exact_pin);
    check_protocol(passed, pinned_receiver && pinned_receiver->serial == alternate_hid.serial,
                   "present pinned receiver serial selects that exact device");
    check_protocol(passed,
                   hid_identity_matches(expected_hid, 17, 17, 0xc4f4, 0x3f12, expected_hid.name,
                                        expected_hid.serial),
                   "accept exact opened HID identity");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 18, 0xc4f4, 0x3f12, expected_hid.name,
                                         expected_hid.serial),
                   "reject changed HID device node after open");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 17, 0x1234, 0x3f12, expected_hid.name,
                                         expected_hid.serial),
                   "reject opened HID vendor mismatch");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 17, 0xc4f4, 0x1234, expected_hid.name,
                                         expected_hid.serial),
                   "reject opened HID product mismatch");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 17, 0xc4f4, 0x3f12, "different HID name",
                                         expected_hid.serial),
                   "reject opened HID name mismatch");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 17, 0xc4f4, 0x3f12, expected_hid.name,
                                         std::string("different serial")),
                   "reject opened HID serial mismatch");
    check_protocol(passed,
                   !hid_identity_matches(expected_hid, 17, 17, 0xc4f4, 0x3f12, expected_hid.name,
                                         std::nullopt),
                   "reject missing opened HID serial when scan found one");

    std::map<std::string, HidDevice> duplicate_roles{
        {"receiver", expected_hid},
        {"seat", HidDevice{"/dev/hidraw1", "BF12", "KATVR position", expected_hid.serial, "seat"}}};
    check_protocol(passed, has_duplicate_role_assignments(duplicate_roles),
                   "reject same physical serial assigned to multiple roles");
    duplicate_roles["seat"].serial = "SERIAL-456";
    check_protocol(passed, !has_duplicate_role_assignments(duplicate_roles),
                   "accept distinct physical devices assigned to different roles");
    duplicate_roles["seat"].path = expected_hid.path;
    duplicate_roles["seat"].serial.clear();
    check_protocol(passed, has_duplicate_role_assignments(duplicate_roles),
                   "reject the same HID node assigned to multiple roles without serials");
}

void test_device_prompt(int& passed) {
    const DeviceRole required{"receiver", true};
    const DeviceRole optional{"seat", false};
    const std::vector<HidDevice> devices{
        {"/dev/hidraw0", "3F12", "receiver", "SERIAL-1", "receiver"},
        {"/dev/hidraw1", "BF12", "seat", "SERIAL-2", "seat"}};
    const auto prompt = [&](const DeviceRole& role, const std::optional<HidDevice>& match,
                            const std::string& answers) {
        std::istringstream input(answers);
        std::ostringstream output;

        return prompt_for_device(role, devices, match, input, output);
    };

    const auto accepted = prompt(required, devices[0], "\n");
    check_protocol(passed, accepted && accepted->path == devices[0].path,
                   "Enter accepts the automatically detected receiver");
    const auto accepted_at_eof = prompt(required, devices[0], "");
    check_protocol(passed, accepted_at_eof && accepted_at_eof->path == devices[0].path,
                   "EOF accepts an available automatic receiver");
    check_protocol(passed, !prompt(optional, std::nullopt, "\n"),
                   "Enter skips an optional role without a match");
    check_protocol(passed, !prompt(optional, devices[1], "s\n"),
                   "explicit skip overrides an automatic optional match");
    const auto selected = prompt(required, std::nullopt, "\ns\n0\n2\n");
    check_protocol(passed, selected && selected->path == devices[1].path,
                   "required role retries invalid answers and accepts a valid device number");

    bool missing_required_rejected = false;
    try {
        (void)prompt(required, std::nullopt, "");
    } catch (const std::runtime_error&) {
        missing_required_rejected = true;
    }
    check_protocol(passed, missing_required_rejected, "EOF rejects a missing required device");
}

void test_capture_file(int& passed, const fs::path& temporary) {
    auto capture = create_capture_csv(temporary, "harness");
    OpenedHid handle{{"/dev/hidraw-test", "3F12", "receiver, test", "SERIAL", "receiver"}, Fd{}, 0};
    std::uint64_t sequence = 0;
    record_capture_report(capture.file.get(), handle, Bytes{0x00, 0xab, 0xff}, Clock::now(),
                          sequence);
    check_protocol(passed, sequence == 1 && handle.count == 1,
                   "capture counts each recorded report");
    check_protocol(passed, finalize_capture_file(capture.file).empty() && !capture.file,
                   "capture finalization flushes and closes the file");
    std::ifstream saved(capture.path);
    std::string header;
    std::string row;
    std::getline(saved, header);
    std::getline(saved, row);
    check_protocol(
        passed,
        header ==
            "sequence,elapsed_ns,wall_time_ns,device_path,vendor_id,product_id,role,device_name,serial,length,raw_hex",
        "capture preserves the CSV schema");
    check_protocol(
        passed,
        row.starts_with("1,") &&
            row.ends_with(
                ",/dev/hidraw-test,C4F4,3F12,receiver,\"receiver, test\",SERIAL,3,00abff"),
        "capture writes device metadata, escaped names and raw bytes");

    require_complete_capture({}, {}, sequence);
    const auto expect_failure = [&](const std::exception_ptr& recording_failure,
                                    const std::string& finalization_failure, std::uint64_t reports,
                                    const std::string& expected) {
        bool matched = false;
        try {
            require_complete_capture(recording_failure, finalization_failure, reports);
        } catch (const std::runtime_error& error) {
            matched = error.what() == expected;
        }
        check_protocol(passed, matched, "capture retains finalization and recording errors");
    };
    const auto read_error = std::make_exception_ptr(std::runtime_error("read failed"));
    expect_failure({}, {}, 0, "Recording contained no reports.");
    expect_failure(read_error, {}, 1, "read failed");
    expect_failure({}, "close failed", 1, "capture finalization failed: close failed");
    expect_failure(read_error, "close failed", 1,
                   "read failed; capture finalization also failed: close failed");
}

void test_device_ownership(int& passed) {
    char temporary_template[] = "/tmp/katwalk-tools-selftest-XXXXXX";
    char* temporary_name = ::mkdtemp(temporary_template);

    if (!temporary_name)
        throw std::system_error(errno, std::generic_category(), "mkdtemp tools self-test");

    const fs::path temporary(temporary_name);

    try {
        passed += usb::self_test(temporary);
        test_capture_file(passed, temporary);

        const fs::path lock_path = temporary / "config" / "ui.lock";
        bool lock_contention_rejected = false;
        {
            NativeLock first(lock_path);

            try {
                NativeLock second(lock_path);
            } catch (const std::runtime_error&) {
                lock_contention_rejected = true;
            }

            check_protocol(passed, lock_contention_rejected,
                           "configure shared ui.lock rejects an active owner");
        }
        {
            NativeLock after_release(lock_path);
            check_protocol(passed, true, "shared ui.lock can be acquired after owner releases it");
        }
    } catch (...) {
        fs::remove_all(temporary);

        throw;
    }
    fs::remove_all(temporary);
}

void test_vibration_pulse(int& passed) {
    std::vector<Bytes> sent;
    double waited = -1.0;
    vibration_protocol::pulse([&](const Bytes& command) { sent.push_back(command); },
                              [&](double seconds) { waited = seconds; }, 0.25, 1);
    check_protocol(passed,
                   sent == std::vector<Bytes>{vibration_protocol::level_one_command(),
                                              vibration_protocol::motor_off_command()},
                   "pulse sends activation then motor-off");
    check_protocol(passed, waited == 0.25, "pulse waits requested duration");

    sent.clear();
    bool invalid_level_rejected = false;

    try {
        vibration_protocol::pulse([&](const Bytes& command) { sent.push_back(command); },
                                  [&](double) { throw std::runtime_error("wait must not run"); },
                                  0.25, 6);
    } catch (const std::invalid_argument&) {
        invalid_level_rejected = true;
    }

    check_protocol(passed, invalid_level_rejected && sent.empty(),
                   "invalid level rejected before any command write");

    sent.clear();
    bool activation_failed = false;

    try {
        vibration_protocol::pulse(
            [&](const Bytes& command) {
                sent.push_back(command);

                if (sent.size() == 1)
                    throw std::runtime_error("injected activation failure");
            },
            [&](double) {}, 0.25, 5);
    } catch (const std::runtime_error&) {
        activation_failed = true;
    }

    check_protocol(passed,
                   activation_failed &&
                       sent == std::vector<Bytes>{vibration_protocol::level_five_command(),
                                                  vibration_protocol::motor_off_command()},
                   "activation failure still attempts motor-off");

    sent.clear();
    bool wait_failed = false;

    try {
        vibration_protocol::pulse(
            [&](const Bytes& command) { sent.push_back(command); },
            [&](double) { throw std::runtime_error("injected wait interruption"); }, 0.25, 1);
    } catch (const std::runtime_error&) {
        wait_failed = true;
    }

    check_protocol(passed,
                   wait_failed &&
                       sent == std::vector<Bytes>{vibration_protocol::level_one_command(),
                                                  vibration_protocol::motor_off_command()},
                   "interrupted pulse still attempts motor-off");
}

void test_shutdown_sequence(int& passed) {
    std::vector<Bytes> sent;

    // Exercise the shutdown-failure regression against the
    // command path; no device or real waits are used in this test.
    const std::vector<Bytes> shutdown_commands{vibration_protocol::motor_off_command(),
                                               vibration_protocol::sleep_command(),
                                               vibration_protocol::stop_stream_command()};

    const std::array<const Bytes*, 4> failure_cases{
        &vibration_protocol::motor_off_command(), &vibration_protocol::sleep_command(),
        &vibration_protocol::stop_stream_command(), nullptr};

    // Record the number of writes before each wait, as well as its duration.
    using WaitEvent = std::pair<std::size_t, std::chrono::milliseconds>;
    const std::vector<WaitEvent> expected_waits{{2, std::chrono::milliseconds(100)},
                                                {3, std::chrono::milliseconds(5000)}};

    for (const Bytes* failing_command : failure_cases) {
        sent.clear();
        std::vector<WaitEvent> waits;
        bool failed = false;

        try {
            shutdown_receiver_with(
                [&](const Bytes& command) {
                    sent.push_back(command);

                    if (failing_command && command == *failing_command)
                        throw std::runtime_error("injected shutdown write failure");
                },
                [&](auto duration) { waits.emplace_back(sent.size(), duration); });
        } catch (const std::runtime_error&) {
            failed = true;
        }

        check_protocol(
            passed,
            sent == shutdown_commands && waits == expected_waits &&
                failed == (failing_command != nullptr),
            "shutdown attempts all commands and preserves quiet hold even after write failure");
    }
}

void test_vibration_options(int& passed);

int protocol_self_test() {
    int passed = 0;

    test_report_encoding(passed);
    test_stream_reports(passed);
    test_enable_options(passed);
    test_receiver_identity(passed);
    test_device_prompt(passed);
    test_capture_options(passed);
    test_device_ownership(passed);
    test_vibration_pulse(passed);
    test_shutdown_sequence(passed);
    test_vibration_options(passed);

    std::cout << "katwalk-tools self-test: " << passed
              << " offline checks passed (no hardware access).\n";

    return 0;
}

void usage_vibration() {
    std::cout
        << "Usage: katwalk-tools vibration-test [--live] [--enable-state preserve] [--level 1|5] "
           "[--duration-ms 100-500]\n"
           "Dry-run by default. Live mode requires exclusive receiver ownership and typing TEST.\n"
           "The receiver exposes only an enable toggle with no state readback; preserve sends no "
           "toggle.\n";
}

std::string parse_enable_state(const std::string& value) {
    if (value == "preserve")
        return value;

    throw std::invalid_argument(
        "--enable-state supports only 'preserve': the captured receiver command is a toggle "
        "and no authoritative enable-state readback or absolute ON/OFF command is documented");
}

[[noreturn]] void reject_enable_toggle_option() {
    throw std::invalid_argument(
        "--enable was removed because the only captured command toggles an unknown prior state; "
        "use --enable-state preserve to leave it unchanged");
}

struct VibrationOptions {
    bool live = false;
    std::string enable_state = "preserve";
    int level = 1;
    int duration_ms = 250;
};

std::optional<VibrationOptions> parse_vibration_options(int argc, char** argv) {
    constexpr int minimum_pulse_ms = 100;
    constexpr int maximum_pulse_ms = 500;

    VibrationOptions options;

    for (int i = 1; i < argc; ++i) {
        const std::string arg(argv[i]);

        if (arg == "--help" || arg == "-h") {
            return std::nullopt;
        } else if (arg == "--live") {
            options.live = true;
        } else if (arg == "--enable") {
            reject_enable_toggle_option();
        } else if (arg == "--enable-state" && i + 1 < argc) {
            options.enable_state = parse_enable_state(argv[++i]);
        } else if (arg == "--level" && i + 1 < argc) {
            options.level = parse_integer(argv[++i], "--level");

            if (options.level != 1 && options.level != 5)
                throw std::invalid_argument("--level must be 1 or 5");
        } else if (arg == "--duration-ms" && i + 1 < argc) {
            options.duration_ms = parse_integer(argv[++i], "--duration-ms");

            if (options.duration_ms < minimum_pulse_ms || options.duration_ms > maximum_pulse_ms)
                throw std::invalid_argument("--duration-ms must be between 100 and 500");
        } else {
            throw std::invalid_argument("unknown or incomplete vibration-test option: " + arg);
        }
    }

    return options;
}

void test_vibration_options(int& passed) {
    const auto parse = [](std::vector<std::string> arguments) {
        return parse_test_arguments(parse_vibration_options, std::move(arguments));
    };
    const auto defaults = parse({"vibration-test"});
    check_protocol(passed,
                   defaults && !defaults->live && defaults->level == 1 &&
                       defaults->duration_ms == 250 && defaults->enable_state == "preserve",
                   "vibration CLI defaults remain dry-run with preserved enable state");
    const auto live = parse({"vibration-test", "--live", "--level", "5", "--duration-ms", "100"});
    check_protocol(passed, live && live->live && live->level == 5 && live->duration_ms == 100,
                   "vibration CLI accepts live flag and minimum pulse duration");
    const auto maximum = parse({"vibration-test", "--duration-ms", "500", "--level", "1"});
    check_protocol(passed, maximum && !maximum->live && maximum->duration_ms == 500,
                   "vibration CLI accepts maximum pulse duration without live flag");
    check_protocol(passed, !parse({"vibration-test", "--live", "--help", "--invalid"}),
                   "help short-circuits later options before any device access");

    const std::vector<std::vector<std::string>> invalid{
        {"vibration-test", "--duration-ms", "99"},
        {"vibration-test", "--duration-ms", "501"},
        {"vibration-test", "--level", "2"},
        {"vibration-test", "--level"},
        {"vibration-test", "--enable-state", "enabled"},
        {"vibration-test", "--enable"},
        {"vibration-test", "--invalid", "--help"}};
    for (const auto& arguments : invalid) {
        bool rejected = false;
        try {
            (void)parse(arguments);
        } catch (const std::invalid_argument&) {
            rejected = true;
        }
        check_protocol(passed, rejected, "vibration CLI rejects invalid or incomplete options");
    }
}

int run_live_vibration_test(const VibrationOptions& options) {
    const double duration = options.duration_ms / 1000.0;
    install_interrupt_handlers();
    NativeLock lock;
    const HidDevice device = vibration_receiver();
    const auto owner_paths =
        std::vector<std::string>{device.path, usbfs_node_for_hid_device(device)};
    const auto owners = usb::owners(owner_paths);

    if (!owners.empty()) {
        throw std::runtime_error("Receiver already in use by PID(s) " + usb::format_pids(owners) +
                                 "; close those applications first.");
    }

    std::cout << "Receiver: " << device.name << " (" << device.pid << ", " << device.path << ")\n"
              << "Stand OFF the treadmill. Keep the power switch accessible.\n"
              << "Test: one documented level-" << options.level << " pulse for " << std::fixed
              << std::setprecision(2) << duration << "s, then motor OFF.\n";
    std::cout << "Enable state: " << options.enable_state << " (no toggle sent).\n";
    std::cout << "Type TEST to begin: " << std::flush;
    std::string confirmation;

    if (!std::getline(std::cin, confirmation) || trim(confirmation) != "TEST") {
        std::cout << "Cancelled; no HID commands sent.\n";

        return 0;
    }

    if (interrupted)
        throw std::runtime_error("interrupted before confirmation");

    const HidDevice confirmed = vibration_receiver();

    if (confirmed.path != device.path || confirmed.pid != device.pid ||
        confirmed.serial != device.serial || !usb::owners(owner_paths).empty())
        throw std::runtime_error("Receiver identity or ownership changed; aborting.");

    Fd fd(::open(device.path.c_str(), O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW));

    if (!fd)
        throw std::runtime_error(errno_text("open receiver for vibration test"));

    verify_opened_hid_fd(fd.get(), device);

    if (!usb::owners(owner_paths).empty())
        throw std::runtime_error(
            "Another process opened the receiver during descriptor acquisition; aborting.");

    std::string operation_error;

    try {
        initialize_receiver(fd.get());
        std::cout << "PULSE NOW\n" << std::flush;
        pulse(fd.get(), duration, options.level);
        std::cout << "Motor-off report sent. Did you feel or hear the vibration?\n" << std::flush;
    } catch (const std::exception& error) {
        operation_error = error.what();
    } catch (...) {
        operation_error = "unknown vibration test failure";
    }

    std::string shutdown_error;

    try {
        shutdown_receiver(fd.get());
    } catch (const std::exception& error) {
        shutdown_error = error.what();
    }

    if (!operation_error.empty() || !shutdown_error.empty()) {
        if (!operation_error.empty() && !shutdown_error.empty())
            throw std::runtime_error(operation_error + "; cleanup: " + shutdown_error);

        throw std::runtime_error(operation_error.empty() ? shutdown_error : operation_error);
    }

    std::cout << "Test complete; receiver shutdown sequence sent.\n";

    return 0;
}

int vibration_test_command(int argc, char** argv) {
    const auto options = parse_vibration_options(argc, argv);

    if (!options) {
        usage_vibration();
        return 0;
    }

    if (options->live)
        return run_live_vibration_test(*options);

    const double duration = options->duration_ms / 1000.0;
    std::cout << "DRY RUN: no hardware opened; no commands sent.\n";
    std::cout << "Enable state: " << options->enable_state << " (no toggle sent).\n";
    std::cout << std::left << std::setw(18) << ("level " + std::to_string(options->level))
              << spaced_hex(
                     vibration_protocol::report(vibration_protocol::level_command(options->level)))
              << '\n'
              << std::left << std::setw(18) << "motor off"
              << spaced_hex(vibration_protocol::report(vibration_protocol::motor_off_command()))
              << '\n'
              << "Pulse duration: " << std::fixed << std::setprecision(3) << duration
              << "s. Close KatWalk, then run with --live to test.\n";
    return 0;
}

} // namespace

namespace kat {

void verify_hid_device(int fd, const HidDevice& expected) {
    verify_opened_hid_fd(fd, expected);
}

int run_tool(const std::string& command, int argc, char** argv) {
    if (command == "self-test") {
        if (argc != 1)
            throw std::invalid_argument("self-test takes no options");

        return protocol_self_test();
    }

    if (command == "configure")
        return configure_command(argc, argv);

    if (command == "sleep")
        return sleep_command(argc, argv);

    if (command == "harness-capture")
        return harness_capture_command(argc, argv);

    if (command == "vibration-test")
        return vibration_test_command(argc, argv);

    throw std::invalid_argument("unknown command: " + command);
}

} // namespace kat

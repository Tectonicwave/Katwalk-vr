#include "common.hpp"
#include "tools.hpp"
#include "usb_tools.hpp"

#include <algorithm>
#include <array>
#include <cerrno>
#include <cctype>
#include <chrono>
#include <cmath>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <iterator>
#include <limits>
#include <optional>
#include <set>
#include <sstream>
#include <stdexcept>
#include <string_view>
#include <system_error>
#include <thread>
#include <utility>

#include <fcntl.h>
#include <linux/hid.h>
#include <linux/usb/ch9.h>
#include <linux/usbdevice_fs.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace {

using namespace kat;

namespace fs = std::filesystem;
using Clock = std::chrono::steady_clock;
using Fd = safety::UniqueFd;

// USB discovery

int read_positive_sysfs_int(const fs::path& path, const char* field) {
    std::ifstream input(path);
    long value = 0;

    if (!input || !(input >> value) || value <= 0 || value > std::numeric_limits<int>::max())
        throw std::runtime_error("Cannot read valid " + std::string(field) + " from " +
                                 path.string());

    input >> std::ws;

    if (!input.eof())
        throw std::runtime_error("Malformed " + std::string(field) + " in " + path.string());

    return static_cast<int>(value);
}

std::string read_sysfs_token(const fs::path& path, const char* field) {
    std::ifstream input(path);
    std::string value;

    if (!input || !(input >> value))
        throw std::runtime_error("Cannot read " + std::string(field) + " from " + path.string());

    input >> std::ws;

    if (!input.eof())
        throw std::runtime_error("Malformed " + std::string(field) + " in " + path.string());

    return value;
}

std::string usbfs_path(int bus, int device) {
    std::ostringstream node;
    node << "/dev/bus/usb/" << std::setfill('0') << std::setw(3) << bus << '/' << std::setw(3)
         << device;
    return node.str();
}

bool has_usb_vendor(const fs::path& vendor_path) {
    std::error_code error;
    const bool exists = fs::exists(vendor_path, error);

    if (error)
        throw std::system_error(error, "inspect " + vendor_path.string());

    return exists;
}

std::string usbfs_path_from_sysfs(const fs::path& device_path) {
    const int bus = read_positive_sysfs_int(device_path / "busnum", "USB bus number");
    const int device = read_positive_sysfs_int(device_path / "devnum", "USB device number");

    return usbfs_path(bus, device);
}

bool legacy_sleep_product(const std::string& pid) {
    return legacy_receiver_product(pid) || pid == "BF12" || pid == "BF13";
}

bool legacy_sleep_descriptor(std::span<const std::uint8_t> descriptor) {
    if (descriptor.size() != USB_DT_DEVICE_SIZE || descriptor[0] != USB_DT_DEVICE_SIZE ||
        descriptor[1] != USB_DT_DEVICE || descriptor[8] != 0xf4 || descriptor[9] != 0xc4)
        return false;
    const auto product =
        static_cast<unsigned>(descriptor[10]) | (static_cast<unsigned>(descriptor[11]) << 8);
    return product == KATWALK_PID_RECEIVER || product == KATWALK_PID_C2_RECEIVER ||
           product == KATWALK_PID_C2_RECEIVER_ALT || product == KATWALK_PID_BASE ||
           product == 0xbf13u;
}

std::vector<std::string> scan_c4f4_usb_nodes(const fs::path& root = "/sys/bus/usb/devices") {
    std::error_code ec;
    fs::directory_iterator current(root, ec), end;

    if (ec)
        throw std::system_error(ec, "enumerate KATVR USB devices in " + root.string());

    std::vector<std::string> nodes;

    while (current != end) {
        const fs::path entry = current->path();
        current.increment(ec);

        if (ec)
            throw std::system_error(ec, "continue KATVR USB enumeration");

        const fs::path vendor_path = entry / "idVendor";

        if (!has_usb_vendor(vendor_path))
            continue;

        const std::string vendor = read_sysfs_token(vendor_path, "USB vendor ID");

        if (lower(trim(vendor)) != "c4f4")
            continue;

        const std::string product = read_sysfs_token(entry / "idProduct", "KATVR product ID");

        if (product.size() != 4 || !std::all_of(product.begin(), product.end(),
                                                [](unsigned char c) { return std::isxdigit(c); }))
            throw std::runtime_error("Cannot read valid KATVR product ID from " +
                                     (entry / "idProduct").string());

        if (!legacy_sleep_product(upper(product)))
            throw std::runtime_error("USB sleep unsupported for KATVR PID " + product +
                                     "; no interfaces detached");

        const std::string node = usbfs_path_from_sysfs(entry);
        struct stat st{};

        if (::lstat(node.c_str(), &st) < 0)
            throw std::system_error(errno, std::generic_category(),
                                    "stat KATVR usbfs node " + node);

        if (!S_ISCHR(st.st_mode))
            throw std::runtime_error("KATVR usbfs path is not a character device: " + node);

        nodes.push_back(node);
    }

    std::sort(nodes.begin(), nodes.end());
    nodes.erase(std::unique(nodes.begin(), nodes.end()), nodes.end());

    return nodes;
}

std::string usbfs_node_for_hidraw(const HidDevice& device,
                                  const fs::path& sysfs_root = "/sys/class/hidraw") {
    const fs::path sysfs_link = sysfs_root / fs::path(device.path).filename() / "device";
    std::error_code ec;
    fs::path current = fs::canonical(sysfs_link, ec);

    if (ec)
        throw std::system_error(ec, "resolve HID sysfs identity " + sysfs_link.string());

    while (!current.empty()) {
        const fs::path vendor_path = current / "idVendor";

        if (has_usb_vendor(vendor_path)) {
            const std::string vendor = read_sysfs_token(vendor_path, "USB vendor ID");
            const std::string product = read_sysfs_token(current / "idProduct", "USB product ID");

            if (lower(trim(vendor)) != "c4f4" || upper(trim(product)) != upper(device.pid))
                throw std::runtime_error(
                    "HID sysfs parent does not match the scanned KATVR device");

            return usbfs_path_from_sysfs(current);
        }

        const fs::path parent = current.parent_path();

        if (parent == current)
            break;

        current = parent;
    }

    throw std::runtime_error("Could not find the physical KATVR USB parent for " + device.path);
}

void require_sleep_targets(const std::vector<std::string>& nodes) {
    if (nodes.empty())
        throw std::runtime_error("No KATVR USB devices found; no sleep operation was performed.");
}

void require_usbfs_opened(bool opened, int error, const std::string& node) {
    if (!opened)
        throw std::system_error(error ? error : EIO, std::generic_category(), "open " + node);
}

void require_usbfs_identity(bool character_device, dev_t expected, dev_t opened,
                            const std::string& node) {
    if (!character_device || expected != opened)
        throw std::runtime_error("Opened usbfs descriptor identity changed for " + node);
}

void require_usbfs_claimed(bool claimed, int error, const std::string& node) {
    if (!claimed)
        throw std::system_error(error ? error : EIO, std::generic_category(),
                                "disconnect and claim interface 0 on " + node);
}

// Process ownership

bool process_disappeared(const fs::path& process_path) {
    struct stat process_stat{};

    if (::stat(process_path.c_str(), &process_stat) == 0)
        return false;

    const int error = errno;

    if (error == ENOENT)
        return true;

    throw std::system_error(error, std::generic_category(),
                            "inspect process " + process_path.string());
}

bool process_owns_device(const fs::path& fd_dir, const std::set<dev_t>& wanted) {
    std::error_code fd_error;
    fs::directory_iterator descriptor(fd_dir, fd_error), end;

    // A missing descriptor directory is harmless only if the process vanished.
    if (fd_error == std::errc::no_such_file_or_directory &&
        process_disappeared(fd_dir.parent_path()))
        return false;

    if (fd_error)
        throw std::system_error(fd_error, "enumerate descriptors in " + fd_dir.string());

    while (descriptor != end) {
        const fs::path descriptor_path = descriptor->path();
        descriptor.increment(fd_error);

        if (fd_error == std::errc::no_such_file_or_directory &&
            process_disappeared(fd_dir.parent_path()))
            return false;

        if (fd_error)
            throw std::system_error(fd_error, "continue descriptor scan in " + fd_dir.string());

        struct stat current{};

        if (::stat(descriptor_path.c_str(), &current) < 0) {
            if (errno == ENOENT || errno == EBADF)
                continue;

            throw std::system_error(errno, std::generic_category(),
                                    "inspect process descriptor " + descriptor_path.string());
        }

        if (S_ISCHR(current.st_mode) && wanted.count(current.st_rdev))
            return true;
    }

    return false;
}

std::optional<pid_t> parse_positive_pid(const std::string& token) {
    char* end = nullptr;
    errno = 0;
    const long value = std::strtol(token.c_str(), &end, 10);

    if (errno == ERANGE || end == token.c_str() || *end || value <= 0 ||
        value > std::numeric_limits<pid_t>::max())
        return std::nullopt;

    return static_cast<pid_t>(value);
}

std::vector<pid_t> collect_proc_owners(const fs::path& proc_root,
                                       const std::vector<dev_t>& wanted_devices, pid_t self_pid) {
    if (wanted_devices.empty())
        throw std::invalid_argument("Owner scan requires at least one device identity.");

    const std::set<dev_t> wanted(wanted_devices.begin(), wanted_devices.end());
    std::error_code ec;
    fs::directory_iterator process(proc_root, ec), end;

    if (ec)
        throw std::system_error(ec, "enumerate process owners in " + proc_root.string());

    std::vector<pid_t> owners;
    bool self_seen = false;

    while (process != end) {
        const fs::path process_path = process->path();
        process.increment(ec);

        if (ec)
            throw std::system_error(ec, "continue process owner scan in " + proc_root.string());

        const std::string name = process_path.filename().string();

        if (name.empty() ||
            !std::all_of(name.begin(), name.end(), [](unsigned char c) { return std::isdigit(c); }))
            continue;

        const auto pid = parse_positive_pid(name);

        if (!pid)
            throw std::runtime_error("Malformed numeric process entry in " + process_path.string());

        if (*pid == self_pid) {
            self_seen = true;
            continue;
        }

        if (process_owns_device(process_path / "fd", wanted))
            owners.push_back(*pid);
    }

    if (!self_seen)
        throw std::runtime_error(
            "proc owner scan could not see its own PID; refusing an incomplete ownership result");

    std::sort(owners.begin(), owners.end());
    owners.erase(std::unique(owners.begin(), owners.end()), owners.end());

    return owners;
}

std::vector<pid_t> collect_proc_command_matches(const fs::path& proc_root,
                                                const std::vector<std::string>& needles,
                                                pid_t self_pid) {
    if (needles.empty())
        throw std::invalid_argument("process command-line needles cannot be empty");

    std::error_code ec;
    fs::directory_iterator process(proc_root, ec);

    if (ec)
        throw std::system_error(ec, "open process directory " + proc_root.string());

    std::vector<pid_t> matches;
    bool self_seen = false;
    const fs::directory_iterator end;

    while (process != end) {
        const fs::path process_path = process->path();
        const std::string name = process_path.filename().string();
        process.increment(ec);

        if (ec)
            throw std::system_error(ec, "enumerate process directory " + proc_root.string());

        if (name.empty() || !std::all_of(name.begin(), name.end(),
                                         [](unsigned char c) { return c >= '0' && c <= '9'; }))
            continue;

        const auto pid = parse_positive_pid(name);

        if (!pid)
            throw std::runtime_error("malformed PID entry in " + proc_root.string() + ": " + name);

        if (*pid == self_pid) {
            self_seen = true;
            continue;
        }

        std::ifstream input(process_path / "cmdline", std::ios::binary);

        if (!input) {
            struct stat process_stat{};

            if (::stat(process_path.c_str(), &process_stat) < 0 && errno == ENOENT)
                continue; // process exited between enumeration and cmdline open

            throw std::system_error(errno ? errno : EACCES, std::generic_category(),
                                    "inspect process cmdline " +
                                        (process_path / "cmdline").string());
        }

        const std::string command((std::istreambuf_iterator<char>(input)),
                                  std::istreambuf_iterator<char>());

        if (input.bad()) {
            struct stat process_stat{};

            if (::stat(process_path.c_str(), &process_stat) < 0 && errno == ENOENT)
                continue;

            throw std::runtime_error("read process cmdline failed: " +
                                     (process_path / "cmdline").string());
        }

        if (std::any_of(needles.begin(), needles.end(), [&](const std::string& needle) {
                return command.find(needle) != std::string::npos;
            }))
            matches.push_back(*pid);
    }

    if (!self_seen)
        throw std::runtime_error(
            "process scan could not see its own PID; refusing an incomplete result");

    std::sort(matches.begin(), matches.end());
    matches.erase(std::unique(matches.begin(), matches.end()), matches.end());

    return matches;
}

void require_visible_proc_mount(const fs::path& mounts_path) {
    std::ifstream mounts(mounts_path);

    if (!mounts)
        throw std::runtime_error("Cannot inspect procfs mount options in " + mounts_path.string());

    bool proc_mount_found = false;

    for (std::string line; std::getline(mounts, line);) {
        std::istringstream fields(line);
        std::string source, mountpoint, filesystem, options;

        if (!(fields >> source >> mountpoint >> filesystem >> options))
            continue;

        if (mountpoint != "/proc" || filesystem != "proc")
            continue;

        proc_mount_found = true;
        std::istringstream option_stream(options);

        for (std::string option; std::getline(option_stream, option, ',');) {
            if (option == "hidepid" || option.rfind("hidepid=", 0) == 0) {
                const auto equals = option.find('=');

                if (equals == std::string::npos || option.substr(equals + 1) != "0")
                    throw std::runtime_error("procfs hides other process descriptors; cannot "
                                             "safely verify KATVR ownership");
            }
        }
    }

    if (!mounts.eof())
        throw std::runtime_error("Failed while reading procfs mount options from " +
                                 mounts_path.string());

    if (!proc_mount_found)
        throw std::runtime_error(
            "Could not verify a fully visible /proc mount; refusing ownership check");
}

void require_matching_pid_namespace(const fs::path& proc_root) {
    struct stat pid1_namespace{};
    struct stat self_namespace{};
    const fs::path pid1_ns_path = proc_root / "1/ns/pid";
    const fs::path self_ns_path = proc_root / "self/ns/pid";

    if (::stat(pid1_ns_path.c_str(), &pid1_namespace) != 0 ||
        ::stat(self_ns_path.c_str(), &self_namespace) != 0)
        throw std::system_error(errno, std::generic_category(),
                                "inspect PID namespace visibility in " + proc_root.string());

    if (pid1_namespace.st_dev != self_namespace.st_dev ||
        pid1_namespace.st_ino != self_namespace.st_ino)
        throw std::runtime_error("process and PID 1 are in different PID namespaces; host device "
                                 "owners may be invisible");
}

void require_single_namespace_pid(const fs::path& proc_root) {
    constexpr std::string_view nspid_prefix = "NSpid:";
    std::ifstream status(proc_root / "self/status");

    if (!status)
        throw std::runtime_error("Cannot inspect NSpid in " + (proc_root / "self/status").string());

    bool nspid_found = false;
    std::size_t nspid_count = 0;

    for (std::string line; std::getline(status, line);) {
        if (line.rfind(nspid_prefix, 0) != 0)
            continue;

        if (nspid_found)
            throw std::runtime_error("Duplicate NSpid entries in proc status");

        nspid_found = true;
        std::istringstream values(line.substr(nspid_prefix.size()));

        for (std::string token; values >> token;) {
            if (!parse_positive_pid(token))
                throw std::runtime_error("Malformed NSpid entry in proc status");

            ++nspid_count;
        }
    }

    if (!status.eof())
        throw std::runtime_error("Failed while reading NSpid from " +
                                 (proc_root / "self/status").string());

    if (!nspid_found || nspid_count != 1)
        throw std::runtime_error(
            "nested or unverifiable PID namespace; refusing host USB ownership scan");
}

void require_full_proc_visibility_at(const fs::path& mounts_path, const fs::path& proc_root) {
    // NSpid is relative to the procfs mount, so these checks cannot distinguish
    // a child PID namespace with its own procfs from the initial PID namespace.
    // NS_GET_PARENT is not proof either: EPERM also means an inaccessible parent.
    require_visible_proc_mount(mounts_path);
    require_matching_pid_namespace(proc_root);
    require_single_namespace_pid(proc_root);
}

// USB sleep

struct OpenUsbDevice {
    std::string node;
    Fd fd;
};

Clock::duration sleep_duration(double seconds) {
    if (!std::isfinite(seconds) || seconds < 0.0) {
        throw std::invalid_argument("sleep hold must be a finite non-negative number");
    }

    const auto maximum = std::chrono::duration<long double>(Clock::duration::max()).count();

    if (static_cast<long double>(seconds) > maximum) {
        throw std::out_of_range("sleep hold exceeds the representable steady-clock duration");
    }

    return std::chrono::duration_cast<Clock::duration>(std::chrono::duration<long double>(seconds));
}

OpenUsbDevice open_usb_device(const std::string& node) {
    struct stat expected{};

    if (::lstat(node.c_str(), &expected) < 0) {
        throw std::system_error(errno, std::generic_category(), "stat " + node);
    }

    if (!S_ISCHR(expected.st_mode)) {
        throw std::runtime_error("KATVR usbfs path is not a character device: " + node);
    }

    Fd fd(::open(node.c_str(), O_RDWR | O_CLOEXEC | O_NOFOLLOW));
    require_usbfs_opened(static_cast<bool>(fd), errno, node);

    // The node may have changed between discovery and open.
    struct stat actual{};

    if (::fstat(fd.get(), &actual) < 0) {
        throw std::system_error(errno, std::generic_category(), "fstat " + node);
    }

    require_usbfs_identity(S_ISCHR(actual.st_mode), expected.st_rdev, actual.st_rdev, node);

    // usbfs read returns the device descriptor before any configuration data.
    // Recheck the opened device itself before any detach or class request.
    std::array<std::uint8_t, USB_DT_DEVICE_SIZE> descriptor{};
    const auto count = ::read(fd.get(), descriptor.data(), descriptor.size());
    if (count != static_cast<ssize_t>(descriptor.size()) || !legacy_sleep_descriptor(descriptor))
        throw std::runtime_error("USB sleep unsupported or unreadable descriptor on " + node);

    return {node, std::move(fd)};
}

bool suspend_polling(const OpenUsbDevice& device) {
    constexpr unsigned int control_timeout_ms = 1000;
    usbdevfs_disconnect_claim claim{};
    claim.interface = 0;

    const int result = ::ioctl(device.fd.get(), USBDEVFS_DISCONNECT_CLAIM, &claim);
    const int error = errno;
    require_usbfs_claimed(result == 0, error, device.node);

    // SET_IDLE is optional; some firmware rejects it after a successful claim.
    usbdevfs_ctrltransfer idle{};
    idle.bRequestType = USB_DIR_OUT | USB_TYPE_CLASS | USB_RECIP_INTERFACE;
    idle.bRequest = HID_REQ_SET_IDLE;
    idle.timeout = control_timeout_ms;

    return ::ioctl(device.fd.get(), USBDEVFS_CONTROL, &idle) == 0;
}

void close_usb_devices(std::vector<OpenUsbDevice>& devices) {
    std::error_code close_error;

    // Attempt every close, even if an earlier one fails.
    for (auto& device : devices) {
        if (device.fd.reset() < 0 && !close_error) {
            close_error = std::error_code(errno ? errno : EIO, std::generic_category());
        }
    }

    if (close_error) {
        throw std::system_error(close_error, "close claimed KATVR usbfs descriptors");
    }
}

} // namespace

namespace kat::usb {

std::vector<pid_t> owners(const std::vector<std::string>& device_paths) {
    if (device_paths.empty())
        throw std::invalid_argument("Owner scan requires HID or usbfs device paths.");

    std::vector<dev_t> wanted;
    wanted.reserve(device_paths.size());

    for (const auto& path : device_paths) {
        struct stat st{};

        if (::lstat(path.c_str(), &st) < 0)
            throw std::system_error(errno, std::generic_category(),
                                    "stat device owner path " + path);

        if (!S_ISCHR(st.st_mode))
            throw std::runtime_error("Owner-scan path is not a character device: " + path);

        wanted.push_back(st.st_rdev);
    }

    require_full_proc_visibility();

    return collect_proc_owners("/proc", wanted, ::getpid());
}

std::string format_pids(const std::vector<pid_t>& pids) {
    std::ostringstream out;

    for (std::size_t i = 0; i < pids.size(); ++i) {
        if (i != 0) {
            out << ", ";
        }
        out << pids[i];
    }

    return out.str();
}

static void check_usb(int& passed, bool condition, const char* label) {
    if (!condition)
        throw std::runtime_error(std::string("USB self-test failed: ") + label);

    ++passed;
}

static void write_fixture(const fs::path& path, const std::string& value) {
    std::ofstream out(path);

    if (!out || !(out << value << '\n'))
        throw std::runtime_error("offline self-test could not write " + path.string());
}

static void test_sleep_checks(int& passed) {
    bool no_sleep_targets_rejected = false;

    try {
        require_sleep_targets({});
    } catch (const std::runtime_error&) {
        no_sleep_targets_rejected = true;
    }

    check_usb(passed, no_sleep_targets_rejected, "no-device sleep is an explicit failure");
    require_sleep_targets({"/dev/bus/usb/001/002"});
    bool usb_open_failure_rejected = false;

    try {
        require_usbfs_opened(false, EACCES, "/dev/bus/usb/001/002");
    } catch (const std::system_error&) {
        usb_open_failure_rejected = true;
    }

    check_usb(passed, usb_open_failure_rejected, "usbfs open failure is not skipped");
    require_usbfs_opened(true, 0, "/dev/bus/usb/001/002");
    require_usbfs_identity(true, 17, 17, "/dev/bus/usb/001/002");
    bool usb_identity_failure_rejected = false;

    try {
        require_usbfs_identity(true, 17, 18, "/dev/bus/usb/001/002");
    } catch (const std::runtime_error&) {
        usb_identity_failure_rejected = true;
    }

    check_usb(passed, usb_identity_failure_rejected,
              "usbfs descriptor identity mismatch is rejected");
    bool usb_claim_failure_rejected = false;

    try {
        require_usbfs_claimed(false, EBUSY, "/dev/bus/usb/001/002");
    } catch (const std::system_error&) {
        usb_claim_failure_rejected = true;
    }

    check_usb(passed, usb_claim_failure_rejected, "usbfs disconnect/claim failure is not skipped");
    require_usbfs_claimed(true, 0, "/dev/bus/usb/001/002");
}

static void test_usb_discovery(int& passed, const fs::path& temporary) {
    const fs::path empty_usb_sysfs = temporary / "empty-usb-sysfs";
    fs::create_directories(empty_usb_sysfs);
    check_usb(passed, scan_c4f4_usb_nodes(empty_usb_sysfs).empty(),
              "empty USB enumeration is represented as no devices");
    bool missing_usb_sysfs_rejected = false;

    try {
        (void)scan_c4f4_usb_nodes(temporary / "missing-usb-sysfs");
    } catch (const std::system_error&) {
        missing_usb_sysfs_rejected = true;
    }

    check_usb(passed, missing_usb_sysfs_rejected,
              "USB sysfs enumeration failure is not treated as no-op success");
    const fs::path malformed_usb = temporary / "malformed-usb-sysfs" / "1-2";
    fs::create_directories(malformed_usb);
    {
        std::ofstream vendor(malformed_usb / "idVendor");
        vendor << "c4f4\n";
    }
    bool incomplete_usb_identity_rejected = false;

    try {
        (void)scan_c4f4_usb_nodes(malformed_usb.parent_path());
    } catch (const std::runtime_error&) {
        incomplete_usb_identity_rejected = true;
    }

    check_usb(passed, incomplete_usb_identity_rejected,
              "incomplete KATVR USB sysfs identity fails closed");

    write_fixture(malformed_usb / "idProduct", "ffff");
    bool unsupported = false;
    try {
        (void)scan_c4f4_usb_nodes(malformed_usb.parent_path());
    } catch (const std::runtime_error& error) {
        unsupported = std::string(error.what()).starts_with("USB sleep unsupported");
    }
    check_usb(passed, unsupported, "unsupported PID rejected before USB node access");

    std::array<std::uint8_t, USB_DT_DEVICE_SIZE> descriptor{};
    descriptor[0] = USB_DT_DEVICE_SIZE;
    descriptor[1] = USB_DT_DEVICE;
    descriptor[8] = 0xf4;
    descriptor[9] = 0xc4;
    descriptor[10] = 0x12;
    descriptor[11] = 0x3f;
    check_usb(passed, legacy_sleep_descriptor(descriptor), "legacy USB descriptor allowed");
    descriptor[10] = 0xff;
    descriptor[11] = 0xff;
    check_usb(passed, !legacy_sleep_descriptor(descriptor), "unknown USB descriptor rejected");
    check_usb(passed, !legacy_sleep_descriptor(std::span(descriptor).first(11)),
              "truncated USB descriptor rejected");
}

static void test_hid_parent_mapping(int& passed, const fs::path& temporary) {
    const HidDevice expected_hid{"/dev/hidraw0", "3F12", "KATVR receiver", "SERIAL-123",
                                 "receiver"};

    const fs::path sysfs_root = temporary / "sys" / "class" / "hidraw";
    const fs::path usb_device = temporary / "sys" / "bus" / "usb" / "devices" / "1-2";
    const fs::path usb_interface = usb_device / "1-2:1.0";
    fs::create_directories(sysfs_root / "hidraw0");
    fs::create_directories(usb_interface);
    write_fixture(usb_device / "idVendor", "c4f4");
    write_fixture(usb_device / "idProduct", "3f12");
    write_fixture(usb_device / "busnum", "1");
    write_fixture(usb_device / "devnum", "2");
    fs::create_symlink(usb_interface, sysfs_root / "hidraw0" / "device");
    check_usb(passed, usbfs_node_for_hidraw(expected_hid, sysfs_root) == "/dev/bus/usb/001/002",
              "map hidraw to its physical usbfs owner node");
    HidDevice wrong_parent = expected_hid;
    wrong_parent.pid = "BF12";
    bool usb_parent_mismatch_rejected = false;

    try {
        (void)usbfs_node_for_hidraw(wrong_parent, sysfs_root);
    } catch (const std::runtime_error&) {
        usb_parent_mismatch_rejected = true;
    }

    check_usb(passed, usb_parent_mismatch_rejected,
              "reject mismatched USB parent product identity");

    write_fixture(usb_device / "busnum", "1 extra");
    bool malformed_bus_rejected = false;
    try {
        (void)usbfs_node_for_hidraw(expected_hid, sysfs_root);
    } catch (const std::runtime_error&) {
        malformed_bus_rejected = true;
    }
    check_usb(passed, malformed_bus_rejected, "reject malformed USB bus number in parent mapping");
    write_fixture(usb_device / "busnum", "1");
    write_fixture(usb_device / "devnum", "0");
    bool invalid_device_rejected = false;
    try {
        (void)scan_c4f4_usb_nodes(usb_device.parent_path());
    } catch (const std::runtime_error& error) {
        invalid_device_rejected =
            std::string(error.what()).starts_with("Cannot read valid USB device number");
    }
    check_usb(passed, invalid_device_rejected,
              "reject non-positive USB device number before opening a node");
    write_fixture(usb_device / "devnum", "2");
}

static void test_process_owner_scan(int& passed, const fs::path& temporary) {
    struct stat null_stat{};
    struct stat zero_stat{};

    if (::stat("/dev/null", &null_stat) < 0 || ::stat("/dev/zero", &zero_stat) < 0)
        throw std::system_error(errno, std::generic_category(), "stat offline owner-scan fixtures");

    const fs::path proc_root = temporary / "proc";
    fs::create_directories(proc_root / "12001" / "fd");
    fs::create_directories(proc_root / "12002" / "fd");
    fs::create_directories(proc_root / "99999" / "fd");
    fs::create_symlink("/dev/null", proc_root / "12001" / "fd" / "3");
    fs::create_symlink("/dev/zero", proc_root / "12002" / "fd" / "4");
    const auto owners =
        collect_proc_owners(proc_root, {null_stat.st_rdev, zero_stat.st_rdev}, 99999);
    check_usb(passed, owners == std::vector<pid_t>{12001, 12002},
              "proc owner scan includes both hidraw and usbfs device identities");

    bool proc_root_failure_rejected = false;

    try {
        (void)collect_proc_owners(temporary / "missing-proc", {null_stat.st_rdev}, 99999);
    } catch (const std::system_error&) {
        proc_root_failure_rejected = true;
    }

    check_usb(passed, proc_root_failure_rejected, "proc enumeration failure is fail-closed");
    bool missing_self_pid_rejected = false;

    try {
        (void)collect_proc_owners(proc_root, {null_stat.st_rdev}, 99998);
    } catch (const std::runtime_error&) {
        missing_self_pid_rejected = true;
    }

    check_usb(passed, missing_self_pid_rejected,
              "owner scan must see its own PID before accepting an empty result");

    const fs::path malformed_proc = temporary / "malformed-proc";
    fs::create_directories(malformed_proc / "12003");
    write_fixture(malformed_proc / "12003" / "fd", "not a directory");
    bool proc_fd_failure_rejected = false;

    try {
        (void)collect_proc_owners(malformed_proc, {null_stat.st_rdev}, 99999);
    } catch (const std::system_error&) {
        proc_fd_failure_rejected = true;
    }

    check_usb(passed, proc_fd_failure_rejected, "proc fd enumeration failure is fail-closed");

    const fs::path incomplete_proc = temporary / "missing-fd-proc";
    fs::create_directories(incomplete_proc / "12004");
    fs::create_directories(incomplete_proc / "99999" / "fd");
    bool missing_fd_rejected = false;

    try {
        (void)collect_proc_owners(incomplete_proc, {null_stat.st_rdev}, 99999);
    } catch (const std::system_error& error) {
        missing_fd_rejected = error.code() == std::errc::no_such_file_or_directory;
    }

    check_usb(passed, missing_fd_rejected,
              "missing descriptor directory for an existing process fails closed");
    check_usb(passed, !process_owns_device(incomplete_proc / "12005" / "fd", {null_stat.st_rdev}),
              "a vanished process can be skipped safely");
}

static void test_process_visibility(int& passed, const fs::path& temporary) {
    const fs::path visible_mounts = temporary / "proc-mounts-visible";
    write_fixture(visible_mounts, "proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0");
    const fs::path visible_proc_root = temporary / "visible-proc";
    fs::create_directories(visible_proc_root / "1" / "ns");
    fs::create_directories(visible_proc_root / "self" / "ns");
    const fs::path pid_namespace = temporary / "pid-namespace-token";
    write_fixture(pid_namespace, "same namespace");
    fs::create_symlink(pid_namespace, visible_proc_root / "1" / "ns" / "pid");
    fs::create_symlink(pid_namespace, visible_proc_root / "self" / "ns" / "pid");
    write_fixture(visible_proc_root / "self" / "status", "Name:\tself\nNSpid:\t99999");
    require_full_proc_visibility_at(visible_mounts, visible_proc_root);
    const fs::path hidden_mounts = temporary / "proc-mounts-hidden";
    write_fixture(hidden_mounts, "proc /proc proc rw,nosuid,nodev,hidepid=2 0 0");
    bool hidden_proc_rejected = false;

    try {
        require_full_proc_visibility_at(hidden_mounts, visible_proc_root);
    } catch (const std::runtime_error&) {
        hidden_proc_rejected = true;
    }

    check_usb(passed, hidden_proc_rejected,
              "hidepid procfs cannot produce a false no-owner result");
    bool missing_mount_options_rejected = false;

    try {
        require_full_proc_visibility_at(temporary / "missing-proc-mounts", visible_proc_root);
    } catch (const std::runtime_error&) {
        missing_mount_options_rejected = true;
    }

    check_usb(passed, missing_mount_options_rejected,
              "missing procfs visibility metadata fails closed");

    const fs::path nested_proc_root = temporary / "nested-proc";
    fs::create_directories(nested_proc_root / "1" / "ns");
    fs::create_directories(nested_proc_root / "self" / "ns");
    fs::create_symlink(pid_namespace, nested_proc_root / "1" / "ns" / "pid");
    fs::create_symlink(pid_namespace, nested_proc_root / "self" / "ns" / "pid");
    write_fixture(nested_proc_root / "self" / "status", "Name:\tself\nNSpid:\t1 99999");
    bool nested_pid_namespace_rejected = false;

    try {
        require_full_proc_visibility_at(visible_mounts, nested_proc_root);
    } catch (const std::runtime_error&) {
        nested_pid_namespace_rejected = true;
    }

    check_usb(passed, nested_pid_namespace_rejected,
              "nested PID namespace cannot claim complete host process visibility");

    const fs::path mismatched_proc_root = temporary / "mismatched-proc";
    fs::create_directories(mismatched_proc_root / "1" / "ns");
    fs::create_directories(mismatched_proc_root / "self" / "ns");
    const fs::path other_namespace = temporary / "other-pid-namespace-token";
    write_fixture(other_namespace, "other namespace");
    fs::create_symlink(pid_namespace, mismatched_proc_root / "1" / "ns" / "pid");
    fs::create_symlink(other_namespace, mismatched_proc_root / "self" / "ns" / "pid");
    write_fixture(mismatched_proc_root / "self" / "status", "Name:\tself\nNSpid:\t99999");
    bool mismatched_pid_namespace_rejected = false;

    try {
        require_full_proc_visibility_at(visible_mounts, mismatched_proc_root);
    } catch (const std::runtime_error&) {
        mismatched_pid_namespace_rejected = true;
    }

    check_usb(passed, mismatched_pid_namespace_rejected,
              "different PID namespace identities fail closed");
}

static void test_process_command_scan(int& passed, const fs::path& temporary) {
    const fs::path command_proc_root = temporary / "command-proc";
    fs::create_directories(command_proc_root / "12001");
    fs::create_directories(command_proc_root / "12002");
    fs::create_directories(command_proc_root / "12003");
    fs::create_directories(command_proc_root / "99999");
    const std::string legacy_module("python\0-m\0katwalk.daemon\0",
                                    sizeof("python\0-m\0katwalk.daemon\0") - 1);
    const std::string legacy_script("python\0/opt/katwalk/daemon.py\0",
                                    sizeof("python\0/opt/katwalk/daemon.py\0") - 1);
    const std::string other_command("python\0other\0", sizeof("python\0other\0") - 1);
    const std::string self_command("katwalkd\0", sizeof("katwalkd\0") - 1);
    write_fixture(command_proc_root / "12001" / "cmdline", legacy_module);
    write_fixture(command_proc_root / "12002" / "cmdline", legacy_script);
    write_fixture(command_proc_root / "12003" / "cmdline", other_command);
    write_fixture(command_proc_root / "99999" / "cmdline", self_command);
    const auto command_matches = collect_proc_command_matches(
        command_proc_root, {"katwalk.daemon", "katwalk/daemon.py"}, 99999);
    check_usb(passed, command_matches == std::vector<pid_t>({12001, 12002}),
              "process command-line scan finds legacy daemon candidates");

    const fs::path incomplete_command_proc = temporary / "incomplete-command-proc";
    fs::create_directories(incomplete_command_proc / "12001");
    fs::create_directories(incomplete_command_proc / "99999");
    fs::create_directories(incomplete_command_proc / "12002" / "cmdline");
    write_fixture(incomplete_command_proc / "99999" / "cmdline",
                  std::string("self\0", sizeof("self\0") - 1));
    bool unreadable_cmdline_rejected = false;

    try {
        (void)collect_proc_command_matches(incomplete_command_proc, {"katwalk.daemon"}, 99999);
    } catch (const std::exception&) {
        unreadable_cmdline_rejected = true;
    }

    check_usb(passed, unreadable_cmdline_rejected,
              "unreadable process cmdline cannot become a false no-legacy-daemon result");
}

static void test_formatting_and_duration(int& passed) {
    check_usb(passed, format_pids({17, 24, 39}) == "17, 24, 39", "PID list separator");
    check_usb(passed, sleep_duration(0.5) == std::chrono::milliseconds(500),
              "fractional sleep duration");
}

static void test_pid_parsing(int& passed) {
    check_usb(passed, parse_positive_pid("1") == 1 && parse_positive_pid("12345") == 12345,
              "PID parser accepts positive decimal IDs");
    check_usb(passed,
              parse_positive_pid(std::to_string(std::numeric_limits<pid_t>::max())) ==
                  std::numeric_limits<pid_t>::max(),
              "PID parser accepts the largest representable ID");
    check_usb(passed,
              !parse_positive_pid("0") && !parse_positive_pid("-1") && !parse_positive_pid("") &&
                  !parse_positive_pid("12x"),
              "PID parser rejects missing, non-positive and partial IDs");
    check_usb(passed,
              !parse_positive_pid(std::to_string(std::numeric_limits<pid_t>::max()) + "0") &&
                  !parse_positive_pid("9999999999999999999999999999999999"),
              "PID parser rejects range and conversion overflow");
}

int self_test(const fs::path& temporary) {
    int passed = 0;

    test_sleep_checks(passed);
    test_usb_discovery(passed, temporary);
    test_hid_parent_mapping(passed, temporary);
    test_process_owner_scan(passed, temporary);
    test_process_visibility(passed, temporary);
    test_process_command_scan(passed, temporary);
    test_formatting_and_duration(passed);
    test_pid_parsing(passed);

    return passed;
}

} // namespace kat::usb

namespace kat {

void require_full_proc_visibility() {
    require_full_proc_visibility_at("/proc/mounts", "/proc");
}

bool retired_daemon_running() {
    require_full_proc_visibility();

    return !collect_proc_command_matches("/proc", {"katwalk.daemon", "katwalk/daemon.py"},
                                         ::getpid())
                .empty();
}

void require_no_other_hid_owners(const std::vector<std::string>& paths) {
    const auto owners = usb::owners(paths);

    if (!owners.empty()) {
        throw std::runtime_error("KATVR HID/usbfs device(s) are already open by PID(s) " +
                                 usb::format_pids(owners) + "; close those applications first.");
    }
}

std::string usbfs_node_for_hid_device(const HidDevice& device) {
    return usbfs_node_for_hidraw(device);
}

int sleep_devices(double hold_seconds) {
    const auto hold = sleep_duration(hold_seconds);
    const auto nodes = scan_c4f4_usb_nodes();
    require_sleep_targets(nodes);

    auto owner_paths = nodes;

    for (const auto& device : scan_devices()) {
        owner_paths.push_back(device.path);
    }

    require_no_other_hid_owners(owner_paths);

    std::vector<OpenUsbDevice> devices;
    devices.reserve(nodes.size());

    for (const auto& node : nodes) {
        devices.push_back(open_usb_device(node));
    }

    // Open every device before detaching any interface. Recheck ownership
    // because another process may have opened a node in the meantime.
    const auto owners = usb::owners(owner_paths);

    if (!owners.empty()) {
        throw std::runtime_error("KATVR ownership changed during usbfs acquisition; PID(s) " +
                                 usb::format_pids(owners) + "; no interfaces were detached.");
    }

    // Keep the interfaces claimed to stop kernel polling during the hold.
    std::size_t idle_accepted = 0;

    for (const auto& device : devices) {
        if (suspend_polling(device)) {
            ++idle_accepted;
        }
    }

    std::this_thread::sleep_for(hold);
    close_usb_devices(devices);

    const auto count = devices.size();
    std::cout << "Sleep hold completed: " << count
              << " KATVR USB device(s) successfully opened and claimed; SET_IDLE accepted "
              << idle_accepted << '/' << count;

    if (idle_accepted != count) {
        std::cout << " (rejected/unavailable on " << count - idle_accepted << ')';
    }

    std::cout << ". Device sleep itself is not independently observable here.\n";

    return 0;
}

} // namespace kat

#include "config.hpp"
#include "renderer.hpp"
#include "hud_layout.hpp"
#include "hud_state.hpp"
#include "katwalk_shm.h"
#include "safety.hpp"
#include <array>
#include <chrono>
#include <cmath>
#include <csignal>
#include <cstring>
#include <iostream>
#include <span>
#include <thread>
#include <sys/file.h>

namespace {

using namespace kat;
using namespace kat::hud;
using Clock = std::chrono::steady_clock;
using namespace std::chrono_literals;
constexpr size_t pixel_bytes = KATWALK_HUD_BYTES;
volatile std::sig_atomic_t stopping = 0;

void stop(int) {
    stopping = 1;
}

using Fd = safety::UniqueFd;

void require(bool condition, const std::string& what) {
    if (!condition)
        throw std::runtime_error(what);
}

// Keep the HUD inode stable and publish the final sequence only after the
// complete header and pixels are written. No mapped file can fault on truncation.
class HudWriter {
  public:
    explicit HudWriter(const fs::path& dir) {
        fs::create_directories(dir);
        require(safety::ensure_owned_directory(dir.string()), "HUD directory is not owned by this user");
        struct stat info{};
        lock_.reset(::open((dir / "hud.lock").c_str(),
                           O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600));
        require(lock_ && ::fstat(lock_.get(), &info) == 0 && safety::owned_shared_file(info),
                "Cannot open HUD lock");
        require(::flock(lock_.get(), LOCK_EX | LOCK_NB) == 0,
                "HUD already owned or lock unavailable");

        file_.reset(::open((dir / "hud").c_str(),
                           O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK, 0600));
        require(file_ && ::fstat(file_.get(), &info) == 0 && safety::owned_shared_file(info),
                "Cannot open HUD file");
        require(::ftruncate(file_.get(), KATWALK_HUD_MAP_BYTES) == 0, "Cannot size HUD file");
        safety::pread_exact(file_.get(), std::as_writable_bytes(std::span(&header_, 1)), 0);
        seq_ = header_.seq_start;
        hide();
    }

    ~HudWriter() {
        try {
            hide();
        } catch (const std::exception& error) {
            std::cerr << "HUD shutdown: " << error.what() << '\n';
        }
    }

    void hide() {
        header_.visible = 0;
        const std::vector<uint8_t> transparent(pixel_bytes, 0);
        write_frame(transparent);
    }

    void publish(std::span<const uint8_t> rgba) {
        require(rgba.size() == pixel_bytes, "Renderer returned incorrect RGBA size");

        header_.visible = 1;
        header_.anchor = KATWALK_ANCHOR_LEFT;
        header_.width_m = .13f;
        constexpr std::array<float, 12> identity{1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0};
        std::copy(identity.begin(), identity.end(), header_.transform);

        write_frame(rgba);
    }

  private:
    void write_frame(std::span<const uint8_t> rgba) {
        if (++seq_ == 0)
            ++seq_;

        header_.seq_start = seq_;
        header_.w = KATWALK_HUD_W;
        header_.h = KATWALK_HUD_H;

        const auto bytes = std::as_bytes(std::span(&header_, 1));
        constexpr auto end_offset = offsetof(KatHud, seq_end);

        // Invalidate the old frame before changing any payload bytes.
        safety::pwrite_frame_once(file_.get(), bytes.first(sizeof(header_.seq_start)), 0);
        constexpr auto fields_offset = sizeof(header_.seq_start);
        safety::pwrite_frame_once(
            file_.get(), bytes.subspan(fields_offset, end_offset - fields_offset), fields_offset);
        safety::pwrite_frame_once(file_.get(), std::as_bytes(rgba), sizeof(KatHud));

        header_.seq_end = seq_;
        safety::pwrite_frame_once(file_.get(), bytes.subspan(end_offset), end_offset);
    }

    Fd lock_;
    Fd file_;
    KatHud header_{};
    uint32_t seq_{};
};

class LaserReader {
    fs::path path_;
    safety::UniqueFd fd_;
    std::optional<uint32_t> last_;
    Clock::time_point retry_after_{};
    Clock::time_point identity_check_{};

    void close_file() {
        (void)fd_.reset();
        last_.reset();
    }

    bool open_or_revalidate(Clock::time_point now) {
        // Reopen the input if the VR layer has replaced the laser file.
        if (fd_ && now >= identity_check_) {
            struct stat opened{};
            struct stat current{};
            identity_check_ = now + 1s;

            if (::fstat(fd_.get(), &opened) != 0 || ::stat(path_.c_str(), &current) != 0 ||
                opened.st_dev != current.st_dev || opened.st_ino != current.st_ino) {
                close_file();
                retry_after_ = now + 250ms;
            }
        }

        if (!fd_ && now >= retry_after_) {
            retry_after_ = now + 250ms;
            fd_.reset(::open(path_.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW));

            if (!fd_)
                return false;

            struct stat opened{};

            if (::fstat(fd_.get(), &opened) != 0 || !S_ISREG(opened.st_mode) ||
                opened.st_size < static_cast<off_t>(sizeof(KatLaser))) {
                close_file();

                return false;
            }

            identity_check_ = now + 1s;
            last_.reset();
        }

        return static_cast<bool>(fd_);
    }

  public:
    explicit LaserReader(fs::path path) : path_(std::move(path)) {}

    ~LaserReader() {
        close_file();
    }

    LaserReader(const LaserReader&) = delete;
    LaserReader& operator=(const LaserReader&) = delete;

    std::optional<KatLaser> poll(Clock::time_point now) {
        if (!open_or_revalidate(now))
            return {};

        KatLaser event{};
        KatLaser confirm{};
        auto read_full = [this](KatLaser& value) {
            auto* bytes = reinterpret_cast<char*>(&value);
            size_t offset = 0;

            while (offset < sizeof(value)) {
                const ssize_t count = ::pread(fd_.get(), bytes + offset, sizeof(value) - offset,
                                              static_cast<off_t>(offset));

                if (count < 0 && errno == EINTR)
                    continue;

                if (count <= 0)
                    return false;

                offset += static_cast<size_t>(count);
            }

            return true;
        };

        if (!read_full(event) || !read_full(confirm)) {
            close_file();
            retry_after_ = now + 250ms;

            return {};
        }

        if (std::memcmp(&event, &confirm, sizeof(event)) != 0)
            return {};

        if (last_ == event.seq)
            return {};

        bool first = !last_.has_value();
        last_ = event.seq;

        if (first || !std::isfinite(event.x) || !std::isfinite(event.y))
            return {};

        return event;
    }
};

void write_text(const fs::path& path, const std::string& text) {
    fs::create_directories(path.parent_path());
    std::string temp = path.string() + ".tmp.XXXXXX";
    Fd fd(::mkstemp(temp.data()));
    require(static_cast<bool>(fd), "Cannot create HUD configuration temporary file");

    try {
        const int descriptor_flags = ::fcntl(fd.get(), F_GETFD);
        require(descriptor_flags >= 0 &&
                    ::fcntl(fd.get(), F_SETFD, descriptor_flags | FD_CLOEXEC) == 0,
                "Cannot set HUD configuration close-on-exec");
        struct stat old{};

        if (::stat(path.c_str(), &old) == 0) {
            require(::fchmod(fd.get(), old.st_mode & 0777) == 0,
                    "Cannot preserve HUD configuration permissions");
        } else
            require(errno == ENOENT, "Cannot inspect existing HUD configuration permissions");
        safety::write_all(fd.get(), std::as_bytes(std::span<const char>(text.data(), text.size())));
        const int close_result = fd.close();
        require(close_result == 0, "Cannot close HUD configuration temporary file");
        fs::rename(temp, path);
    } catch (...) {
        ::unlink(temp.c_str());

        throw;
    }
}

void ensure_conf(const fs::path& path) {
    if (fs::exists(path))
        return;

    write_text(path, "# katwalk wrist HUD - live-tunable while the game runs\n"
                     "hand = 0                  # 0=left  1=right\n"
                     "offset = 0.0, 0.02, 0.10  # panel origin in grip space, meters\n"
                     "rot = -90, 0, 0           # panel rotation in grip space, degrees\n"
                     "width = 0.13              # panel width in meters\n"
                     "face_show = 0.50\nface_hide = 0.30\nmax_dist = 0.65\n"
                     "hold = 6\nalways = 0\nlocked = 0\n");
}

double read_conf(const fs::path& path, const std::string& key, double fallback) {
    std::ifstream in(path);

    for (std::string line; std::getline(in, line);) {
        auto at = line.find('=');

        if (at == std::string::npos || trim(line.substr(0, at)) != key)
            continue;

        try {
            auto value = std::stod(line.substr(at + 1));

            return std::isfinite(value) ? value : fallback;
        } catch (const std::exception&) {
            return fallback;
        }
    }

    return fallback;
}

void write_conf(const fs::path& path, const std::string& key, const std::string& value) {
    std::ifstream in(path);
    require(static_cast<bool>(in), "Cannot read HUD configuration");
    std::string text;
    bool replaced = false;

    for (std::string line; std::getline(in, line);) {
        auto at = line.find('=');

        if (at != std::string::npos && trim(line.substr(0, at)) == key) {
            if (!replaced)
                text += key + " = " + value + "\n";

            replaced = true;
        } else
            text += line + "\n";
    }

    if (!replaced)
        text += key + " = " + value + "\n";

    write_text(path, text);
}

struct RendererCleanup {
    ~RendererCleanup() {
        renderer_shutdown();
    }
};

constexpr auto kTelemetryStaleAfter = 2s;

bool telemetry_stale(fs::file_time_type modified, fs::file_time_type now) {
    return now > modified && now - modified > kTelemetryStaleAfter;
}

Json stale_state(Json state) {
    if (field(state, "connected").is_boolean() && state["connected"].get<bool>()) {
        state["connected"] = false;
        state["status"] = "Telemetry stale";
        state["hr"] = nullptr;
        state.erase("calib");
    }

    return state;
}

Json read_state(const fs::path& path) {
    struct stat info{};
    if (!kat::safety::trusted_shared_parent(path.string()) ||
        ::lstat(path.c_str(), &info) != 0 || !kat::safety::owned_shared_file(info))
        return Json::object();
    try {
        auto state = read_json(path);

        if (!state.empty()) {
            if (field(state, "connected").is_boolean() && state["connected"].get<bool>()) {
                std::error_code ec;
                const auto modified = fs::last_write_time(path, ec);

                if (ec || telemetry_stale(modified, fs::file_time_type::clock::now()))
                    return stale_state(std::move(state));
            }

            return state;
        }
    } catch (const std::exception&) {
        return {{"connected", false}, {"status", "Invalid state file"}};
    }

    return {{"connected", false}, {"status", "katwalk UI not running"}};
}

bool inside(const KatLaser& event, double x0, double y0, double x1, double y1) {
    return event.x >= x0 && event.x <= x1 && event.y >= y0 && event.y <= y1;
}

struct Controls {
    int view = 0;
    bool locked = false;
    double dist = .65;

    void click(const KatLaser& event, Json& state, const fs::path& config, const fs::path& hud_conf,
               bool demo) {
        if (event.event != KATWALK_LASER_DOWN || event.button != KATWALK_BTN_TRIGGER ||
            !event.on_panel)
            return;

        for (int index = 0; index < layout::tab_count; ++index) {
            const double left = layout::tab_x(index);

            if (inside(event, left, layout::tab_top, left + layout::tab_width,
                       layout::tab_bottom)) {
                view = index;
                return;
            }
        }

        if (view != 2)
            return;

        if (inside(event, layout::control_left, layout::lock_top, layout::control_right,
                   layout::lock_bottom)) {
            locked = !locked;

            if (!demo)
                write_conf(hud_conf, "locked", locked ? "1" : "0");

            return;
        }

        const bool increase = event.x >= layout::plus_left;

        if (stepper_clicked(event, layout::speed_row)) {
            adjust_setting(state, config, demo, speed_setting, increase);
        } else if (stepper_clicked(event, layout::deadzone_row)) {
            adjust_setting(state, config, demo, deadzone_setting, increase);
        } else if (stepper_clicked(event, layout::distance_row)) {
            dist = round_to(std::clamp(dist + (increase ? .05 : -.05), .2, 1.5), 100);

            if (!demo)
                write_conf(hud_conf, "max_dist", std::to_string(dist));
        }
    }

  private:
    static bool stepper_clicked(const KatLaser& event, double top) {
        const double bottom = top + layout::stepper_height;

        return inside(event, layout::control_left, top, layout::minus_right, bottom) ||
               inside(event, layout::plus_left, top, layout::control_right, bottom);
    }

    struct Setting {
        const char* key;
        double increment;
        double fallback;
        double minimum;
        double maximum;
        double precision;
    };

    static constexpr Setting speed_setting{
        .key = "speed_multiplier",
        .increment = .05,
        .fallback = 1.,
        .minimum = .2,
        .maximum = 3.,
        .precision = 100.,
    };
    static constexpr Setting deadzone_setting{
        .key = "deadzone",
        .increment = 10.,
        .fallback = 60.,
        .minimum = 0.,
        .maximum = 300.,
        .precision = 1.,
    };

    static void adjust_setting(Json& state, const fs::path& config, bool demo,
                               const Setting& setting, bool increase) {
        const double delta = increase ? setting.increment : -setting.increment;
        double value;

        if (demo) {
            const auto& params = field(state, "params");
            value = std::clamp(number(params, setting.key, setting.fallback) + delta,
                               setting.minimum, setting.maximum);
            if (setting.precision != 1.)
                value = round_to(value, setting.precision);
        } else {
            const auto appid = string_field(state, "game_appid");
            value = adjust_profile_param(setting.key, delta, setting.minimum, setting.maximum,
                                         setting.precision, appid, config);
        }

        if (!state.contains("params") || !state["params"].is_object())
            state["params"] = Json::object();

        state["params"][setting.key] = value;
    }
};

void apply_native_recenter_display(Json& state) {
    const auto signed_angle = [](double angle) {
        double relative = std::fmod(angle + 180.0, 360.0);

        if (relative < 0.0)
            relative += 360.0;

        return round_to(relative - 180.0, 10.0);
    };
    // Heading is absolute body yaw. Subtract the runtime's saved calibration
    // offset so restarting the overlay does not change the displayed reference.
    if (field(state, "heading").is_number())
        state["heading"] = signed_angle(number(state, "heading") - number(state, "cal_offset"));

    if (field(state, "hmd_yaw").is_number()) {
        if (number(state, "recenter_seq") == 0.0)
            state["hmd_yaw"] = signed_angle(number(state, "hmd_yaw"));
        else if (field(state, "cal_hmd_offset").is_number())
            state["hmd_yaw"] =
                signed_angle(number(state, "hmd_yaw") - number(state, "cal_hmd_offset"));
        else
            state["hmd_yaw"] = nullptr; // no measured headset reference at recenter
    }
}

bool observe_recenter(const Json& state, std::optional<std::uint32_t>& previous) {
    const auto& connected = field(state, "connected");
    const auto& seq = field(state, "recenter_seq");

    if (!connected.is_boolean() || !connected.get<bool>() || !seq.is_number_integer()) {
        previous.reset();

        return false;
    }

    const double value = seq.get<double>();

    if (value < 0 || value > std::numeric_limits<std::uint32_t>::max()) {
        previous.reset();

        return false;
    }

    const auto current = static_cast<std::uint32_t>(value);
    const std::uint32_t delta = previous ? current - *previous : 0;
    previous = current;
    // A reset/restart is not a recenter. Modular difference also handles wrap.
    return delta != 0 && delta < (std::uint32_t{1} << 31);
}

Json signature(const Json& state, bool flash, const Controls& controls) {
    // Compare only displayed values to avoid uploading unchanged HUD frames.
    const auto& calib = field(state, "calib");

    if (calib.is_object())
        return Json{"calib", field(calib, "idx"), field(calib, "phase"),
                    static_cast<int>(number(calib, "rem"))};

    Json result = {controls.view, controls.locked, controls.dist, flash};

    for (const char* key :
         {"connected", "moving", "sprinting", "battery", "left_battery", "right_battery", "hr",
          "status", "footL", "footR", "groundedL", "groundedR", "cadence_spm", "fw"})
        result.push_back(field(state, key));

    for (const char* key : {"heading", "direction", "hmd_yaw", "speed"})
        result.push_back(
            field(state, key).is_number()
                ? Json(round_to(number(state, key), std::strcmp(key, "speed") == 0 ? 10. : 1.))
                : Json());

    Json stick = Json::array();

    if (field(state, "stick").is_array())
        for (const auto& v : state["stick"])
            if (v.is_number())
                stick.push_back(round_to(v.get<double>(), 100));

    result.push_back(stick);
    const auto& p = field(state, "params");
    result.push_back(round_to(number(p, "speed_multiplier", 1.), 100));
    result.push_back(number(p, "deadzone", 60.));

    return result;
}

struct TempDir {
    fs::path path;

    TempDir() {
        auto value = (fs::temp_directory_path() / "katwalk-hud-test-XXXXXX").string();
        require(::mkdtemp(value.data()) != nullptr, "Cannot create isolated HUD test directory");
        path = value;
    }

    ~TempDir() {
        std::error_code ec;
        fs::remove_all(path, ec);
    }
};

void test_demo_states() {
    double previous_seq = -1.;
    std::array<bool, 3> phases{};

    for (int i = 0; i < 120; ++i) {
        const auto demo = demo_state(i * .5);
        const double speed = number(demo, "speed");
        require(field(demo, "connected") == true && speed >= 0. && number(demo, "heading") >= 0. &&
                    number(demo, "heading") < 360. && field(demo, "moving") == Json(speed > .1) &&
                    field(demo, "sprinting") == Json(speed >= 6.),
                "demo state invariants");
        require(field(demo, "recenter_seq").is_number_integer() &&
                    number(demo, "recenter_seq") >= previous_seq,
                "demo recenter counter regressed");
        previous_seq = number(demo, "recenter_seq");
        phases[speed >= 6. ? 2 : speed > .1 ? 1 : 0] = true;
    }

    require(previous_seq > 0. &&
                std::all_of(phases.begin(), phases.end(), [](bool b) { return b; }),
            "demo must reach idle, walk, sprint and recenter");
    for (const auto& sample : {demo_state(0.), demo_state(8.), demo_state(12.),
                               Json{{"connected", true}, {"speed", 1.0}, {"moving", true}}})
        require(render(sample, false, 0, false, std::nullopt).size() == pixel_bytes,
                "demo and sparse optional fields render RGBA");
}

std::vector<uint8_t> test_hud_rendering(const Json& state) {
    std::array<std::vector<uint8_t>, 3> connected_views;
    std::array<std::vector<uint8_t>, 3> disconnected_views;

    for (int view = 0; view < 3; ++view) {
        connected_views[static_cast<size_t>(view)] =
            render(state, false, view, false, std::nullopt);
        disconnected_views[static_cast<size_t>(view)] =
            render({{"connected", false}, {"status", "katwalk UI not running"}}, false, view, false,
                   std::nullopt);
        require(connected_views[static_cast<size_t>(view)].size() == pixel_bytes &&
                    std::any_of(connected_views[static_cast<size_t>(view)].begin(),
                                connected_views[static_cast<size_t>(view)].end(),
                                [](auto b) { return b != 0; }),
                "connected HUD view render empty");
        require(disconnected_views[static_cast<size_t>(view)].size() == pixel_bytes &&
                    std::any_of(disconnected_views[static_cast<size_t>(view)].begin(),
                                disconnected_views[static_cast<size_t>(view)].end(),
                                [](auto b) { return b != 0; }),
                "disconnected HUD view render empty");
    }

    require(connected_views[0] != connected_views[1] && connected_views[1] != connected_views[2],
            "connected HUD views are not visually distinct");
    require(disconnected_views[0] != disconnected_views[1] &&
                disconnected_views[1] != disconnected_views[2],
            "disconnected HUD tabs are not visually distinct");
    const auto pixel_at = [](const std::vector<uint8_t>& rgba, int x, int y) {
        const auto offset = (static_cast<size_t>(y) * KATWALK_HUD_W + static_cast<size_t>(x)) * 4;

        return std::array<uint8_t, 4>{rgba[offset], rgba[offset + 1], rgba[offset + 2],
                                      rgba[offset + 3]};
    };
    require(pixel_at(connected_views[0], 256, 50) == std::array<uint8_t, 4>{12, 16, 25, 255},
            "HUD panel background RGBA changed");
    const auto border = pixel_at(connected_views[0], 1, 152);
    // Cairo stores 8-bit premultiplied RGB, then converts back to straight
    // alpha. At alpha 110, a single stored RGB step represents 255/110
    // straight-RGB steps. Allow that quantisation only, not alpha blending.
    require(border[3] == 110 && std::abs(int(border[0]) - 34) <= 3 &&
                std::abs(int(border[1]) - 211) <= 3 && std::abs(int(border[2]) - 238) <= 3,
            "HUD translucent cyan border RGBA changed");
    auto pixels = render(state, true, 0, false, std::nullopt);
    require(pixels.size() == pixel_bytes, "Recenter render size");
    require(pixels != connected_views[0], "Recenter flash did not change the dashboard");
    Json calibration_state = state;
    calibration_state["calib"] = {{"idx", 2},
                                  {"total", 5},
                                  {"prompt", "Walk at a comfortable pace"},
                                  {"sub", "Keep a natural, steady rhythm"},
                                  {"phase", "CAPTURE"},
                                  {"rem", 4.2},
                                  {"frac", 0.42},
                                  {"color", {52, 211, 153}}};
    const auto calibration_pixels = render(calibration_state, false, 0, false, std::nullopt);
    const auto calibration_other_view = render(calibration_state, false, 2, false, std::nullopt);
    require(calibration_pixels.size() == pixel_bytes && calibration_pixels != connected_views[0] &&
                calibration_pixels != pixels && calibration_pixels == calibration_other_view,
            "Calibration screen did not override the body views as required");

    return pixels;
}

void test_telemetry_freshness(const TempDir& tmp) {
    require(
        !telemetry_stale(fs::file_time_type::clock::now() - 1s, fs::file_time_type::clock::now()),
        "fresh telemetry was classified as stale");
    require(
        telemetry_stale(fs::file_time_type::clock::now() - 3s, fs::file_time_type::clock::now()),
        "stale telemetry was not detected");
    auto stale = stale_state({{"connected", true}, {"status", "Streaming"}, {"hr", 120}});
    require(!stale["connected"].get<bool>() && stale["status"] == "Telemetry stale" &&
                stale["hr"].is_null(),
            "stale telemetry did not fail closed");
    const auto state_path = tmp.path / "state.json";
    write_json(state_path, {{"connected", true}, {"status", "Streaming"}, {"hr", 120}});
    require(read_state(state_path)["connected"].get<bool>(), "fresh state file was marked stale");
    fs::last_write_time(state_path, fs::file_time_type::clock::now() - 3s);
    const auto stale_file_state = read_state(state_path);
    require(!stale_file_state["connected"].get<bool>() &&
                stale_file_state["status"] == "Telemetry stale",
            "stale state-file timestamp was not detected");
}

void test_recenter_display() {
    Json recentered = {{"heading", 179.0}, {"cal_offset", 179.0}, {"recenter_seq", 7}};
    apply_native_recenter_display(recentered);
    require(recentered["heading"].get<double>() == 0.0,
            "native recenter baseline did not zero body heading");
    Json wrapped = {{"heading", -179.0}, {"cal_offset", 179.0}, {"recenter_seq", 7}};
    apply_native_recenter_display(wrapped);
    require(wrapped["heading"].get<double>() == 2.0,
            "native recenter display did not wrap heading correctly");
    Json head = {{"heading", 20.0},
                 {"cal_offset", 20.0},
                 {"hmd_yaw", -179.0},
                 {"cal_hmd_offset", 179.0},
                 {"recenter_seq", 7}};
    apply_native_recenter_display(head);
    require(head["heading"] == 0.0 && head["hmd_yaw"] == 2.0,
            "HEAD and BODY use the same signed recenter frame");
    Json missing_head_reference = {
        {"hmd_yaw", 42.0}, {"cal_hmd_offset", nullptr}, {"recenter_seq", 7}};
    apply_native_recenter_display(missing_head_reference);
    require(missing_head_reference["hmd_yaw"].is_null(), "no invented headset recenter baseline");
    std::optional<std::uint32_t> observed;
    Json notification = {{"connected", true}, {"recenter_seq", 7}};
    require(!observe_recenter(notification, observed), "initial state must not toast");
    notification["recenter_seq"] = 8;
    require(observe_recenter(notification, observed) && !observe_recenter(notification, observed),
            "recenter toast once per advance");
    notification["connected"] = false;
    require(!observe_recenter(notification, observed), "disconnect must not toast");
    notification["connected"] = true;
    require(!observe_recenter(notification, observed), "reconnect must not replay toast");
    notification["recenter_seq"] = 0;
    require(!observe_recenter(notification, observed), "counter reset must not toast");
    Json half_turn = {{"heading", 179.0}, {"cal_offset", -1.0}, {"recenter_seq", 7}};
    apply_native_recenter_display(half_turn);
    require(half_turn["heading"].get<double>() == -180.0,
            "native recenter display did not preserve the -180° boundary");
    Json demo_recenter = demo_state(8.0);
    apply_native_recenter_display(demo_recenter);
    require(std::abs(number(demo_recenter, "heading") - 36.0) < 0.01,
            "demo recenter baseline does not match native display semantics");
}

void test_hud_publication(const TempDir& tmp, const std::vector<uint8_t>& pixels) {
    uint32_t published_seq = 0;
    {
        HudWriter writer(tmp.path);
        writer.publish(pixels);
        std::ifstream file(tmp.path / "hud", std::ios::binary);
        KatHud h{};
        file.read(reinterpret_cast<char*>(&h), sizeof(h));
        std::vector<uint8_t> actual(pixel_bytes);
        file.read(reinterpret_cast<char*>(actual.data()), actual.size());
        struct stat mapped{};
        require(::stat((tmp.path / "hud").c_str(), &mapped) == 0 &&
                    mapped.st_size == static_cast<off_t>(KATWALK_HUD_MAP_BYTES),
                "HUD mapping size does not match the OpenXR ABI");
        require(file.good() && h.seq_start == h.seq_end && h.visible && h.seq_start != 0 &&
                    h.w == KATWALK_HUD_W && h.h == KATWALK_HUD_H &&
                    h.anchor == KATWALK_ANCHOR_LEFT && std::abs(h.width_m - .13f) < 1e-6f &&
                    actual == pixels,
                "HUD ABI/frame fields or RGBA payload mismatch");
        constexpr std::array<float, 12> identity{1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0};
        require(std::equal(identity.begin(), identity.end(), h.transform),
                "HUD transform differs from the OpenXR identity transform");
        bool duplicate_rejected = false;

        try {
            HudWriter duplicate(tmp.path);
        } catch (const std::exception&) {
            duplicate_rejected = true;
        }

        require(duplicate_rejected, "second overlay instance acquired the HUD writer lock");
        published_seq = h.seq_start;

        require(::truncate((tmp.path / "hud").c_str(), 0) == 0,
                "Could not truncate live HUD fixture");
        writer.publish(pixels);

        std::ifstream restored(tmp.path / "hud", std::ios::binary);
        KatHud restored_header{};
        restored.read(reinterpret_cast<char*>(&restored_header), sizeof(restored_header));
        restored.read(reinterpret_cast<char*>(actual.data()), actual.size());
        require(restored.good() && restored_header.seq_start == restored_header.seq_end &&
                    restored_header.seq_start != published_seq && actual == pixels,
                "HUD did not recover after truncation");
        published_seq = restored_header.seq_start;
    }

    std::ifstream hidden(tmp.path / "hud", std::ios::binary);
    KatHud h{};
    hidden.read(reinterpret_cast<char*>(&h), sizeof(h));
    std::vector<uint8_t> hidden_pixels(pixel_bytes);
    hidden.read(reinterpret_cast<char*>(hidden_pixels.data()), hidden_pixels.size());
    require(hidden.good() && h.visible == 0 && h.seq_start == h.seq_end &&
                h.seq_start != published_seq && h.w == KATWALK_HUD_W && h.h == KATWALK_HUD_H &&
                std::all_of(hidden_pixels.begin(), hidden_pixels.end(),
                            [](uint8_t value) { return value == 0; }),
            "HUD was not hidden and cleared on shutdown");
}

void test_hud_settings(Json state, const fs::path& config, const fs::path& conf) {
    Controls controls;

    controls.view = 2;
    state["params"] = {{"speed_multiplier", 1.0}};
    state["game_appid"] = "123";
    controls.click({1, KATWALK_LASER_DOWN, KATWALK_BTN_TRIGGER, 465, 115, 1}, state, config, conf,
                   false);
    require(load_profile_params("123", config).at("speed_multiplier") == 1.05,
            "Game override not saved");
    require(load_profile_params("", config).at("speed_multiplier") == 1.0,
            "Game override modified default");
    controls.click({2, KATWALK_LASER_DOWN, KATWALK_BTN_TRIGGER, 400, 65, 1}, state, config, conf,
                   false);
    require(read_conf(conf, "locked", 0.) == 1., "Drag lock not saved");
}

void test_laser_reader(const TempDir& tmp) {
    auto write_event = [&](uint32_t seq) {
        KatLaser e{seq, KATWALK_LASER_DOWN, KATWALK_BTN_TRIGGER, 30, 270, 1};
        std::ofstream file(tmp.path / "laser", std::ios::binary);
        file.write(reinterpret_cast<const char*>(&e), sizeof(e));
    };
    LaserReader laser(tmp.path / "laser");
    const auto poll_at = Clock::now();
    write_event(1);
    require(!laser.poll(poll_at), "Stale laser event accepted");
    write_event(2);
    require(laser.poll(poll_at).has_value() && !laser.poll(poll_at),
            "Laser event not consumed once");
    write_event(3);
    require(laser.poll(poll_at).has_value(),
            "Persistent laser descriptor did not observe the next event");
    const auto replacement = tmp.path / "laser.replacement";
    {
        KatLaser event{1, KATWALK_LASER_DOWN, KATWALK_BTN_TRIGGER, 30, 270, 1};
        std::ofstream file(replacement, std::ios::binary);
        file.write(reinterpret_cast<const char*>(&event), sizeof(event));
    }
    fs::rename(replacement, tmp.path / "laser");
    require(!laser.poll(poll_at + 2s), "Replaced laser inode bypassed the reopen retry");
    require(!laser.poll(poll_at + 3s),
            "First event from a replacement laser session was not discarded");
    write_event(2);
    require(laser.poll(poll_at + 3s).has_value(),
            "Laser reader did not recover after inode replacement");
}

int self_test() {
    TempDir tmp;
    const auto conf = tmp.path / "hud.conf";
    const auto config = tmp.path / "config.json";

    require(!kPackageVersion.empty(), "HUD package version is empty");
    ensure_conf(conf);
    require(read_conf(conf, "max_dist", 0.) == .65, "HUD defaults changed");

    const auto state = demo_state(8.0);

    test_demo_states();
    const auto pixels = test_hud_rendering(state);
    test_telemetry_freshness(tmp);
    test_recenter_display();
    test_hud_publication(tmp, pixels);
    test_hud_settings(state, config, conf);
    test_laser_reader(tmp);

    std::cout
        << "Native HUD self-test: PASS (3 connected views, 3 disconnected views, calibration, "
           "recenter, stale telemetry, ABI, persistent laser, isolated configuration)\n";

    return 0;
}
} // namespace

namespace kat::hud {

int overlay_main(int argc, char** argv) {
    RendererCleanup renderer_cleanup;
    fs::path runtime = "/tmp/katwalk";
    fs::path config = config_dir();
    bool demo = false;

    for (int i = 1; i < argc; ++i) {
        std::string arg = argv[i];

        if (arg == "--help" || arg == "-h") {
            std::cout << "Usage: katwalk-overlay [--demo] [--runtime-dir DIR] [--config-dir DIR] "
                         "[--self-test]\n";

            return 0;
        }

        if (arg == "--self-test")
            return self_test();

        if (arg == "--demo")
            demo = true;
        else if (arg == "--runtime-dir" && i + 1 < argc)
            runtime = argv[++i];
        else if (arg == "--config-dir" && i + 1 < argc)
            config = argv[++i];
        else
            throw std::invalid_argument("Unknown or incomplete overlay option: " + arg);
    }

    std::signal(SIGINT, stop);
    std::signal(SIGTERM, stop);
    auto conf = config / "hud.conf";
    ensure_conf(conf);
    Controls controls;
    controls.locked = read_conf(conf, "locked", 0.) >= 1.;
    controls.dist = read_conf(conf, "max_dist", .65);
    HudWriter writer(runtime);
    LaserReader laser(runtime / "laser");
    const auto start = Clock::now();
    auto next = start;
    auto last_pub = start - 1s;
    auto flash_until = start;
    auto cursor_at = start - 1s;
    std::optional<std::uint32_t> last_seq;
    std::optional<std::array<float, 2>> cursor;
    Json last_signature;
    Json last_cursor;

    while (!stopping) {
        auto now = Clock::now();
        Json state = demo ? demo_state(std::chrono::duration<double>(now - start).count())
                          : read_state(runtime / "state.json");

        if (observe_recenter(state, last_seq))
            flash_until = now + 1600ms;

        if (!last_seq)
            flash_until = now;

        apply_native_recenter_display(state);

        if (auto event = laser.poll(now)) {
            if (event->on_panel) {
                cursor = std::array<float, 2>{event->x, event->y};
                cursor_at = now;
            }

            try {
                controls.click(*event, state, config / "config.json", conf, demo);
            } catch (const std::exception& error) {
                std::cerr << "HUD settings: " << error.what() << '\n';
            }
        }

        state["_dist"] = controls.dist;
        bool flashing = now < flash_until;

        if (now - cursor_at >= 400ms)
            cursor.reset();

        Json cursor_signature =
            cursor ? Json::array({std::floor((*cursor)[0] / 5), std::floor((*cursor)[1] / 5)})
                   : Json();
        auto state_signature = signature(state, flashing, controls);

        if (state_signature != last_signature ||
            (cursor_signature != last_cursor && now - last_pub >= 80ms)) {
            writer.publish(render(state, flashing, controls.view, controls.locked, cursor));
            last_signature = std::move(state_signature);
            last_cursor = std::move(cursor_signature);
            last_pub = now;
        }
        next += 16667us;

        if (next < Clock::now())
            next = Clock::now();

        std::this_thread::sleep_until(next);
    }

    return 0;
}
} // namespace kat::hud

int main(int argc, char** argv) {
    try {
        return kat::hud::overlay_main(argc, argv);
    } catch (const std::exception& error) {
        std::cerr << "katwalk-overlay: " << error.what() << '\n';

        return 1;
    }
}

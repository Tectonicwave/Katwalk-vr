#include "renderer.hpp"
#include "hud_layout.hpp"
#include "hud_state.hpp"

#include "cairo_compat.hpp"
#include "katwalk_shm.h"

#include <algorithm>
#include <cmath>
#include <iomanip>
#include <memory>
#include <numbers>
#include <sstream>

namespace {

namespace layout = kat::hud::layout;

using kat::Json;
using kat::hud::field;
using kat::hud::number;
using kat::hud::round_to;
using kat::hud::string_field;

constexpr int hud_width = KATWALK_HUD_W;
constexpr int hud_height = KATWALK_HUD_H;
constexpr double pi = std::numbers::pi;

struct Color {
    int r;
    int g;
    int b;
    int a = 255;
};

// Shared HUD palette.
constexpr Color background{12, 16, 25};
constexpr Color edge{34, 211, 238, 110};
constexpr Color cyan{34, 211, 238};
constexpr Color white{236, 244, 252};
constexpr Color muted{124, 140, 165};
constexpr Color green{52, 211, 153};
constexpr Color orange{251, 146, 60};
constexpr Color idle{108, 122, 146};
constexpr Color track{26, 34, 50};
constexpr Color red{248, 113, 113};
constexpr Color panel{20, 26, 38};
constexpr Color grid{34, 42, 60};

Color tint(Color color) {
    constexpr double strength = 0.2;

    return {static_cast<int>(std::round(background.r + (color.r - background.r) * strength)),
            static_cast<int>(std::round(background.g + (color.g - background.g) * strength)),
            static_cast<int>(std::round(background.b + (color.b - background.b) * strength))};
}

bool flag(const Json& state, const char* key) {
    const auto& value = field(state, key);

    return value.is_boolean() && value.get<bool>();
}

std::array<double, 2> vector_field(const Json& state, const char* key) {
    const auto& value = field(state, key);

    if (!value.is_array() || value.size() < 2 || !value[0].is_number() || !value[1].is_number()) {
        return {};
    }

    const double x = value[0].get<double>();
    const double y = value[1].get<double>();

    if (!std::isfinite(x) || !std::isfinite(y)) {
        return {};
    }

    return {x, y};
}

std::string format_number(double value, int places = 0, bool show_sign = false) {
    std::ostringstream text;

    if (show_sign) {
        text << std::showpos;
    }

    text << std::fixed << std::setprecision(places) << value;

    return text.str();
}

std::string format_angle(const Json& state, const char* key, const std::string& missing = "-") {
    return field(state, key).is_number() ? format_number(number(state, key)) + "°" : missing;
}

std::string format_foot(const std::array<double, 2>& foot) {
    return format_number(foot[0]) + " / " + format_number(foot[1]);
}

Color movement_color(const Json& state) {
    if (flag(state, "sprinting")) {
        return orange;
    }

    if (flag(state, "moving")) {
        return green;
    }

    return idle;
}

class Painter {
    std::vector<uint8_t> data_ = std::vector<uint8_t>(hud_width * hud_height * 4, 0);
    std::unique_ptr<cairo_surface_t, decltype(&cairo_surface_destroy)> surface_;
    std::unique_ptr<cairo_t, decltype(&cairo_destroy)> context_;

    cairo_t* context() const {
        return context_.get();
    }

    void set_color(Color color_value) {
        cairo_set_source_rgba(context(), color_value.r / 255., color_value.g / 255.,
                              color_value.b / 255., color_value.a / 255.);
    }

    void finish_shape(Color fill, std::optional<Color> outline, double line) {
        set_color(fill);

        if (outline) {
            cairo_fill_preserve(context());
            // Replace the border pixels to preserve their translucent alpha.
            // The default OVER operator would blend them into the opaque panel.
            constexpr int cairo_operator_source = 1;
            constexpr int cairo_operator_over = 2;
            cairo_set_operator(context(), cairo_operator_source);
            set_color(*outline);
            cairo_set_line_width(context(), line);
            cairo_stroke(context());
            cairo_set_operator(context(), cairo_operator_over);
        } else {
            cairo_fill(context());
        }
    }

    void set_font(double size) {
        cairo_select_font_face(context(), "DejaVu Sans", 0, 1);
        cairo_set_font_size(context(), size);
    }

  public:
    Painter()
        : surface_(cairo_image_surface_create_for_data(data_.data(), 0, hud_width, hud_height,
                                                       hud_width * 4),
                   cairo_surface_destroy),
          context_(cairo_create(surface_.get()), cairo_destroy) {
        if (cairo_surface_status(surface_.get()) || cairo_status(context())) {
            throw std::runtime_error("Cannot initialise Cairo HUD renderer");
        }
    }

    void rounded(double x0, double y0, double x1, double y1, double radius, Color fill,
                 std::optional<Color> outline = {}, double line = 1) {
        radius = std::max(0., std::min({radius, (x1 - x0) / 2, (y1 - y0) / 2}));
        cairo_new_path(context());

        if (radius == 0) {
            cairo_rectangle(context(), x0, y0, x1 - x0, y1 - y0);
        } else {
            cairo_arc(context(), x1 - radius, y0 + radius, radius, -pi / 2, 0);
            cairo_arc(context(), x1 - radius, y1 - radius, radius, 0, pi / 2);
            cairo_arc(context(), x0 + radius, y1 - radius, radius, pi / 2, pi);
            cairo_arc(context(), x0 + radius, y0 + radius, radius, pi, 3 * pi / 2);
            cairo_close_path(context());
        }

        finish_shape(fill, outline, line);
    }

    void line(double x0, double y0, double x1, double y1, Color color_value, double width = 1) {
        cairo_new_path(context());
        cairo_move_to(context(), x0, y0);
        cairo_line_to(context(), x1, y1);
        set_color(color_value);
        cairo_set_line_width(context(), width);
        cairo_stroke(context());
    }

    void circle(double x, double y, double r, Color color_value, std::optional<Color> outline = {},
                double width = 1) {
        cairo_new_path(context());
        cairo_arc(context(), x, y, r, 0, 2 * pi);
        finish_shape(color_value, outline, width);
    }

    void ring(double x, double y, double r, Color color_value, double width) {
        cairo_new_path(context());
        cairo_arc(context(), x, y, r, 0, 2 * pi);
        set_color(color_value);
        cairo_set_line_width(context(), width);
        cairo_stroke(context());
    }

    double width(const std::string& text, double size) {
        set_font(size);
        cairo_text_extents_t extents{};
        cairo_text_extents(context(), text.c_str(), &extents);

        return extents.x_advance;
    }

    void text(double x, double y, const std::string& value, double size, Color color_value,
              bool centered = false, double max_width = 0) {
        set_font(size);
        cairo_text_extents_t extents{};
        cairo_text_extents(context(), value.c_str(), &extents);

        if (max_width > 0 && extents.x_advance > max_width && extents.x_advance > 0) {
            set_font(size * max_width / extents.x_advance);
            cairo_text_extents(context(), value.c_str(), &extents);
        }

        if (centered) {
            x -= extents.x_advance / 2;
        }

        set_color(color_value);
        cairo_move_to(context(), x, y - extents.y_bearing + 2);
        cairo_show_text(context(), value.c_str());
    }

    std::vector<uint8_t> pixels() {
        if (cairo_status(context())) {
            throw std::runtime_error("Cairo HUD rendering failed");
        }

        cairo_surface_flush(surface_.get());
        std::vector<uint8_t> rgba(data_.size());
        // Cairo ARGB32 is little-endian BGRA with premultiplied alpha;
        // the existing OpenXR layer consumes straight RGBA.
        for (size_t i = 0; i < data_.size(); i += 4) {
            const unsigned alpha = data_[i + 3];
            const auto straight = [alpha](unsigned channel) {
                return static_cast<uint8_t>(
                    alpha ? std::min(255u, (channel * 255 + alpha / 2) / alpha) : 0);
            };
            rgba[i] = straight(data_[i + 2]);
            rgba[i + 1] = straight(data_[i + 1]);
            rgba[i + 2] = straight(data_[i]);
            rgba[i + 3] = static_cast<uint8_t>(alpha);
        }

        return rgba;
    }
};

void draw_input_pad(Painter& painter, double center_x, double x, double y, Color color,
                    const std::string& label, const std::string& subtitle, Color subtitle_color) {
    constexpr double center_y = 106;
    constexpr double half_size = 40;
    constexpr double travel = 34;

    painter.rounded(center_x - half_size, 66, center_x + half_size, 146, 0, panel, grid);
    painter.line(center_x, 66, center_x, 146, grid);
    painter.line(center_x - half_size, center_y, center_x + half_size, center_y, grid);

    const double marker_x = center_x + std::clamp(x, -1.0, 1.0) * travel;
    const double marker_y = center_y - std::clamp(y, -1.0, 1.0) * travel;
    painter.circle(marker_x, marker_y, 7, color, white);

    painter.text(center_x, 47, label, 14, muted, true);
    painter.text(center_x, 152, subtitle, 14, subtitle_color, true, 114);
}

void draw_heading(Painter& painter, double center_x, const Json& state) {
    constexpr double center_y = 106;

    painter.circle(center_x, center_y, 40, panel, grid);

    for (int degrees = 0; degrees < 360; degrees += 90) {
        const double radians = degrees * pi / 180;

        painter.line(center_x + 34 * std::sin(radians), center_y - 34 * std::cos(radians),
                     center_x + 40 * std::sin(radians), center_y - 40 * std::cos(radians), muted);
    }

    if (field(state, "heading").is_number()) {
        const double radians = number(state, "heading") * pi / 180;
        const double tip_x = center_x + 31 * std::sin(radians);
        const double tip_y = center_y - 31 * std::cos(radians);

        painter.line(center_x, center_y, tip_x, tip_y, cyan, 3);
        painter.circle(tip_x, tip_y, 4, cyan);
    }

    painter.circle(center_x, center_y, 3, white);
    painter.text(center_x, 47, "HEADING", 14, muted, true);
    painter.text(center_x, 152, format_angle(state, "heading"), 14, white, true);
}

struct DisplayEntry {
    const char* label;
    std::string value;
    Color color = white;
};

void draw_debug_view(Painter& painter, const Json& state) {
    const auto left = vector_field(state, "footL");
    const auto right = vector_field(state, "footR");
    const auto stick = vector_field(state, "stick");
    const bool left_grounded = flag(state, "groundedL");
    const bool right_grounded = flag(state, "groundedR");

    // Shoe readings use sensor units; the output stick is already normalized.
    draw_input_pad(painter, 76, left[0] / 1000, left[1] / 1000, left_grounded ? green : idle,
                   "FOOT L", format_foot(left), left_grounded ? green : muted);
    draw_input_pad(painter, 196, right[0] / 1000, right[1] / 1000, right_grounded ? green : idle,
                   "FOOT R", format_foot(right), right_grounded ? green : muted);

    draw_heading(painter, 316, state);

    draw_input_pad(painter, 436, stick[0], stick[1], movement_color(state), "OUTPUT",
                   format_number(stick[0], 2, true) + "," + format_number(stick[1], 2, true),
                   white);

    const Color head_color = field(state, "hmd_yaw").is_number() ? white : red;
    const std::array<DisplayEntry, 4> entries{
        {{"HEAD", format_angle(state, "hmd_yaw", "OFF"), head_color},
         {"BODY", format_angle(state, "heading")},
         {"MOVE", format_angle(state, "direction")},
         {"SPEED", format_number(number(state, "speed"), 1), movement_color(state)}}};

    for (std::size_t index = 0; index < entries.size(); ++index) {
        const double center_x = hud_width * (2 * index + 1) / 8.0;
        const auto& entry = entries[index];

        painter.text(center_x, 188, entry.label, 14, muted, true);
        painter.text(center_x, 206, entry.value, 22, entry.color, true);
    }
}

void draw_sensors_view(Painter& painter, const Json& state) {
    const auto left = vector_field(state, "footL");
    const auto right = vector_field(state, "footR");
    const auto stick = vector_field(state, "stick");

    std::string battery =
        field(state, "battery").is_number() ? format_number(number(state, "battery")) + "%" : "-";

    if (field(state, "fw").is_number()) {
        battery += "  fw V" + format_number(number(state, "fw"));
    }

    const std::array<DisplayEntry, 6> entries{
        {{"Heading", format_angle(state, "heading")},
         {"Cadence", format_number(number(state, "cadence_spm")) + " spm"},
         {"Foot L", format_foot(left), flag(state, "groundedL") ? green : white},
         {"Foot R", format_foot(right), flag(state, "groundedR") ? green : white},
         {"Stick", format_number(stick[0], 2, true) + ", " + format_number(stick[1], 2, true)},
         {"Battery", battery}}};

    for (std::size_t index = 0; index < entries.size(); ++index) {
        const double y = 50 + index * 33;
        const auto& entry = entries[index];

        painter.text(28, y, entry.label, 14, muted);
        painter.text(188, y, entry.value, 22, entry.color, false, 300);
    }
}

void draw_pill(Painter& painter, double left, double top, double right, double bottom,
               const std::string& label, Color color, bool filled) {
    painter.rounded(left, top, right, bottom, 12, filled ? tint(color) : panel, color, 2);
    painter.text((left + right) / 2, (top + bottom) / 2 - 12, label, 23, color, true,
                 right - left - 8);
}

void draw_stepper(Painter& painter, double y, const std::string& label, const std::string& value) {
    painter.text(30, y + 7, label, 22, white);
    draw_pill(painter, layout::control_left, y, layout::minus_right, y + layout::stepper_height,
              "–", muted, false);
    draw_pill(painter, layout::plus_left, y, layout::control_right, y + layout::stepper_height, "+",
              muted, false);
    painter.text(394, y + 5, value, 23, white, true, 94);
}

void draw_setup_view(Painter& painter, const Json& state, bool locked) {
    painter.text(30, 56, "Drag lock", 22, white);
    draw_pill(painter, layout::control_left, layout::lock_top, layout::control_right,
              layout::lock_bottom, locked ? "LOCKED" : "UNLOCKED", locked ? orange : green, true);

    const auto& params = field(state, "params");

    draw_stepper(painter, layout::speed_row, "Speed ×",
                 format_number(number(params, "speed_multiplier", 1), 2));
    draw_stepper(painter, layout::deadzone_row, "Deadzone",
                 format_number(number(params, "deadzone", 60)));
    draw_stepper(painter, layout::distance_row, "Hide dist",
                 format_number(number(state, "_dist", 0.65), 2) + "m");
}

Color calibration_color(const Json& calibration) {
    const auto& color = field(calibration, "color");

    if (!color.is_array() || color.size() < 3 || !color[0].is_number() || !color[1].is_number() ||
        !color[2].is_number()) {
        return green;
    }

    return {std::clamp(color[0].get<int>(), 0, 255), std::clamp(color[1].get<int>(), 0, 255),
            std::clamp(color[2].get<int>(), 0, 255)};
}

void draw_calibration(Painter& painter, const Json& calibration) {
    const Color color = calibration_color(calibration);
    const std::string progress = format_number(number(calibration, "idx")) + " / " +
                                 format_number(number(calibration, "total"));
    const std::string remaining = format_number(std::floor(number(calibration, "rem")) + 1) + "s";

    painter.text(hud_width / 2, 54, "CALIBRATION   " + progress, 14, muted, true);
    painter.text(hud_width / 2, 86, string_field(calibration, "prompt"), 30, white, true, 460);
    painter.text(hud_width / 2, 130, string_field(calibration, "sub"), 14, muted, true, 460);
    painter.text(hud_width / 2, 160, string_field(calibration, "phase") + "   -   " + remaining, 23,
                 color, true);

    painter.rounded(60, 206, hud_width - 60, 216, 5, track);

    const double fraction = std::clamp(number(calibration, "frac"), 0.0, 1.0);

    if (fraction > 0) {
        painter.rounded(60, 206, 60 + (hud_width - 120) * fraction, 216, 5, color);
    }

    draw_pill(painter, 181, 252, 331, 294, "CANCEL", red, false);
}

void draw_header(Painter& painter, const Json& state) {
    painter.rounded(1, 1, hud_width - 2, hud_height - 2, 24, background, edge, 2);

    painter.text(24, 15, "katwalk", 14, muted);
    const double name_end = 24 + painter.width("katwalk", 14);
    painter.text(name_end, 15, "-linux", 14, cyan);
    painter.text(30 + painter.width("katwalk-linux", 14), 15,
                 "v" + std::string(kat::hud::kPackageVersion), 14, {90, 100, 120});

    double indicator_x = hud_width - 32;
    const double heart_rate = number(state, "hr");

    if (heart_rate > 0) {
        const std::string label = format_number(heart_rate) + " bpm";
        const double label_width = painter.width(label, 14);

        painter.text(hud_width - 24 - label_width, 15, label, 14, white);
        indicator_x = hud_width - 24 - label_width - 16;
    }

    painter.circle(indicator_x + 4.5, 20.5, 4.5, flag(state, "connected") ? green : red);
    painter.line(20, 37, hud_width - 20, 37, {255, 255, 255, 20});
}

void draw_recenter_notice(Painter& painter) {
    const double label_width = painter.width("RECENTERED", 30);

    painter.rounded((hud_width - label_width) / 2 - 28, 104, (hud_width + label_width) / 2 + 28,
                    158, 27, green);
    painter.text(hud_width / 2, 112, "RECENTERED", 30, {7, 18, 14}, true);
}

void draw_tabs(Painter& painter, int view) {
    constexpr std::array labels{"DEBUG", "SENSORS", "SETUP"};

    for (int index = 0; index < layout::tab_count; ++index) {
        const double left = layout::tab_x(index);
        const bool active = index == view;
        const Color fill = active ? tint(cyan) : panel;
        const Color border = active ? cyan : Color{40, 50, 70};

        painter.rounded(left, layout::tab_top, left + layout::tab_width, layout::tab_bottom, 10,
                        fill, border, active ? 2 : 1);
        painter.text(left + layout::tab_width / 2, 259, labels[index], 23, active ? cyan : muted,
                     true, layout::tab_width - 12);
    }
}

// Demo playback: stand, accelerate, run, slow down, then stand again.
double demo_speed(double cycle) {
    if (cycle < 3) {
        return 0;
    }

    if (cycle < 10) {
        return (cycle - 3) / 7 * 7.8;
    }

    if (cycle < 14) {
        return 7.8;
    }

    if (cycle < 20) {
        return 7.8 * (1 - (cycle - 14) / 6);
    }

    return 0;
}

} // namespace

void kat::hud::renderer_shutdown() noexcept {
    // Called at process exit, after all Cairo contexts have been destroyed.
    cairo_debug_reset_static_data();
}

std::vector<uint8_t> kat::hud::render(const Json& state, bool flash, int view, bool locked,
                                      std::optional<std::array<float, 2>> cursor) {
    Painter painter;
    draw_header(painter, state);

    // Calibration replaces the normal view and navigation controls.
    const auto& calibration = field(state, "calib");

    if (calibration.is_object()) {
        draw_calibration(painter, calibration);

        return painter.pixels();
    }

    if (flash) {
        draw_recenter_notice(painter);
    } else if (!flag(state, "connected")) {
        painter.text(hud_width / 2, 130, string_field(state, "status", "disconnected"), 22, muted,
                     true, hud_width - 44);
    } else {
        switch (view) {
        case 1:
            draw_sensors_view(painter, state);
            break;
        case 2:
            draw_setup_view(painter, state, locked);
            break;
        default:
            draw_debug_view(painter, state);
            break;
        }
    }

    draw_tabs(painter, view);

    if (cursor) {
        painter.ring((*cursor)[0], (*cursor)[1], 6, cyan, 2);
        painter.circle((*cursor)[0], (*cursor)[1], 2, {255, 255, 255});
    }

    return painter.pixels();
}

kat::Json kat::hud::demo_state(double seconds) {
    const double t = std::max(0.0, seconds);
    const double cycle = std::fmod(t, 22.0);
    const double speed = std::max(0.0, demo_speed(cycle));
    const bool moving = speed > 0.1;
    const double heading = round_to(std::fmod(t * 18, 360.0), 10.0);
    const int recenter_seq = static_cast<int>((t + 4.0) / 10.0);
    const double cal_offset =
        recenter_seq > 0 ? std::fmod((recenter_seq * 10.0 - 4.0) * 18.0, 360.0) : 0.0;

    return {{"connected", true},
            {"status", "demo"},
            {"speed", round_to(speed, 100)},
            {"moving", moving},
            {"sprinting", speed >= 6},
            {"cadence_spm", moving ? int(std::round(40 + speed * 16)) : 0},
            {"heading", heading},
            {"direction", heading},
            {"stick",
             {round_to(std::sin(t * .8) * speed / 8, 100),
              round_to(std::cos(t * .8) * speed / 8, 100)}},
            {"footL", {int(std::round(320 * std::sin(t * 4))), int(std::round(700 * speed / 8))}},
            {"footR", {int(std::round(-320 * std::sin(t * 4))), int(std::round(700 * speed / 8))}},
            {"groundedL", moving && int(t * 2) % 2 == 0},
            {"groundedR", moving && int(t * 2) % 2 == 1},
            {"battery", 82},
            {"fw", 5},
            {"params", {{"sprint_threshold", 6.0}}},
            {"recenter_seq", recenter_seq},
            {"cal_offset", cal_offset},
            {"hr", int(std::round(72 + speed * 7))}};
}

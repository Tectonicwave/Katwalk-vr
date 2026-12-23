#include "daemon_core.hpp"

#include <algorithm>
#include <cmath>

namespace kat {

// Receiver packet layout, after alignment to kFrameHeader.
static constexpr std::uint8_t motion_report = 0x30;
static constexpr std::uint8_t status_report = 0x32;
static constexpr std::uint8_t accessory_report = 0x40;
static constexpr std::uint8_t receiver_info_report = 0x05;

static constexpr int direction_role = 1;
static constexpr int left_foot_role = 2;
static constexpr int right_foot_role = 3;

static constexpr std::size_t accessory_offset = 3;
static constexpr std::size_t type_offset = 5;
static constexpr std::size_t slot_offset = 6;
static constexpr std::size_t payload_offset = 7;
static constexpr std::size_t heart_rate_offset = 9;
static constexpr std::size_t seat_contact_offset = 9;
static constexpr std::size_t seat_battery_offset = 8;
static constexpr std::size_t status_battery_offset = 10;
static constexpr std::size_t status_firmware_offset = 11;
static constexpr std::size_t foot_x_offset = 21;
static constexpr std::size_t foot_y_offset = 23;
static constexpr std::size_t direction_button_offset = 25;

static constexpr std::uint8_t armband_subtype = 0x00;
static constexpr std::uint8_t seat_subtype = 0x05;
static constexpr std::uint8_t seat_battery_status = 0x02;
static constexpr std::uint8_t shoe_position_mode = 0x01;
static constexpr std::uint8_t recenter_button_mask = 0x80;
static constexpr std::size_t shoe_idle_offset = 9;
static constexpr std::array<std::uint8_t, 2> shoe_idle_marker{0x4e, 0x20};
static constexpr std::size_t shoe_optical_quality_offset = 26;
static constexpr std::size_t shoe_optical_present_size = 27;
static constexpr double quaternion_scale = 16384.0;
static constexpr double minimum_quaternion_norm_squared = 0.81;
static constexpr double maximum_quaternion_norm_squared = 1.21;

bool valid_quaternion(const std::array<double, 4>& quaternion) {
    double norm_squared = 0.0;

    for (double value : quaternion) {
        if (!std::isfinite(value))
            return false;

        norm_squared += value * value;
    }

    return norm_squared >= minimum_quaternion_norm_squared &&
           norm_squared <= maximum_quaternion_norm_squared;
}

static std::uint16_t read_u16_le(const std::uint8_t* p) {
    return static_cast<std::uint16_t>(p[0]) |
           static_cast<std::uint16_t>(static_cast<std::uint16_t>(p[1]) << 8);
}

std::span<const std::uint8_t> align_frame(std::span<const std::uint8_t> bytes) {
    const auto found =
        std::search(bytes.begin(), bytes.end(), kFrameHeader.begin(), kFrameHeader.end());

    if (found == bytes.end())
        return bytes;

    return bytes.subspan(static_cast<std::size_t>(found - bytes.begin()));
}

void SensorDecoder::reset() {
    slots_.fill(std::nullopt);
    direction_button_.reset();
}

SensorFrame SensorDecoder::parse(std::span<const std::uint8_t> input, bool retain_raw) {
    SensorFrame frame;
    const auto bytes = align_frame(input);

    if (retain_raw)
        frame.raw.assign(bytes.begin(), bytes.end());

    if (bytes.size() <= payload_offset ||
        !std::equal(kFrameHeader.begin(), kFrameHeader.end(), bytes.begin()))
        return frame;

    frame.type = bytes[type_offset];
    frame.subtype = bytes[slot_offset];
    const auto type = bytes[type_offset];
    const auto slot = static_cast<std::size_t>(bytes[slot_offset]);

    if (type == accessory_report && bytes[accessory_offset] == armband_subtype &&
        bytes.size() > heart_rate_offset) {
        frame.kind = "armband";
        frame.battery = static_cast<int>(bytes[payload_offset]);
        frame.heart_rate = static_cast<int>(bytes[heart_rate_offset]);

        return frame;
    }

    if (type == accessory_report && bytes[accessory_offset] == seat_subtype &&
        bytes.size() > seat_contact_offset) {
        frame.kind = "seat";
        frame.contact = bytes[seat_contact_offset] != 0;

        if (bytes[payload_offset] == seat_battery_status)
            frame.battery =
                static_cast<int>(std::nearbyint(bytes[seat_battery_offset] / 4.0 + 15.0));

        return frame;
    }

    if (type == receiver_info_report) {
        frame.kind = "receiver_info";
        frame.firmware = static_cast<int>(bytes[payload_offset]);

        return frame;
    }

    if (slot >= slots_.size()) {
        frame.kind = "other";

        return frame;
    }

    // Status packets establish the sensor role for each receiver slot.
    if (type == status_report && bytes.size() > status_firmware_offset) {
        const int role = bytes[payload_offset];

        if (role < direction_role || role > right_foot_role) {
            frame.kind = "other";

            return frame;
        }

        const auto previous = slots_[slot];
        frame.changed = previous != role;

        if (frame.changed && (role == direction_role || previous == direction_role))
            direction_button_.reset();

        for (std::size_t i = 0; i < slots_.size(); ++i) {
            if (i != slot && slots_[i] == role)
                slots_[i].reset();
        }

        slots_[slot] = role;
        frame.role = role;
        switch (role) {
        case direction_role:
            frame.kind = "status_direction";
            break;
        case left_foot_role:
            frame.kind = "status_left";
            break;
        case right_foot_role:
            frame.kind = "status_right";
            break;
        }

        if (bytes[status_battery_offset] <= 100)
            frame.battery = static_cast<int>(bytes[status_battery_offset]);

        frame.firmware = static_cast<int>(bytes[status_firmware_offset]);

        return frame;
    }

    // Motion packets are usable only after their slot has been identified.
    if (type != motion_report || !slots_[slot]) {
        frame.kind = "other";

        return frame;
    }

    const int role = *slots_[slot];
    frame.role = role;

    if (role == direction_role && bytes.size() >= payload_offset + 4 * sizeof(std::int16_t)) {
        std::array<double, 4> quat{};

        for (std::size_t i = 0; i < quat.size(); ++i) {
            const auto raw = static_cast<std::int16_t>(
                read_u16_le(bytes.data() + payload_offset + i * sizeof(std::int16_t)));
            quat[i] = static_cast<double>(raw) / quaternion_scale;
        }

        frame.kind = "body";
        frame.quat = quat;

        if (valid_quaternion(quat) && bytes.size() > direction_button_offset) {
            const bool down = (bytes[direction_button_offset] & recenter_button_mask) != 0;
            const auto previous = direction_button_;
            direction_button_ = down;
            // A button already held at startup must not trigger recentering.
            frame.recenter = down && previous.has_value() && !*previous;
        }

        return frame;
    }

    if ((role == left_foot_role || role == right_foot_role) &&
        bytes.size() >= foot_y_offset + sizeof(std::int16_t)) {
        frame.kind = role == left_foot_role ? "foot_left" : "foot_right";

        if (bytes[payload_offset] == shoe_position_mode) {
            const auto x = static_cast<std::int16_t>(read_u16_le(bytes.data() + foot_x_offset));
            const auto y = static_cast<std::int16_t>(read_u16_le(bytes.data() + foot_y_offset));
            frame.foot = std::make_pair(x, y);
        }

        frame.idle = std::equal(shoe_idle_marker.begin(), shoe_idle_marker.end(),
                                bytes.begin() + shoe_idle_offset);

        // Optical quality is the trailing byte of the full position report; the
        // metadata word shares the idle marker slot (bytes 9-10, little-endian).
        if (bytes.size() >= shoe_optical_present_size) {
            frame.optical_present = true;
            frame.optical_quality = bytes[shoe_optical_quality_offset];
            frame.optical_metadata =
                static_cast<std::int16_t>(read_u16_le(bytes.data() + shoe_idle_offset));
        }

        return frame;
    }

    frame.kind = "other";

    return frame;
}

} // namespace kat

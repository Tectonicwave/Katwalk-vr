#pragma once

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <exception>
#include <initializer_list>
#include <stdexcept>
#include <vector>

namespace kat::vibration_protocol {

using Bytes = std::vector<std::uint8_t>;
inline constexpr std::size_t payload_bytes = 32;
inline constexpr std::size_t report_id_bytes = 1;
using OutputReport = std::array<std::uint8_t, payload_bytes + report_id_bytes>;

inline constexpr std::array<std::uint8_t, 5> header{0x1f, 0x55, 0xaa, 0x00, 0x00};

inline Bytes command(std::initializer_list<std::uint8_t> suffix) {
    Bytes result;
    result.reserve(header.size() + suffix.size());

    for (const auto byte : header)
        result.push_back(byte);

    for (const auto byte : suffix)
        result.push_back(byte);

    return result;
}

// Construct immutable commands on first use to avoid initialization-order dependencies.
inline const std::array<Bytes, 4>& init_commands() {
    static const std::array<Bytes, 4> value{command({0x31}), command({0x05}), command({0x21}),
                                            command({0x31})};
    return value;
}

inline const Bytes& poll_command() {
    static const Bytes value = command({0x30});

    return value;
}

inline const Bytes& level_one_command() {
    static const Bytes value = command({0xa1, 0x00, 0x02, 0x00, 0xa6});

    return value;
}

inline const Bytes& level_five_command() {
    static const Bytes value = command({0xa1, 0x00, 0x02, 0x03, 0x41});

    return value;
}

inline const Bytes& motor_off_command() {
    static const Bytes value = command({0xa1, 0x00, 0x02, 0x00, 0x00});

    return value;
}

inline const Bytes& sleep_command() {
    static const Bytes value = command({0xa0, 0x00, 0x02, 0x00, 0x00});

    return value;
}

inline const Bytes& stop_stream_command() {
    static const Bytes value = command({0x31});

    return value;
}

inline const Bytes& level_command(int level) {
    if (level == 1)
        return level_one_command();

    if (level == 5)
        return level_five_command();

    throw std::invalid_argument("documented vibration levels are 1 and 5 only");
}

// Linux hidraw output reports have a leading report ID and a fixed 32-byte
// payload. This pure encoder is shared by dry-run output and live writes.
inline OutputReport report(const Bytes& payload) {
    if (payload.size() > payload_bytes)
        throw std::invalid_argument("HID payload exceeds 32 bytes");

    OutputReport result{};
    std::copy(payload.begin(), payload.end(), result.begin() + report_id_bytes);

    return result;
}

// Receiver framing from the USBPcap captures in docs/PLUSE-PROTOCOL.md:
// fixed 32-byte frame, header at offset 0, receiver reserved bytes 3-4 zero,
// type 0x30/0x32 and sensor subtype 0..2. Reject partial, padded, shifted or
// unknown frames instead of treating a marker embedded in arbitrary bytes as
// proof that the receiver is streaming.
inline bool is_stream_report(const Bytes& raw) {
    constexpr std::size_t sync_bytes = 3;
    constexpr std::size_t first_reserved_offset = 3;
    constexpr std::size_t second_reserved_offset = 4;
    constexpr std::size_t type_offset = 5;
    constexpr std::size_t subtype_offset = 6;
    constexpr std::uint8_t last_sensor_subtype = 0x02;
    constexpr std::uint8_t motion_type = 0x30;
    constexpr std::uint8_t status_type = 0x32;

    if (raw.size() != payload_bytes ||
        !std::equal(header.begin(), header.begin() + sync_bytes, raw.begin()) ||
        raw[first_reserved_offset] != 0x00 || raw[second_reserved_offset] != 0x00 ||
        raw[subtype_offset] > last_sensor_subtype)
        return false;

    return raw[type_offset] == motion_type || raw[type_offset] == status_type;
}

// Callback-driven pulse logic keeps the command sequence testable without a
// receiver. The documented OFF command is attempted after either activation
// or wait failure; invalid levels are rejected before the first callback.
template <class Send, class Wait>
inline void pulse(Send&& send, Wait&& wait, double duration_seconds, int level) {
    const Bytes& activation = level_command(level);
    std::exception_ptr failure;

    try {
        send(activation);
        wait(duration_seconds);
    } catch (...) {
        failure = std::current_exception();
    }

    try {
        send(motor_off_command());
    } catch (...) {
        if (failure)
            throw std::runtime_error("pulse failed and motor-off write also failed");

        throw;
    }

    if (failure)
        std::rethrow_exception(failure);
}

} // namespace kat::vibration_protocol

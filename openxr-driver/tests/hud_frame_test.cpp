#include "hud_frame_reader.hpp"

#include <array>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

void require(bool condition, const char* message) {
    if (!condition)
        throw std::runtime_error(message);
}

using Fd = kat::safety::UniqueFd;

std::string temporary_path(const char* pattern, Fd& fd) {
    std::vector<char> name(pattern, pattern + std::strlen(pattern) + 1);
    const int raw = ::mkstemp(name.data());
    if (raw < 0)
        throw std::runtime_error("mkstemp failed");

    fd.reset(raw);

    return name.data();
}

void size_file(int fd) {
    require(::ftruncate(fd, static_cast<off_t>(KATWALK_HUD_MAP_BYTES)) == 0, "size HUD test file");
}

void write_header(int fd, const KatHud& header) {
    kat::safety::pwrite_frame_once(fd, std::as_bytes(std::span(&header, 1)), 0);
}

void write_pixels(int fd, const std::vector<std::uint8_t>& pixels) {
    kat::safety::pwrite_frame_once(fd, std::as_bytes(std::span<const std::uint8_t>(pixels)),
                                   static_cast<off_t>(sizeof(KatHud)));
}

KatHud make_header(std::uint32_t sequence, std::uint32_t end_sequence) {
    KatHud header{};
    header.seq_start = sequence;
    header.w = KATWALK_HUD_W;
    header.h = KATWALK_HUD_H;
    header.visible = 1;
    header.seq_end = end_sequence;

    return header;
}

void write_frame(int fd, std::uint32_t sequence, std::uint8_t pixel) {
    std::vector<std::uint8_t> pixels(KATWALK_HUD_BYTES, pixel);
    write_header(fd, make_header(sequence, sequence - 1));
    write_pixels(fd, pixels);
    write_header(fd, make_header(sequence, sequence));
}

void test_snapshot_and_torn_frame_rejection() {
    Fd file;
    const auto path = temporary_path("/tmp/katwalk-hud-frame-XXXXXX", file);
    size_file(file.get());
    write_frame(file.get(), 1, 0x11);

    kat::HudFrameReader reader(path);
    std::vector<std::byte> pixels(KATWALK_HUD_BYTES);
    std::uint32_t sequence = 0;
    const auto start = std::chrono::steady_clock::time_point{} + std::chrono::seconds(1);
    require(reader.read_new_frame(pixels, sequence, start), "initial complete HUD frame is read");
    require(sequence == 1 && pixels.front() == std::byte{0x11} && pixels.back() == std::byte{0x11},
            "initial snapshot preserves sequence and pixels");
    require(!reader.read_new_frame(pixels, sequence, start),
            "unchanged sequence is not republished");

    write_header(file.get(), make_header(2, 1));
    std::vector<std::uint8_t> torn_pixels(KATWALK_HUD_BYTES, 0x22);
    write_pixels(file.get(), torn_pixels);
    require(!reader.read_new_frame(pixels, sequence, start + std::chrono::milliseconds(10)),
            "in-progress header is rejected");

    write_header(file.get(), make_header(2, 2));
    require(reader.read_new_frame(pixels, sequence, start + std::chrono::milliseconds(20)),
            "completed frame becomes visible after seq_end is committed");
    require(sequence == 2 && pixels.front() == std::byte{0x22} && pixels.back() == std::byte{0x22},
            "completed snapshot contains the new pixels");

    require(::ftruncate(file.get(), 0) == 0, "truncate open HUD file");
    require(!reader.read_new_frame(pixels, sequence, start + std::chrono::seconds(2)),
            "truncated HUD file is rejected without touching an mmap");
    size_file(file.get());
    write_frame(file.get(), 3, 0x33);
    require(reader.read_new_frame(pixels, sequence, start + std::chrono::seconds(3)),
            "reader reopens the restored file after truncation");
    require(sequence == 3 && pixels.front() == std::byte{0x33},
            "reopened snapshot contains the restored frame");

    require(::unlink(path.c_str()) == 0, "remove HUD test file");
}

void test_atomic_path_replacement_reopens_new_inode() {
    Fd original;
    const auto path = temporary_path("/tmp/katwalk-hud-replace-XXXXXX", original);
    size_file(original.get());
    write_frame(original.get(), 4, 0x44);

    kat::HudFrameReader reader(path);
    std::vector<std::byte> pixels(KATWALK_HUD_BYTES);
    std::uint32_t sequence = 0;
    const auto start = std::chrono::steady_clock::time_point{} + std::chrono::seconds(10);
    require(reader.read_new_frame(pixels, sequence, start), "reader attaches to original inode");

    Fd replacement;
    const auto replacement_path = temporary_path("/tmp/katwalk-hud-new-XXXXXX", replacement);
    size_file(replacement.get());
    write_frame(replacement.get(), 5, 0x55);
    require(::rename(replacement_path.c_str(), path.c_str()) == 0, "atomically replace HUD path");

    require(!reader.read_new_frame(pixels, sequence, start + std::chrono::seconds(2)),
            "path identity change detaches the old descriptor");
    require(reader.read_new_frame(pixels, sequence, start + std::chrono::seconds(3)),
            "reader reopens the replacement inode");
    require(sequence == 5 && pixels.front() == std::byte{0x55},
            "replacement inode supplies the new frame");

    reader.close();
    require(::unlink(path.c_str()) == 0, "remove replacement HUD file");
}

} // namespace

void test_untrusted_hud_files_are_rejected() {
    Fd file;
    const auto path = temporary_path("/tmp/katwalk-hud-untrusted-XXXXXX", file);
    size_file(file.get());
    write_frame(file.get(), 1, 0x33);
    require(::chmod(path.c_str(), 0666) == 0, "make HUD file group writable");
    kat::HudFrameReader untrusted(path);
    std::vector<std::byte> pixels(KATWALK_HUD_BYTES);
    std::uint32_t sequence = 0;
    const auto start = std::chrono::steady_clock::time_point{} + std::chrono::seconds(1);
    require(!untrusted.read_new_frame(pixels, sequence, start),
            "untrusted HUD file mode is rejected");
    require(::chmod(path.c_str(), 0600) == 0, "restore HUD file mode");
    kat::HudFrameReader trusted(path);
    require(trusted.read_new_frame(pixels, sequence, start), "owned HUD file is accepted");
}

int main() {
    try {
        test_untrusted_hud_files_are_rejected();
        test_snapshot_and_torn_frame_rejection();
        test_atomic_path_replacement_reopens_new_inode();
        std::cout << "OpenXR HUD input: stable snapshots, torn-frame rejection, truncation and "
                     "inode replacement PASS\n";
        return 0;
    } catch (const std::exception& error) {
        std::cerr << "OpenXR HUD input: FAIL: " << error.what() << '\n';
        return 1;
    }
}

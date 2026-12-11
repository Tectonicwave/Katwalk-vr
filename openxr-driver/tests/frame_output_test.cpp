#include "frame_output.hpp"
#include "katwalk_shm.h"

#include <cassert>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>

namespace fs = std::filesystem;

namespace {

struct TempDirectory {
    fs::path path;

    TempDirectory() {
        char name[] = "/tmp/katwalk-frame-output-XXXXXX";
        const auto* created = ::mkdtemp(name);
        assert(created);
        path = created;
    }

    ~TempDirectory() {
        std::error_code error;
        fs::remove_all(path, error);
    }
};

template <typename Frame> Frame read_frame(const fs::path& path) {
    kat::safety::UniqueFd file(::open(path.c_str(), O_RDONLY | O_CLOEXEC));
    assert(file);

    Frame frame{};
    kat::safety::pread_exact(file.get(), std::as_writable_bytes(std::span(&frame, 1)), 0);

    return frame;
}

void test_laser_recovery(const fs::path& directory) {
    kat::FrameOutput<KatLaser> output(directory.string(), "laser");
    const auto path = directory / "laser";
    const KatLaser first{1, KATWALK_LASER_DOWN, KATWALK_BTN_TRIGGER, 20, 30, 1};

    assert(output.publish(first));
    const auto initial = read_frame<KatLaser>(path);
    assert(std::memcmp(&first, &initial, sizeof(first)) == 0);

    // Truncating a live output must never raise SIGBUS in the game.
    assert(::truncate(path.c_str(), 0) == 0);
    const KatLaser second{2, KATWALK_LASER_UP, KATWALK_BTN_TRIGGER, 21, 31, 1};
    assert(output.publish(second));
    const auto restored = read_frame<KatLaser>(path);
    assert(std::memcmp(&second, &restored, sizeof(second)) == 0);

    fs::rename(path, directory / "old-laser");

    const KatLaser third{3, KATWALK_LASER_MOVE, KATWALK_BTN_TRIGGER, 22, 32, 0};
    assert(output.publish(third));
    const auto replacement = read_frame<KatLaser>(path);
    assert(std::memcmp(&third, &replacement, sizeof(third)) == 0);
    assert(read_frame<KatLaser>(directory / "old-laser").seq == second.seq);
}

void test_pose_record(const fs::path& directory) {
    kat::FrameOutput<KatPoses> output(directory.string(), "poses");
    KatPoses pose{};
    pose.seq = 7;
    pose.hmd_valid = 1;
    pose.hmd_yaw_deg = 45;
    pose.recenter_seq = 3;

    assert(output.publish(pose));
    const auto actual = read_frame<KatPoses>(directory / "poses");
    assert(std::memcmp(&pose, &actual, sizeof(pose)) == 0);
}

void test_directory_replacement(const fs::path& root) {
    const auto directory = root / "runtime";
    fs::create_directory(directory);
    kat::FrameOutput<KatLaser> output(directory.string(), "laser");

    assert(output.publish(KatLaser{1, KATWALK_LASER_MOVE, KATWALK_BTN_TRIGGER, 0, 0, 0}));
    fs::rename(directory, root / "old-runtime");
    fs::create_directory(directory);

    assert(output.publish(KatLaser{2, KATWALK_LASER_MOVE, KATWALK_BTN_TRIGGER, 0, 0, 0}));
    assert(read_frame<KatLaser>(directory / "laser").seq == 2);
    assert(read_frame<KatLaser>(root / "old-runtime" / "laser").seq == 1);
}

void test_unsafe_paths(const fs::path& directory) {
    const auto target = directory / "untouched";
    std::ofstream(target) << "keep";
    fs::create_symlink(target, directory / "symlink");

    kat::FrameOutput<KatLaser> symlink(directory.string(), "symlink");
    assert(!symlink.publish(KatLaser{}));

    fs::create_hard_link(target, directory / "hardlink");
    kat::FrameOutput<KatLaser> hardlink(directory.string(), "hardlink");
    assert(!hardlink.publish(KatLaser{}));

    assert(::mkfifo((directory / "fifo").c_str(), 0600) == 0);
    kat::FrameOutput<KatLaser> fifo(directory.string(), "fifo");
    assert(!fifo.publish(KatLaser{}));

    std::ifstream input(target);
    std::string contents;
    input >> contents;
    assert(contents == "keep");
}

} // namespace

int main() {
    TempDirectory temporary;

    test_laser_recovery(temporary.path);
    test_pose_record(temporary.path);
    test_directory_replacement(temporary.path);
    test_unsafe_paths(temporary.path);

    std::cout
        << "VR output records: ABI, truncation recovery, inode replacement and unsafe paths PASS\n";
}

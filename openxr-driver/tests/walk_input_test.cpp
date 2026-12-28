#include "walk_input.hpp"
#include "walk_merge.hpp"
#include "vr_input_paths.hpp"
#include <cassert>
#include <cstdio>
#include <fcntl.h>
#include <limits>
#include <stdexcept>
#include <string>
#include <sys/stat.h>
#include <unistd.h>

using kat::WalkInput;
using namespace std::chrono_literals;

static void test_vr_input_paths() {
    const std::vector<std::string> fallback = {
        "/run/user/1234/katwalk/input", "/tmp/katwalk/input",
    };
    assert(kat::vr_input_paths(nullptr, 1234) == fallback);
    assert(kat::vr_input_paths("", 1234) == fallback);
    const std::vector<std::string> with_runtime = {
        "/sandbox/runtime/katwalk/input", "/run/user/1234/katwalk/input", "/tmp/katwalk/input",
    };
    assert(kat::vr_input_paths("/sandbox/runtime", 1234) == with_runtime);
}

static bool input_accepts(const std::string& path) {
    const int fd = ::open(path.c_str(), O_RDWR | O_CLOEXEC);
    if (fd < 0)
        return false;
    const auto write_sample = [&](uint32_t seq) {
        const KatInput frame{0, .8f, 0, seq};
        return ::pwrite(fd, &frame, sizeof(frame), 0) == sizeof(frame);
    };
    const auto start = WalkInput::Clock::now();
    WalkInput input({path});
    float x = 0;
    float y = 0;
    assert(write_sample(1));
    (void)input.read(x, y, start);
    assert(write_sample(2));
    const bool accepted = input.read(x, y, start + 1ms) && x == 0 && y == .8f;
    ::close(fd);

    return accepted;
}

static void test_walk_input_rejects_untrusted_paths() {
    char dir_template[] = "/tmp/katwalk-walk-input-dir-XXXXXX";
    const char* created = ::mkdtemp(dir_template);
    assert(created);
    const std::string directory(created);
    const std::string path = directory + "/input";
    const int fd = ::open(path.c_str(), O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, 0600);
    assert(fd >= 0);
    ::close(fd);
    assert(::chmod(directory.c_str(), 0755) == 0);
    assert(::chmod(path.c_str(), 0600) == 0);
    assert(input_accepts(path));

    assert(::chmod(directory.c_str(), 0775) == 0);
    assert(!input_accepts(path));
    assert(::chmod(directory.c_str(), 0755) == 0);

    assert(::chmod(path.c_str(), 0666) == 0);
    assert(!input_accepts(path));
    assert(::chmod(path.c_str(), 0600) == 0);

    const std::string hardlink = directory + "/hardlink";
    assert(::link(path.c_str(), hardlink.c_str()) == 0);
    assert(!input_accepts(path));
    assert(::unlink(hardlink.c_str()) == 0);

    const std::string symlink = directory + "/symlink";
    assert(::symlink(path.c_str(), symlink.c_str()) == 0);
    assert(!input_accepts(symlink));

    assert(::unlink(symlink.c_str()) == 0 && ::unlink(path.c_str()) == 0 &&
           ::rmdir(directory.c_str()) == 0);
}

int main() {
    test_vr_input_paths();
    test_walk_input_rejects_untrusted_paths();
    char path[] = "/tmp/katwalk-layer-input-test-XXXXXX";
    const int fd = ::mkstemp(path);
    if (fd < 0)
        throw std::runtime_error("mkstemp");

    struct Cleanup {
        int fd;
        const char* path;
        ~Cleanup() {
            ::close(fd);
            ::unlink(path);
        }
    } cleanup{fd, path};
    auto write_sample = [&](float x, float y, uint32_t seq, uint32_t flags = 0) {
        const KatInput frame{x, y, flags, seq};
        assert(::pwrite(fd, &frame, sizeof(frame), 0) == sizeof(frame));
    };
    const auto start = WalkInput::Clock::now();
    WalkInput input({path});
    float x = 0;
    float y = 0;
    write_sample(0, .8f, 10);
    assert(!input.read(x, y, start)); // Don't inject a file left by a dead process.
    write_sample(0, .8f, 11);
    assert(input.read(x, y, start + 1ms) && x == 0 && y == .8f);
    assert(input.read(x, y, start + 50ms));
    assert(!input.read(x, y, start + 101ms)); // writer stopped

    write_sample(.5f, 0, 12);
    assert(input.read(x, y, start + 102ms) && x == .5f && y == 0);
    write_sample(0, 0, 13);
    assert(!input.read(x, y, start + 103ms));

    write_sample(std::numeric_limits<float>::quiet_NaN(), .8f, 14);
    assert(!input.read(x, y, start + 104ms));
    write_sample(0, .8f, 15);
    assert(input.read(x, y, start + 105ms));

    write_sample(.8f, 0, 16);
    assert(!input.read(x, y, start + 1000ms)); // long game pause
    write_sample(.8f, 0, 17);
    assert(input.read(x, y, start + 1001ms));
    write_sample(.2f, .2f, 17); // changed payload but not sequence
    assert(!input.read(x, y, start + 1002ms));

    assert(::ftruncate(fd, 0) == 0);
    assert(!input.read(x, y, start + 1003ms)); // truncation cannot SIGBUS
    write_sample(.4f, .2f, 18);
    assert(!input.read(x, y, start + 1300ms));
    write_sample(.4f, .2f, 19);
    assert(input.read(x, y, start + 1301ms));

    write_sample(.4f, .2f, 20, KATWALK_INPUT_GAMEPAD);
    assert(!input.read(x, y, start + 1302ms)); // VR must not double-inject gamepad output
    KatInput frame{};
    assert(input.read_sample(frame, start + 1303ms) && (frame.buttons & KATWALK_INPUT_GAMEPAD));
    write_sample(0, 0, 21);
    assert(input.read_sample(frame, start + 1304ms) && frame.x == 0 && frame.y == 0);

    write_sample(.008f, -.012f, 22);
    assert(input.read(x, y, start + 1305ms) && x == .008f && y == -.012f);
    assert(!input.read(x, y, start + 1405ms)); // tiny values expire like any other input

    kat::SyncedWalk session;
    write_sample(.3f, .4f, 23);
    session.sync(input, start + 1406ms);
    const float first_x = session.x;
    write_sample(-.7f, -.6f, 24);
    session.checkExpiry(start + 1407ms);
    assert(first_x == .3f && session.y == .4f && session.generation == 1);
    session.sync(input, start + 1408ms);
    assert(session.x == -.7f && session.y == -.6f && session.generation == 2);
    // Polling a frozen writer must never renew its stale deadline.
    session.sync(input, start + 1498ms);
    session.checkExpiry(start + 1507ms);
    assert(session.x == -.7f && session.y == -.6f);
    session.checkExpiry(start + 1508ms);
    assert(session.x == 0 && session.y == 0);
    write_sample(.2f, .3f, 25);
    session.sync(input, start + 1509ms);
    assert(session.x == .2f && session.y == .3f);
    write_sample(0, 0, 26);
    session.sync(input, start + 1510ms);
    assert(session.x == 0 && session.y == 0);
    write_sample(.7f, .8f, 27, KATWALK_INPUT_GAMEPAD);
    session.sync(input, start + 1511ms);
    assert(session.x == 0 && session.y == 0);

    input.close();
    assert(!input.read(x, y, start + 1512ms));

    std::puts("OpenXR input: initial/stale/malformed/paused/truncated streams and recovery PASS");
}

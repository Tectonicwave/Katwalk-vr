#include "walk_input.hpp"
#include "vr_input_paths.hpp"
#include <cassert>
#include <cstdio>
#include <limits>
#include <stdexcept>
#include <string>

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

int main() {
    test_vr_input_paths();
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

    input.close();
    assert(!input.read(x, y, start + 1406ms));

    std::puts("OpenXR input: initial/stale/malformed/paused/truncated streams and recovery PASS");
}

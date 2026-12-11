// Output-only compatibility adapter. The primary app remains the sole HID owner.
#include "daemon_core.hpp"
#include "walk_input.hpp"
#include "output_status.hpp"
#include <algorithm>
#include <csignal>
#include <cstdlib>
#include <iostream>
#include <thread>

namespace {
volatile std::sig_atomic_t stopped = 0;

void stop(int) {
    stopped = 1;
}
} // namespace

int main(int argc, char**) {
    if (argc != 1) {
        std::cerr << "Usage: katwalk-gamepad (start via ./run --gamepad)\n";

        return 2;
    }

    std::signal(SIGINT, stop);
    std::signal(SIGTERM, stop);

    try {
        std::vector<std::string> paths;

        if (const char* x = std::getenv("XDG_RUNTIME_DIR"); x && *x)
            paths.emplace_back(std::string(x) + "/katwalk/input");

        paths.emplace_back("/run/user/" + std::to_string(getuid()) + "/katwalk/input");
        paths.emplace_back("/tmp/katwalk/input");
        kat::WalkInput input(std::move(paths));
        kat::VirtualGamepad pad;
        kat::OutputStatusWriter status("gamepad");
        float previous_x = 0, previous_y = 0;
        bool previous_sprint = false, first = true;

        while (!stopped) {
            KatInput sample{};
            const bool routed =
                input.read_sample(sample) && (sample.buttons & KATWALK_INPUT_GAMEPAD);
            const float x = routed ? std::clamp(sample.x, -1.f, 1.f) : 0.f;
            const float y = routed ? std::clamp(sample.y, -1.f, 1.f) : 0.f;
            const bool sprint = routed && (sample.buttons & 1u) && (x != 0 || y != 0);

            if (first || x != previous_x || y != previous_y || sprint != previous_sprint) {
                pad.set_locomotion(x, y, sprint, false);
                first = false;
                previous_x = x;
                previous_y = y;
                previous_sprint = sprint;
            }

            status.report(kat::OutputReady, x, y);
            // No synthesized gait reports. Poll the single canonical producer;
            // its sequence freshness and this virtual device's lifetime are independent guards.
            std::this_thread::sleep_for(std::chrono::milliseconds(4));
        }

        pad.close();

        return 0;
    } catch (const std::exception& e) {
        std::cerr << "KAT Walk gamepad: " << e.what() << '\n';

        return 1;
    }
}

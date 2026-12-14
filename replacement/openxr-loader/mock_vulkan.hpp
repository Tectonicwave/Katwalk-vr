#pragma once

struct MockVulkanState {
    int copies = 0;
    int submissions = 0;
    int fence_waits = 0;
    int destroyed = 0;
    bool fence_ready = true;
    bool fail_submit = false;
    bool fail_allocation = false;
};

using MockStateFunction = MockVulkanState* (*)();

#pragma once

#include <cstdlib>
#include <string>
#include <vector>

#include <unistd.h>

namespace kat {

inline std::vector<std::string> vr_input_paths(const char* runtime_directory, uid_t uid) {
    std::vector<std::string> paths;
    if (runtime_directory && *runtime_directory)
        paths.emplace_back(std::string(runtime_directory) + "/katwalk/input");

    // Steam's sandbox may rewrite XDG_RUNTIME_DIR; also try the host path.
    paths.emplace_back("/run/user/" + std::to_string(uid) + "/katwalk/input");
    paths.emplace_back("/tmp/katwalk/input");
    return paths;
}

inline std::vector<std::string> vr_input_paths() {
    return vr_input_paths(std::getenv("XDG_RUNTIME_DIR"), getuid());
}

} // namespace kat

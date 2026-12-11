#pragma once

#include <filesystem>
#include <string>
#include <vector>

#include <sys/types.h>

namespace kat::usb {

// The caller supplies both hidraw paths and their corresponding usbfs nodes.
std::vector<pid_t> owners(const std::vector<std::string>& paths);
std::string format_pids(const std::vector<pid_t>& pids);

int self_test(const std::filesystem::path& temporary);

} // namespace kat::usb

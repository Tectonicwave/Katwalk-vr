#pragma once

// GCC 15's -fanalyzer reports allocator-leak and uninitialized-string false
// positives inside the vendored nlohmann implementation, including in a
// minimal translation unit that only copies and dumps a JSON value. Treat
// only that third-party implementation as a system header; project call sites
// remain fully visible to the analyzer.
#if defined(__GNUC__) && !defined(__clang__)
#pragma GCC system_header
#endif

#include "json.hpp"

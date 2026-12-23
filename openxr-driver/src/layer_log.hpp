#pragma once
#include "safety.hpp"
#include <cstdarg>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <mutex>
#include <string>
#include <unistd.h>

namespace katwalk_log {
inline std::mutex g_logmtx;

kat::safety::UniqueFile openLogFile(const char* path) {
    kat::safety::UniqueFd fd(
        ::open(path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC | O_NOFOLLOW, 0644));
    if (!fd)
        return {};
    FILE* file = ::fdopen(fd.get(), "a");
    if (!file)
        return {};
    (void)fd.release();

    return kat::safety::UniqueFile(file);
}

void layer_log(const std::string& msg) {
    static kat::safety::UniqueFile f;
    static bool tried = false;
    std::lock_guard<std::mutex> lk(g_logmtx);
    if (!tried) {
        tried = true;
        // Prefer the host-shared directory; the sandbox runtime directory may be private.
        (void)kat::safety::ensure_owned_directory("/tmp/katwalk");
        char p_xdg[256] = {0}, p_run[64] = {0};
        const char* xdg = std::getenv("XDG_RUNTIME_DIR");
        if (xdg && *xdg)
            std::snprintf(p_xdg, sizeof(p_xdg), "%s/katwalk/xr-layer.log", xdg);
        std::snprintf(p_run, sizeof(p_run), "/run/user/%u/katwalk/xr-layer.log",
                      (unsigned)getuid());
        const char* cands[] = {"/tmp/katwalk/xr-layer.log", p_xdg[0] ? p_xdg : nullptr, p_run};
        for (const char* c : cands) {
            if (c && !f)
                f = openLogFile(c);
        }
    }

    if (f) {
        std::fprintf(f.get(), "%s\n", msg.c_str());
        std::fflush(f.get());
    }
}

void layer_logf(std::size_t capacity, const char* format, ...)
#if defined(__GNUC__)
    __attribute__((format(printf, 2, 3)))
#endif
    ;

void layer_logf(std::size_t capacity, const char* format, ...) {
    char message[256];
    const std::size_t limit = capacity < sizeof message ? capacity : sizeof message;
    va_list args;
    va_start(args, format);
    std::vsnprintf(message, limit, format, args);
    va_end(args);
    layer_log(message);
}

} // namespace katwalk_log

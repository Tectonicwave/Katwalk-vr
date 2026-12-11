#pragma once
#define XR_NO_PROTOTYPES
#include "openxr.h"
#include <cstdint>
#include <optional>
#include <string>
#include <vector>

namespace hud {
constexpr uint32_t width_pixels = 512;
constexpr uint32_t height_pixels = 304;
constexpr size_t header_bytes = 76;
constexpr size_t pixel_bytes = size_t(width_pixels) * height_pixels * 4;

struct Record {
    uint32_t sequence;
    XrPosef pose;
    XrExtent2Df size;
    std::vector<unsigned char> pixels;
};

// Only a visible VIEW-relative record is returned; other anchors pass through.
std::optional<Record> read_record(const std::string& path);
} // namespace hud

#include "hud_swapchain.hpp"
#include <array>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <utility>

namespace {
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            std::cerr << __LINE__ << ": " << #x << '\n';                                           \
            std::exit(1);                                                                          \
        }                                                                                          \
    } while (false)
namespace fs = std::filesystem;

using Header = std::array<unsigned char, hud::header_bytes>;

void put(Header& header, size_t at, uint32_t value) {
    for (unsigned i = 0; i < 4; ++i)
        header[at + i] = static_cast<unsigned char>(value >> (i * 8));
}

void put_float(Header& h, size_t at, float f) {
    uint32_t bits;
    std::memcpy(&bits, &f, 4);
    put(h, at, bits);
}

Header valid_header() {
    Header h{};
    put(h, 0, 17);
    put(h, 4, 512);
    put(h, 8, 304);
    put(h, 12, 1);
    put(h, 16, 3);
    put_float(h, 20, .8f);
    // 90 degree Y rotation; translation (0.1, 0.2, -1).
    const float matrix[] = {0, 0, 1, .1f, 0, 1, 0, .2f, -1, 0, 0, -1};
    for (size_t i = 0; i < 12; ++i)
        put_float(h, 24 + 4 * i, matrix[i]);
    put(h, 72, 17);
    return h;
}

void write(const fs::path& path, const Header& h, size_t pixels = hud::pixel_bytes) {
    std::ofstream out(path, std::ios::binary | std::ios::trunc);
    out.write(reinterpret_cast<const char*>(h.data()), h.size());
    std::vector<char> data(pixels, char(0x9a));
    out.write(data.data(), data.size());
    out.close();
    CHECK(out.good());
}

hud::Record packet_tests(const fs::path& path) {
    auto h = valid_header();
    write(path, h);
    auto result = hud::read_record(path);
    CHECK(result && result->sequence == 17 && result->pixels.size() == 622592);
    CHECK(result->pixels.front() == 0x9a && result->pixels.back() == 0x9a);
    CHECK(result->size.width == .8f && std::abs(result->size.height - .475f) < .00001f);
    CHECK(result->pose.position.x == .1f && result->pose.position.z == -1);
    CHECK(std::abs(std::abs(result->pose.orientation.y) - std::sqrt(.5f)) < .001f);
    CHECK(std::abs(std::abs(result->pose.orientation.w) - std::sqrt(.5f)) < .001f);
    const auto reject = [&](size_t at, uint32_t value) {
        auto malformed = h;
        put(malformed, at, value);
        write(path, malformed);
        CHECK(!hud::read_record(path));
    };
    reject(0, 0);
    reject(72, 18);
    reject(4, 511);
    reject(8, 305);
    reject(12, 0);
    reject(12, 2);
    reject(16, 1);
    reject(16, 2);
    reject(16, 0);
    auto invalid = h;
    put_float(invalid, 20, -1);
    write(path, invalid);
    CHECK(!hud::read_record(path));
    invalid = h;
    put_float(invalid, 24, std::numeric_limits<float>::quiet_NaN());
    write(path, invalid);
    CHECK(!hud::read_record(path));
    invalid = h;
    put_float(invalid, 32, -1);
    write(path, invalid);
    CHECK(!hud::read_record(path)); // reflection
    write(path, h, hud::pixel_bytes - 1);
    CHECK(!hud::read_record(path));
    write(path, h, hud::pixel_bytes + 1);
    CHECK(!hud::read_record(path));
    fs::remove(path);
    CHECK(!hud::read_record(path));
    return std::move(*result);
}

int tokens[3];
const auto session = reinterpret_cast<XrSession>(&tokens[0]);
const auto swapchain = reinterpret_cast<XrSwapchain>(&tokens[1]);
const auto view = reinterpret_cast<XrSpace>(&tokens[2]);

struct Runtime {
    bool created = false, acquired = false, waited = false;
    bool format_available = true, format_count_changed = false;
    XrResult acquire_result = XR_SUCCESS, wait_result = XR_SUCCESS, release_result = XR_SUCCESS;
    int creates = 0, destroys = 0, acquires = 0, waits = 0, releases = 0;
    int copies = 0, finishes = 0;
    bool upload_ready = true, upload_ok = true, init_ok = true, finish_ok = true;
} state;

XrResult XRAPI_CALL formats(XrSession s, uint32_t capacity, uint32_t* count, int64_t* output) {
    CHECK(s == session);
    *count = capacity && state.format_count_changed ? 2 : 1;
    if (capacity) {
        if (*count > capacity)
            return XR_ERROR_SIZE_INSUFFICIENT;
        output[0] = state.format_available ? 43 : 99;
    }
    return XR_SUCCESS;
}

XrResult XRAPI_CALL create(XrSession s, const XrSwapchainCreateInfo* info, XrSwapchain* out) {
    CHECK(s == session && !state.created);
    CHECK(info->width == 512 && info->height == 304 && info->format == 43);
    CHECK(info->arraySize == 1 && info->mipCount == 1 && info->sampleCount == 1 &&
          info->faceCount == 1);
    CHECK(info->usageFlags ==
          (XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT | XR_SWAPCHAIN_USAGE_TRANSFER_DST_BIT));
    state.created = true;
    ++state.creates;
    *out = swapchain;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy(XrSwapchain s) {
    CHECK(s == swapchain && state.created && state.finishes);
    state.created = state.acquired = state.waited = false;
    ++state.destroys;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL images(XrSwapchain s, uint32_t capacity, uint32_t* count,
                           XrSwapchainImageBaseHeader*) {
    CHECK(s == swapchain && capacity == 0);
    *count = 2;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL acquire(XrSwapchain s, const XrSwapchainImageAcquireInfo*, uint32_t* index) {
    CHECK(s == swapchain && state.created && !state.acquired);
    ++state.acquires;
    if (XR_SUCCEEDED(state.acquire_result)) {
        state.acquired = true;
        *index = 1;
    }
    return state.acquire_result;
}

XrResult XRAPI_CALL wait(XrSwapchain s, const XrSwapchainImageWaitInfo* info) {
    CHECK(s == swapchain && state.acquired && !state.waited && info->timeout == 0);
    ++state.waits;
    if (state.wait_result == XR_SUCCESS || state.wait_result == XR_SESSION_LOSS_PENDING)
        state.waited = true;
    return state.wait_result;
}

XrResult XRAPI_CALL release(XrSwapchain s, const XrSwapchainImageReleaseInfo*) {
    CHECK(s == swapchain && state.acquired && state.waited);
    ++state.releases;
    if (XR_SUCCEEDED(state.release_result))
        state.acquired = state.waited = false;
    return state.release_result;
}

struct FakeUpload : hud::Upload {
    int64_t format() const noexcept override {
        return 43;
    }

    bool initialize(XrSwapchain s, PFN_xrEnumerateSwapchainImages enumerate) override {
        uint32_t count = 0;
        CHECK(s == swapchain && enumerate(s, 0, &count, nullptr) == XR_SUCCESS && count == 2);
        return state.init_ok;
    }

    bool ready() noexcept override {
        return state.upload_ready;
    }

    bool copy(uint32_t index, const std::vector<unsigned char>& pixels) noexcept override {
        CHECK(state.waited && index == 1 && pixels.size() == hud::pixel_bytes);
        ++state.copies;
        return state.upload_ok;
    }

    bool finish() noexcept override {
        ++state.finishes;
        return state.finish_ok;
    }
};

hud::Swapchain chain() {
    state = {};
    return hud::Swapchain(session, {formats, create, destroy, images, acquire, wait, release},
                          std::make_unique<FakeUpload>());
}

void lifecycle(const hud::Record& record) {
    {
        auto s = chain();
        CHECK(!s.prepare(view, {}));
        CHECK(state.creates == 0);
        state.wait_result = XR_TIMEOUT_EXPIRED;
        CHECK(!s.prepare(view, record) && state.acquires == 1 && state.waits == 1 &&
              state.releases == 0);
        CHECK(!s.prepare(view, record) && state.acquires == 1 && state.waits == 2);
        state.wait_result = XR_SUCCESS;
        // Hidden while the acquired image was pending: wait/release but don't upload.
        CHECK(!s.prepare(view, {}) && state.releases == 1 && state.copies == 0);
        auto quad = s.prepare(view, record);
        CHECK(quad && state.acquires == 2 && state.releases == 2 && state.copies == 1);
        CHECK(quad->space == view && quad->subImage.swapchain == swapchain);
        CHECK(quad->subImage.imageRect.extent.width == 512 &&
              quad->subImage.imageRect.extent.height == 304);
        CHECK(quad->layerFlags == (XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT |
                                   XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT));
        CHECK(quad->pose.position.z == -1 && quad->size.width == .8f);
        state.upload_ready = false;
        CHECK(!s.prepare(view, record) && state.acquires == 2);
        s.shutdown();
        CHECK(state.destroys == 1 && state.finishes == 1);
    }
    {
        auto s = chain();
        state.format_available = false;
        CHECK(!s.prepare(view, record) && state.creates == 0);
        CHECK(!s.prepare(view, record) && state.creates == 0);
    }
    {
        auto s = chain();
        state.format_count_changed = true;
        CHECK(!s.prepare(view, record) && state.creates == 0);
    }
    {
        auto s = chain();
        state.init_ok = false;
        CHECK(!s.prepare(view, record) && state.creates == 1 && state.destroys == 1);
    }
    {
        auto s = chain();
        state.acquire_result = XR_ERROR_RUNTIME_FAILURE;
        CHECK(!s.prepare(view, record) && state.waits == 0 && state.releases == 0);
        s.shutdown();
        CHECK(state.destroys == 1);
    }
    {
        auto s = chain();
        state.wait_result = XR_ERROR_RUNTIME_FAILURE;
        CHECK(!s.prepare(view, record) && state.releases == 0 && state.copies == 0);
        s.shutdown();
        CHECK(state.destroys == 1);
    }
    {
        auto s = chain();
        state.upload_ok = false;
        CHECK(!s.prepare(view, record) && state.releases == 1 && state.copies == 1);
        CHECK(!s.prepare(view, record) && state.acquires == 1);
        s.shutdown();
    }
    {
        auto s = chain();
        state.release_result = XR_ERROR_RUNTIME_FAILURE;
        CHECK(!s.prepare(view, record) && state.releases == 1 && state.copies == 1);
        CHECK(!s.prepare(view, record) && state.acquires == 1);
        s.shutdown();
    }
    {
        auto s = chain();
        CHECK(s.prepare(view, record));
        state.finish_ok = false;
        s.shutdown();
        CHECK(state.destroys == 0);
        state.finish_ok = true;
        s.shutdown();
        CHECK(state.destroys == 1);
    }
}
} // namespace

int main() {
    auto pattern = fs::absolute("build/hud-test-XXXXXX").string();
    CHECK(mkdtemp(pattern.data()));
    const fs::path directory(pattern);
    const auto record = packet_tests(directory / "hud");
    lifecycle(record);
    fs::remove_all(directory);
    std::cout
        << "PASS HUD ABI, malformed records, swapchain acquire/wait/release and failure cleanup\n";
}

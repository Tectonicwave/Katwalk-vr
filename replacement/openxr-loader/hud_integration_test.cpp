#define XR_NO_PROTOTYPES
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#define XR_USE_GRAPHICS_API_VULKAN
#include "openxr_platform.h"
#include "openxr_loader_negotiation.h"
#include "hud_record.hpp"
#include "mock_vulkan.hpp"

#include <array>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <dlfcn.h>

namespace {
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x)) {                                                                                \
            std::cerr << __LINE__ << ": " << #x << '\n';                                           \
            std::exit(1);                                                                          \
        }                                                                                          \
    } while (false)
namespace fs = std::filesystem;

int tokens[10];

template <class T> T handle(size_t n) {
    return reinterpret_cast<T>(&tokens[n]);
}

const auto instance = handle<XrInstance>(0);
const auto session = handle<XrSession>(1);
const auto local = handle<XrSpace>(2);
const auto view = handle<XrSpace>(3);
const auto swapchain = handle<XrSwapchain>(4);

struct Runtime {
    bool render = true, acquired = false, waited = false, created = false;
    uint32_t max_layers = 2;
    XrResult wait_result = XR_SUCCESS, release_result = XR_SUCCESS, end_result = XR_SUCCESS;
    int creates = 0, acquires = 0, waits = 0, releases = 0, destroys = 0, ends = 0;
    bool expect_quad = false, image_count_changed = false;
    const XrFrameEndInfo* original = nullptr;
} rt;

MockVulkanState* vk;

XrResult XRAPI_CALL create_space(XrSession s, const XrReferenceSpaceCreateInfo* info,
                                 XrSpace* out) {
    CHECK(s == session);
    *out = info->referenceSpaceType == XR_REFERENCE_SPACE_TYPE_LOCAL ? local : view;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_space(XrSpace) {
    return XR_SUCCESS;
}

XrResult XRAPI_CALL locate(XrSpace a, XrSpace b, XrTime t, XrSpaceLocation* out) {
    CHECK(a == view && b == local && t == 99);
    out->locationFlags =
        XR_SPACE_LOCATION_ORIENTATION_VALID_BIT | XR_SPACE_LOCATION_POSITION_VALID_BIT;
    out->pose.orientation.w = 1;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL wait_frame(XrSession s, const XrFrameWaitInfo*, XrFrameState* out) {
    CHECK(s == session);
    out->predictedDisplayTime = 99;
    out->shouldRender = rt.render ? XR_TRUE : XR_FALSE;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL begin_frame(XrSession s, const XrFrameBeginInfo*) {
    CHECK(s == session);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL end_frame(XrSession s, const XrFrameEndInfo* info) {
    CHECK(s == session && rt.original && info);
    ++rt.ends;
    if (!rt.expect_quad)
        CHECK(info == rt.original);
    else {
        CHECK(info != rt.original && info->layerCount == 2 &&
              info->layers[0] == rt.original->layers[0]);
        CHECK(info->next == rt.original->next && info->displayTime == rt.original->displayTime &&
              info->environmentBlendMode == rt.original->environmentBlendMode);
        auto* q = reinterpret_cast<const XrCompositionLayerQuad*>(info->layers[1]);
        CHECK(q->type == XR_TYPE_COMPOSITION_LAYER_QUAD && q->space == view &&
              q->subImage.swapchain == swapchain);
        CHECK(q->layerFlags == (XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT |
                                XR_COMPOSITION_LAYER_UNPREMULTIPLIED_ALPHA_BIT));
        CHECK(q->subImage.imageRect.extent.width == 512 &&
              q->subImage.imageRect.extent.height == 304);
        CHECK(q->size.width == .8f && q->pose.position.z == -1 && q->pose.orientation.w == 1);
        CHECK(!rt.acquired && !rt.waited && vk->submissions > 0);
    }
    return rt.end_result;
}

XrResult XRAPI_CALL properties(XrInstance i, XrSystemId id, XrSystemProperties* out) {
    CHECK(i == instance && id == 7);
    out->graphicsProperties.maxLayerCount = rt.max_layers;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL formats(XrSession s, uint32_t cap, uint32_t* count, int64_t* out) {
    CHECK(s == session);
    *count = 1;
    if (cap)
        out[0] = VK_FORMAT_R8G8B8A8_SRGB;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL create_chain(XrSession s, const XrSwapchainCreateInfo* info, XrSwapchain* out) {
    CHECK(s == session && !rt.created && info->format == VK_FORMAT_R8G8B8A8_SRGB);
    CHECK(info->usageFlags ==
          (XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT | XR_SWAPCHAIN_USAGE_TRANSFER_DST_BIT));
    rt.created = true;
    ++rt.creates;
    *out = swapchain;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL images(XrSwapchain s, uint32_t cap, uint32_t* count,
                           XrSwapchainImageBaseHeader* out) {
    CHECK(s == swapchain && rt.created);
    *count = cap && rt.image_count_changed ? 3 : 2;
    if (cap) {
        if (*count > cap)
            return XR_ERROR_SIZE_INSUFFICIENT;
        auto* vulkan = reinterpret_cast<XrSwapchainImageVulkanKHR*>(out);
        CHECK(vulkan[0].type == XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR &&
              vulkan[1].type == XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR);
        vulkan[0].image = handle<VkImage>(5);
        vulkan[1].image = handle<VkImage>(6);
    }
    return XR_SUCCESS;
}

XrResult XRAPI_CALL acquire(XrSwapchain s, const XrSwapchainImageAcquireInfo*, uint32_t* out) {
    CHECK(s == swapchain && rt.created && !rt.acquired);
    rt.acquired = true;
    ++rt.acquires;
    *out = 1;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL wait_image(XrSwapchain s, const XrSwapchainImageWaitInfo* info) {
    CHECK(s == swapchain && rt.acquired && !rt.waited && info->timeout == 0);
    ++rt.waits;
    if (rt.wait_result == XR_SUCCESS)
        rt.waited = true;
    return rt.wait_result;
}

XrResult XRAPI_CALL release(XrSwapchain s, const XrSwapchainImageReleaseInfo*) {
    CHECK(s == swapchain && rt.acquired && rt.waited);
    ++rt.releases;
    if (rt.release_result == XR_SUCCESS)
        rt.acquired = rt.waited = false;
    return rt.release_result;
}

XrResult XRAPI_CALL destroy_chain(XrSwapchain s) {
    CHECK(s == swapchain && rt.created && vk->fence_ready);
    rt.created = rt.acquired = rt.waited = false;
    ++rt.destroys;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL create_session(XrInstance i, const XrSessionCreateInfo*, XrSession* out) {
    CHECK(i == instance);
    *out = session;
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_session(XrSession s) {
    CHECK(s == session && !rt.created);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL destroy_instance(XrInstance i) {
    CHECK(i == instance && !rt.created);
    return XR_SUCCESS;
}

XrResult XRAPI_CALL downstream(XrInstance i, const char* name, PFN_xrVoidFunction* out) {
    CHECK(i == instance);
#define MAP(n, f)                                                                                  \
    if (std::strcmp(name, n) == 0) {                                                               \
        *out = reinterpret_cast<PFN_xrVoidFunction>(f);                                            \
        return XR_SUCCESS;                                                                         \
    }
    MAP("xrCreateSession", create_session)
    MAP("xrDestroySession", destroy_session)
    MAP("xrDestroyInstance", destroy_instance)
    MAP("xrCreateReferenceSpace", create_space)
    MAP("xrDestroySpace", destroy_space)
    MAP("xrLocateSpace", locate)
    MAP("xrWaitFrame", wait_frame)
    MAP("xrBeginFrame", begin_frame)
    MAP("xrEndFrame", end_frame)
    MAP("xrGetSystemProperties", properties)
    MAP("xrEnumerateSwapchainFormats", formats)
    MAP("xrCreateSwapchain", create_chain)
    MAP("xrDestroySwapchain", destroy_chain)
    MAP("xrEnumerateSwapchainImages", images)
    MAP("xrAcquireSwapchainImage", acquire)
    MAP("xrWaitSwapchainImage", wait_image)
    MAP("xrReleaseSwapchainImage", release)
#undef MAP
    *out = nullptr;
    return XR_ERROR_FUNCTION_UNSUPPORTED;
}

XrResult XRAPI_CALL create_instance(const XrInstanceCreateInfo*, const XrApiLayerCreateInfo* info,
                                    XrInstance* out) {
    CHECK(info->nextInfo == nullptr);
    *out = instance;
    return XR_SUCCESS;
}

template <class T> T get(const XrNegotiateApiLayerRequest& layer, const char* n) {
    PFN_xrVoidFunction fn = nullptr;
    CHECK(layer.getInstanceProcAddr(instance, n, &fn) == XR_SUCCESS && fn);
    return reinterpret_cast<T>(fn);
}

void write_hud(const fs::path& path, bool visible, bool stable = true) {
    std::array<unsigned char, hud::header_bytes> header{};
    const auto word = [&](size_t at, uint32_t v) {
        for (unsigned i = 0; i < 4; ++i)
            header[at + i] = static_cast<unsigned char>(v >> (8 * i));
    };
    const auto number = [&](size_t at, float v) {
        uint32_t bits;
        std::memcpy(&bits, &v, 4);
        word(at, bits);
    };
    word(0, 11);
    word(4, 512);
    word(8, 304);
    word(12, visible);
    word(16, 3);
    number(20, .8f);
    const float matrix[] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -1};
    for (size_t i = 0; i < 12; ++i)
        number(24 + i * 4, matrix[i]);
    word(72, stable ? 11 : 12);
    std::vector<char> data(hud::pixel_bytes, char(0x9a));
    data.back() = char(0x7b);
    std::ofstream out(path, std::ios::binary | std::ios::trunc);
    out.write(reinterpret_cast<const char*>(header.data()), header.size());
    out.write(data.data(), data.size());
    out.close();
    CHECK(out.good());
}

void exercise(const char* layer_path, const fs::path& dir) {
    auto so = dlopen(layer_path, RTLD_NOW | RTLD_LOCAL);
    CHECK(so);
    auto negotiate = reinterpret_cast<PFN_xrNegotiateLoaderApiLayerInterface>(
        dlsym(so, "xrNegotiateLoaderApiLayerInterface"));
    CHECK(negotiate);
    constexpr char name[] = "XR_APILAYER_KATWALK_loader_candidate";
    XrNegotiateLoaderInfo loader{XR_LOADER_INTERFACE_STRUCT_LOADER_INFO,
                                 XR_LOADER_INFO_STRUCT_VERSION,
                                 sizeof(loader),
                                 1,
                                 1,
                                 XR_MAKE_VERSION(1, 0, 0),
                                 XR_CURRENT_API_VERSION};
    XrNegotiateApiLayerRequest layer{};
    layer.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST;
    layer.structVersion = XR_API_LAYER_INFO_STRUCT_VERSION;
    layer.structSize = sizeof(layer);
    CHECK(negotiate(&loader, name, &layer) == XR_SUCCESS);
    XrApiLayerNextInfo link{};
    link.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_NEXT_INFO;
    link.structVersion = XR_API_LAYER_NEXT_INFO_STRUCT_VERSION;
    link.structSize = sizeof(link);
    std::strcpy(link.layerName, name);
    link.nextGetInstanceProcAddr = downstream;
    link.nextCreateApiLayerInstance = create_instance;
    XrApiLayerCreateInfo chain{};
    chain.structType = XR_LOADER_INTERFACE_STRUCT_API_LAYER_CREATE_INFO;
    chain.structVersion = XR_API_LAYER_CREATE_INFO_STRUCT_VERSION;
    chain.structSize = sizeof(chain);
    chain.nextInfo = &link;
    XrInstanceCreateInfo ci{};
    ci.type = XR_TYPE_INSTANCE_CREATE_INFO;
    XrInstance i = XR_NULL_HANDLE;
    CHECK(layer.createApiLayerInstance(&ci, &chain, &i) == XR_SUCCESS && i == instance);

    auto create = get<PFN_xrCreateSession>(layer, "xrCreateSession");
    auto destroy = get<PFN_xrDestroySession>(layer, "xrDestroySession");
    auto wait = get<PFN_xrWaitFrame>(layer, "xrWaitFrame");
    auto begin = get<PFN_xrBeginFrame>(layer, "xrBeginFrame");
    auto end = get<PFN_xrEndFrame>(layer, "xrEndFrame");
    auto destroy_owner = get<PFN_xrDestroyInstance>(layer, "xrDestroyInstance");

    XrGraphicsBindingVulkanKHR binding{};
    binding.type = XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR;
    binding.instance = handle<VkInstance>(7);
    binding.physicalDevice = handle<VkPhysicalDevice>(8);
    binding.device = handle<VkDevice>(9);
    XrSessionCreateInfo si{};
    si.type = XR_TYPE_SESSION_CREATE_INFO;
    si.next = &binding;
    si.systemId = 7;
    XrSession s = XR_NULL_HANDLE;
    CHECK(create(instance, &si, &s) == XR_SUCCESS && s == session);
    XrFrameState frame{};
    frame.type = XR_TYPE_FRAME_STATE;
    XrCompositionLayerProjection game{};
    game.type = XR_TYPE_COMPOSITION_LAYER_PROJECTION;
    const XrCompositionLayerBaseHeader* layers[] = {
        reinterpret_cast<const XrCompositionLayerBaseHeader*>(&game)};
    XrFrameEndInfo info{};
    info.type = XR_TYPE_FRAME_END_INFO;
    info.displayTime = 99;
    info.environmentBlendMode = XR_ENVIRONMENT_BLEND_MODE_OPAQUE;
    info.layerCount = 1;
    info.layers = layers;
    rt.original = &info;
    const auto draw = [&](bool quad) {
        CHECK(wait(session, nullptr, &frame) == XR_SUCCESS);
        CHECK(begin(session, nullptr) == XR_SUCCESS);
        rt.expect_quad = quad;
        int before = rt.ends;
        CHECK(end(session, &info) == rt.end_result && rt.ends == before + 1);
        CHECK(info.layerCount == 1 && info.layers == layers);
    };
    const auto path = dir / "hud";
    draw(false);
    CHECK(rt.creates == 0);
    write_hud(path, true, false);
    draw(false);
    CHECK(rt.creates == 0);
    write_hud(path, true);
    rt.render = false;
    draw(false);
    rt.render = true;
    rt.max_layers = 1;
    draw(false);
    rt.max_layers = 2;
    info.displayTime = 100;
    draw(false);
    info.displayTime = 99;
    CHECK(rt.creates == 0);

    rt.wait_result = XR_TIMEOUT_EXPIRED;
    draw(false);
    CHECK(rt.acquires == 1 && rt.releases == 0 && vk->copies == 0);
    draw(false);
    CHECK(rt.acquires == 1 && rt.waits == 2 && rt.releases == 0);
    rt.wait_result = XR_SUCCESS;
    write_hud(path, false);
    draw(false);
    CHECK(rt.releases == 1 && vk->copies == 0);
    write_hud(path, true);
    draw(true);
    CHECK(vk->copies == 1 && vk->submissions == 1 && rt.releases == 2);
    draw(false);
    CHECK(vk->copies == 1 && rt.acquires == 2); // pending GPU fence
    vk->fence_ready = true;
    rt.end_result = XR_ERROR_RUNTIME_FAILURE;
    draw(true);
    CHECK(vk->copies == 2 && vk->submissions == 2 && rt.releases == 3);
    rt.end_result = XR_SUCCESS;
    CHECK(destroy(session) == XR_SUCCESS && rt.destroys == 1 && vk->fence_waits == 1 &&
          vk->destroyed == 4);

    CHECK(create(instance, &si, &s) == XR_SUCCESS);
    rt.image_count_changed = true;
    draw(false);
    CHECK(rt.destroys == 2);
    CHECK(destroy(session) == XR_SUCCESS);
    rt.image_count_changed = false;
    CHECK(create(instance, &si, &s) == XR_SUCCESS);
    vk->fail_allocation = true;
    draw(false);
    CHECK(rt.destroys == 3 && vk->destroyed == 5);
    CHECK(destroy(session) == XR_SUCCESS);
    vk->fail_allocation = false;
    CHECK(create(instance, &si, &s) == XR_SUCCESS);
    vk->fail_submit = true;
    draw(false);
    CHECK(vk->copies == 3 && vk->submissions == 2 && rt.releases == 4);
    draw(false);
    CHECK(vk->copies == 3);
    CHECK(destroy_owner(instance) == XR_SUCCESS && rt.destroys == 4);
    CHECK(dlclose(so) == 0);
}
} // namespace

int main(int argc, char** argv) {
    CHECK(argc == 3);
    auto pattern = fs::absolute("build/hud-integration-XXXXXX").string();
    CHECK(mkdtemp(pattern.data()));
    const auto mock_path = fs::absolute(argv[2]).string();
    auto mock = dlopen(mock_path.c_str(), RTLD_NOW | RTLD_LOCAL);
    CHECK(mock);
    auto state = reinterpret_cast<MockStateFunction>(dlsym(mock, "mock_vulkan_state"));
    CHECK(state);
    vk = state();
    CHECK(setenv("KATWALK_CANDIDATE_TEST_DIRECTORY", pattern.c_str(), 1) == 0);
    CHECK(setenv("KATWALK_CANDIDATE_TEST_VULKAN_LIBRARY", mock_path.c_str(), 1) == 0);
    exercise(argv[1], pattern);
    CHECK(dlclose(mock) == 0);
    fs::remove_all(pattern);
    std::cout
        << "PASS full layer frame forwarding, Vulkan mock upload/barriers/fence, failure paths and teardown\n";
}

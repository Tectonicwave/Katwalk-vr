#define XR_NO_PROTOTYPES
#include "openxr_loader_negotiation.h"

#include <cstdlib>
#include <cstring>
#include <iostream>
#include <dlfcn.h>

namespace {
constexpr char name[] = "XR_APILAYER_KATWALK_loader_candidate";

#define CHECK(condition)                                                                           \
    do {                                                                                           \
        if (!(condition)) {                                                                        \
            std::cerr << __FILE__ << ':' << __LINE__ << ": " << #condition << '\n';                \
            std::exit(1);                                                                          \
        }                                                                                          \
    } while (false)

template <class T> T header(XrLoaderInterfaceStructs type, uint32_t version) {
    T value{};
    value.structType = type;
    value.structVersion = version;
    value.structSize = sizeof(T);
    return value;
}

struct Mock {
    int token = 0;
    int create_calls = 0;
    int lookup_calls = 0;
    int destroy_calls = 0;
    XrResult create_result = XR_SUCCESS;
    XrResult destroy_result = XR_SUCCESS;
    XrResult destroy_lookup_result = XR_SUCCESS;
    bool null_instance = false;
    bool null_destroy = false;

    XrInstance handle() {
        return reinterpret_cast<XrInstance>(&token);
    }
};

Mock mock[2];
int loader_token;
const XrInstance initial_handle = reinterpret_cast<XrInstance>(&loader_token);
const XrInstanceCreateInfo* expected_info;
const XrApiLayerCreateInfo* original_chain;
const XrApiLayerNextInfo* expected_tail;

template <int N>
XrResult XRAPI_CALL downstream_create(const XrInstanceCreateInfo* info,
                                      const XrApiLayerCreateInfo* chain, XrInstance* instance) {
    auto& state = mock[N];
    ++state.create_calls;
    CHECK(info == expected_info);
    CHECK(chain != original_chain);
    CHECK(chain->nextInfo == expected_tail);
    CHECK(chain->structType == original_chain->structType);
    CHECK(chain->structVersion == original_chain->structVersion);
    CHECK(chain->structSize == original_chain->structSize);
    CHECK(chain->loaderInstance == original_chain->loaderInstance);
    CHECK(std::memcmp(chain->settings_file_location, original_chain->settings_file_location,
                      sizeof(chain->settings_file_location)) == 0);
    CHECK(*instance == initial_handle);
    if (XR_SUCCEEDED(state.create_result))
        *instance = state.null_instance ? XR_NULL_HANDLE : state.handle();
    return state.create_result;
}

template <int N> XrResult XRAPI_CALL downstream_destroy(XrInstance instance) {
    auto& state = mock[N];
    CHECK(instance == state.handle());
    ++state.destroy_calls;
    return state.destroy_result;
}

template <int N>
XrResult XRAPI_CALL runtime_properties(XrInstance instance, XrInstanceProperties* properties) {
    CHECK(instance == mock[N].handle());
    properties->runtimeVersion = XR_MAKE_VERSION(1, N, 0);
    return XR_SUCCESS;
}

template <int N>
XrResult XRAPI_CALL downstream_lookup(XrInstance instance, const char* command,
                                      PFN_xrVoidFunction* function) {
    auto& state = mock[N];
    CHECK(instance == state.handle());
    ++state.lookup_calls;
    if (std::strcmp(command, "xrDestroyInstance") == 0) {
        *function = state.null_destroy
                        ? nullptr
                        : reinterpret_cast<PFN_xrVoidFunction>(downstream_destroy<N>);
        return state.destroy_lookup_result;
    }
    if (std::strcmp(command, "xrGetInstanceProperties") == 0 ||
        std::strcmp(command, "xrMockExtension") == 0) {
        *function = reinterpret_cast<PFN_xrVoidFunction>(runtime_properties<N>);
        return XR_SUCCESS;
    }
    if (std::strcmp(command, "xrMockBrokenLookup") == 0) {
        *function = nullptr;
        return XR_SUCCESS;
    }
    // Deliberately leave a stale pointer on error to verify the boundary clears it.
    *function = reinterpret_cast<PFN_xrVoidFunction>(runtime_properties<N>);
    return XR_ERROR_FUNCTION_UNSUPPORTED;
}

XrNegotiateApiLayerRequest negotiate(PFN_xrNegotiateLoaderApiLayerInterface entry) {
    auto loader = header<XrNegotiateLoaderInfo>(XR_LOADER_INTERFACE_STRUCT_LOADER_INFO,
                                                XR_LOADER_INFO_STRUCT_VERSION);
    loader.minInterfaceVersion = 1;
    loader.maxInterfaceVersion = 1;
    loader.minApiVersion = XR_MAKE_VERSION(1, 0, 0);
    loader.maxApiVersion = XR_MAKE_VERSION(1, 0, 10);
    const auto fresh = header<XrNegotiateApiLayerRequest>(
        XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST, XR_API_LAYER_INFO_STRUCT_VERSION);
    auto request = fresh;

    CHECK(entry(&loader, name, &request) == XR_SUCCESS);
    CHECK(request.layerInterfaceVersion == 1);
    CHECK(request.layerApiVersion == loader.maxApiVersion);
    CHECK(request.getInstanceProcAddr && request.createApiLayerInstance);
    loader.maxApiVersion = XR_MAKE_VERSION(2, 0, 0);
    CHECK(entry(&loader, name, &request) == XR_SUCCESS);
    CHECK(request.layerApiVersion == XR_CURRENT_API_VERSION);

    const auto valid = loader;
    const auto reject = [&](const XrNegotiateLoaderInfo* input, const char* layer_name,
                            XrNegotiateApiLayerRequest* output) {
        CHECK(entry(input, layer_name, output) == XR_ERROR_INITIALIZATION_FAILED);
        if (output)
            CHECK(!output->getInstanceProcAddr && !output->createApiLayerInstance);
    };

    request = fresh;
    reject(nullptr, name, &request);
    reject(&loader, nullptr, &request);
    reject(&loader, "XR_APILAYER_OTHER_candidate", &request);
    reject(&loader, name, nullptr);
    loader.structType = XR_LOADER_INTERFACE_STRUCT_RUNTIME_REQUEST;
    reject(&loader, name, &request);
    loader = valid;
    ++loader.structVersion;
    reject(&loader, name, &request);
    loader = valid;
    --loader.structSize;
    reject(&loader, name, &request);
    loader = valid;
    loader.minInterfaceVersion = 2;
    reject(&loader, name, &request);
    loader = valid;
    loader.maxInterfaceVersion = 0;
    reject(&loader, name, &request);
    loader = valid;
    loader.minApiVersion = XR_MAKE_VERSION(2, 0, 0);
    reject(&loader, name, &request);
    loader = valid;
    loader.maxApiVersion = XR_MAKE_VERSION(0, 9, 0);
    reject(&loader, name, &request);
    request.structType = XR_LOADER_INTERFACE_STRUCT_RUNTIME_REQUEST;
    reject(&valid, name, &request);
    request = fresh;
    ++request.structVersion;
    reject(&valid, name, &request);
    request = fresh;
    --request.structSize;
    reject(&valid, name, &request);

    request = fresh;
    CHECK(entry(&valid, name, &request) == XR_SUCCESS);
    return request;
}

struct Creation {
    XrInstanceCreateInfo info{};
    XrApiLayerCreateInfo chain;
    XrApiLayerNextInfo link;
    XrApiLayerNextInfo tail;

    Creation()
        : chain(header<XrApiLayerCreateInfo>(XR_LOADER_INTERFACE_STRUCT_API_LAYER_CREATE_INFO,
                                             XR_API_LAYER_CREATE_INFO_STRUCT_VERSION)),
          link(header<XrApiLayerNextInfo>(XR_LOADER_INTERFACE_STRUCT_API_LAYER_NEXT_INFO,
                                          XR_API_LAYER_NEXT_INFO_STRUCT_VERSION)),
          tail(link) {
        info.type = XR_TYPE_INSTANCE_CREATE_INFO;
        info.applicationInfo.apiVersion = XR_MAKE_VERSION(1, 0, 0);
        std::strcpy(link.layerName, name);
        std::strcpy(tail.layerName, "XR_APILAYER_MOCK_next");
        chain.nextInfo = &link;
        chain.loaderInstance = &loader_token;
        std::strcpy(chain.settings_file_location, "mock/settings");
        route<0>(true);
    }

    template <int N> void route(bool with_tail) {
        link.next = with_tail ? &tail : nullptr;
        link.nextGetInstanceProcAddr = downstream_lookup<N>;
        link.nextCreateApiLayerInstance = downstream_create<N>;
        expected_info = &info;
        original_chain = &chain;
        expected_tail = link.next;
    }
};

XrInstance create_instances(const XrNegotiateApiLayerRequest& layer, Creation& creation) {
    const auto create = layer.createApiLayerInstance;
    auto& link = creation.link;
    auto& chain = creation.chain;
    auto& info = creation.info;
    const auto saved_link = link;
    const auto saved_chain = chain;
    XrInstance result = initial_handle;
    CHECK(create(nullptr, &chain, &result) == XR_ERROR_VALIDATION_FAILURE);
    CHECK(create(&info, &chain, nullptr) == XR_ERROR_VALIDATION_FAILURE);
    info.type = XR_TYPE_UNKNOWN;
    CHECK(create(&info, &chain, &result) == XR_ERROR_VALIDATION_FAILURE);
    info.type = XR_TYPE_INSTANCE_CREATE_INFO;

    CHECK(create(&info, nullptr, &result) == XR_ERROR_INITIALIZATION_FAILED);
    chain.structType = XR_LOADER_INTERFACE_STRUCT_LOADER_INFO;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    chain = saved_chain;
    ++chain.structVersion;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    chain = saved_chain;
    --chain.structSize;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    chain = saved_chain;
    chain.nextInfo = nullptr;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    chain = saved_chain;
    link.structType = XR_LOADER_INTERFACE_STRUCT_LOADER_INFO;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    ++link.structVersion;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    --link.structSize;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    std::memset(link.layerName, 'x', sizeof(link.layerName));
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    link.nextGetInstanceProcAddr = nullptr;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    link.nextCreateApiLayerInstance = nullptr;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    link.nextGetInstanceProcAddr = layer.getInstanceProcAddr;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    link.nextCreateApiLayerInstance = create;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    link.next = &link;
    CHECK(create(&info, &chain, &result) == XR_ERROR_INITIALIZATION_FAILED);
    link = saved_link;
    CHECK(result == initial_handle && mock[0].create_calls == 0);

    mock[0].create_result = XR_ERROR_RUNTIME_FAILURE;
    CHECK(create(&info, &chain, &result) == XR_ERROR_RUNTIME_FAILURE);
    CHECK(mock[0].create_calls == 1 && result == initial_handle);
    mock[0].create_result = XR_SUCCESS;
    mock[0].null_instance = true;
    CHECK(create(&info, &chain, &result) == XR_ERROR_RUNTIME_FAILURE);
    CHECK(result == XR_NULL_HANDLE);
    mock[0].null_instance = false;

    result = initial_handle;
    CHECK(create(&info, &chain, &result) == XR_SUCCESS);
    CHECK(result == mock[0].handle());
    CHECK(chain.nextInfo == &link && link.next == &creation.tail);
    CHECK(mock[0].create_calls == 3);
    CHECK(mock[0].lookup_calls == 0);
    return result;
}

PFN_xrDestroyInstance exercise_lookup(PFN_xrGetInstanceProcAddr lookup, XrInstance instance,
                                      int route) {
    auto& state = mock[route];
    const int prior = state.lookup_calls;
    PFN_xrVoidFunction fn = nullptr;
    CHECK(lookup(instance, "xrGetInstanceProcAddr", &fn) == XR_SUCCESS);
    CHECK(fn == reinterpret_cast<PFN_xrVoidFunction>(lookup));
    CHECK(lookup(instance, "xrDestroyInstance", &fn) == XR_SUCCESS);
    const auto destroy = reinterpret_cast<PFN_xrDestroyInstance>(fn);
    CHECK(destroy != nullptr && state.lookup_calls == prior);

    CHECK(lookup(instance, "xrGetInstanceProperties", &fn) == XR_SUCCESS);
    XrInstanceProperties properties{};
    properties.type = XR_TYPE_INSTANCE_PROPERTIES;
    CHECK(reinterpret_cast<PFN_xrGetInstanceProperties>(fn)(instance, &properties) == XR_SUCCESS);
    CHECK(properties.runtimeVersion == XR_MAKE_VERSION(1, route, 0));

    CHECK(lookup(instance, "xrMockExtension", &fn) == XR_SUCCESS);
    CHECK(fn == (route == 0 ? reinterpret_cast<PFN_xrVoidFunction>(runtime_properties<0>)
                            : reinterpret_cast<PFN_xrVoidFunction>(runtime_properties<1>)));
    CHECK(lookup(instance, "xrMockUnsupported", &fn) == XR_ERROR_FUNCTION_UNSUPPORTED);
    CHECK(fn == nullptr);
    CHECK(lookup(instance, "xrMockBrokenLookup", &fn) == XR_ERROR_RUNTIME_FAILURE);
    CHECK(fn == nullptr);
    CHECK(state.lookup_calls == prior + 4);

    CHECK(lookup(instance, "xrDestroyInstance", &fn) == XR_SUCCESS);
    CHECK(lookup(instance, nullptr, &fn) == XR_ERROR_VALIDATION_FAILURE && !fn);
    CHECK(lookup(instance, "", &fn) == XR_ERROR_VALIDATION_FAILURE && !fn);
    CHECK(lookup(instance, "xrDestroyInstance", nullptr) == XR_ERROR_VALIDATION_FAILURE);
    CHECK(state.lookup_calls == prior + 4);
    return destroy;
}

void exercise_lifecycle(const XrNegotiateApiLayerRequest& layer) {
    Creation creation;
    const auto first = create_instances(layer, creation);
    creation.route<1>(false);
    auto second = initial_handle;
    CHECK(layer.createApiLayerInstance(&creation.info, &creation.chain, &second) == XR_SUCCESS);
    CHECK(second == mock[1].handle() && first != second);
    CHECK(creation.chain.nextInfo == &creation.link && creation.link.next == nullptr);

    // A duplicate downstream handle must not overwrite the first route.
    auto duplicate = initial_handle;
    CHECK(layer.createApiLayerInstance(&creation.info, &creation.chain, &duplicate) ==
          XR_ERROR_RUNTIME_FAILURE);

    const auto lookup = layer.getInstanceProcAddr;
    auto destroy = exercise_lookup(lookup, first, 0);
    CHECK(destroy == exercise_lookup(lookup, second, 1));
    PFN_xrVoidFunction fn = reinterpret_cast<PFN_xrVoidFunction>(destroy);
    CHECK(lookup(initial_handle, "xrDestroyInstance", &fn) == XR_ERROR_HANDLE_INVALID && !fn);
    CHECK(lookup(XR_NULL_HANDLE, "xrGetInstanceProperties", &fn) == XR_ERROR_HANDLE_INVALID && !fn);
    CHECK(destroy(initial_handle) == XR_ERROR_HANDLE_INVALID);

    mock[0].destroy_lookup_result = XR_ERROR_FUNCTION_UNSUPPORTED;
    CHECK(destroy(first) == XR_ERROR_FUNCTION_UNSUPPORTED);
    CHECK(mock[0].destroy_calls == 0);
    mock[0].destroy_lookup_result = XR_SUCCESS;
    mock[0].null_destroy = true;
    CHECK(destroy(first) == XR_ERROR_RUNTIME_FAILURE);
    CHECK(mock[0].destroy_calls == 0);
    mock[0].null_destroy = false;
    mock[0].destroy_result = XR_ERROR_RUNTIME_FAILURE;
    CHECK(destroy(first) == XR_ERROR_RUNTIME_FAILURE);
    CHECK(mock[0].destroy_calls == 1);
    CHECK(lookup(first, "xrMockExtension", &fn) == XR_SUCCESS);
    mock[0].destroy_result = XR_SUCCESS;
    CHECK(destroy(first) == XR_SUCCESS);
    CHECK(mock[0].destroy_calls == 2);
    CHECK(destroy(first) == XR_ERROR_HANDLE_INVALID);
    CHECK(lookup(first, "xrMockExtension", &fn) == XR_ERROR_HANDLE_INVALID && !fn);
    CHECK(lookup(second, "xrMockExtension", &fn) == XR_SUCCESS);
    CHECK(destroy(second) == XR_SUCCESS);
    CHECK(mock[1].destroy_calls == 1);

    // A destroyed handle can be reused with a new registry entry.
    creation.route<0>(false);
    auto reused = initial_handle;
    CHECK(layer.createApiLayerInstance(&creation.info, &creation.chain, &reused) == XR_SUCCESS);
    CHECK(reused == first);
    CHECK(destroy(reused) == XR_SUCCESS);
    CHECK(mock[0].destroy_calls == 3);
}
} // namespace

int main(int argc, char** argv) {
    CHECK(argc == 2);
    void* library = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!library) {
        std::cerr << dlerror() << '\n';
        return 1;
    }
    const auto negotiate_entry = reinterpret_cast<PFN_xrNegotiateLoaderApiLayerInterface>(
        dlsym(library, "xrNegotiateLoaderApiLayerInterface"));
    CHECK(negotiate_entry != nullptr);
    CHECK(dlsym(library, "xrCreateInstance") == nullptr);
    const auto layer = negotiate(negotiate_entry);
    std::cout << "PASS negotiation and malformed metadata\n";
    exercise_lifecycle(layer);
    std::cout << "PASS chain forwarding, per-instance dispatch and lifecycle\n";
    CHECK(dlclose(library) == 0);
}

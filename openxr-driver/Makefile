# Build the katwalk-linux OpenXR API layer (.so). Run 'make' here; needs a C++ toolchain.
#   On an immutable distro, build inside a toolbox/distrobox with gcc + make. The HUD path also
#   needs Vulkan headers in the build env (OpenXR headers are bundled); libvulkan
#   is loaded at runtime via dlopen, so there is no link-time Vulkan dependency.
# -Wno-missing-field-initializers: OpenXR/Vulkan structs are zero-init via {XR_TYPE_x}; the rest
#   of each struct is value-initialized to zero on purpose, so the -Wextra note is just noise.
OPENXR ?= openxr/headers
VULKAN ?=
CXX    ?= g++

# Single source of truth for the project / HUD version.
VERSION := $(strip $(shell cat ../VERSION))
VULKAN_CPPFLAGS = $(if $(VULKAN),-isystem $(VULKAN))
CXXFLAGS = -std=c++20 -O2 -g -fPIC -Wall -Wextra -Wpedantic -Werror -Wno-missing-field-initializers -D_GLIBCXX_ASSERTIONS -DKATWALK_VERSION='"$(VERSION)"' -isystem $(OPENXR) -I../cpp-native/include $(VULKAN_CPPFLAGS)

# Dynamic libstdc++ is available on the target Linux host. Opt into static
# linking only when the build environment has the static development archive.
STATIC_STDLIB ?= 0
ifeq ($(STATIC_STDLIB),1)
LDFLAGS += -static-libstdc++ -static-libgcc
endif

OUT = bin/libkatwalk_xr_layer.so
TEST = bin/walk-input-test
HUD_TEST = bin/hud-frame-test
BINDING_TEST = bin/movement-binding-test
MERGE_TEST = bin/walk-merge-test
ENUM_TEST = bin/swapchain-enumeration-test
FRAME_OUTPUT_TEST = bin/frame-output-test
VULKAN_TEST = bin/vulkan-hud-policy-test
TEST_CXXFLAGS ?= -std=c++20 -O2 -g -Wall -Wextra -Wpedantic -Werror -D_GLIBCXX_ASSERTIONS -pthread -Isrc -I../cpp-native/include

$(OUT): src/layer.cpp src/katwalk_shm.h src/walk_input.hpp src/vr_input_paths.hpp src/walk_merge.hpp src/hud_frame_reader.hpp src/movement_binding.hpp src/output_status.hpp src/frame_output.hpp src/vulkan_hud_policy.hpp src/swapchain_enumeration.hpp ../cpp-native/include/safety.hpp ../VERSION
	@mkdir -p $(dir $(OUT))
	@printf '#include <vulkan/vulkan.h>\n' | $(CXX) $(VULKAN_CPPFLAGS) -fsyntax-only -x c++ - || { \
	  echo ""; \
	  echo "ERROR: Vulkan header probe failed. The production OpenXR layer requires Vulkan headers." >&2; \
	  echo "Install vulkan-headers (Fedora) or libvulkan-dev (Ubuntu/Debian)," >&2; \
	  echo "or set VULKAN to an include directory containing vulkan/vulkan.h." >&2; \
	  echo ""; \
	  exit 1; }
	$(CXX) $(CXXFLAGS) -shared $< -o $@ $(LDFLAGS)
	@echo "built $@"

clean:
	rm -f $(OUT) bin/walk-input-test bin/walk-input-test-asan bin/walk-input-test-tsan \
	  bin/hud-frame-test bin/hud-frame-test-asan bin/hud-frame-test-tsan bin/movement-binding-test \
	  $(FRAME_OUTPUT_TEST) $(VULKAN_TEST) $(MERGE_TEST) $(ENUM_TEST)

$(TEST): tests/walk_input_test.cpp src/walk_merge.hpp src/walk_input.hpp src/vr_input_paths.hpp src/katwalk_shm.h ../cpp-native/include/safety.hpp
	@mkdir -p $(dir $(TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@ $(LDFLAGS)

$(HUD_TEST): tests/hud_frame_test.cpp src/hud_frame_reader.hpp src/katwalk_shm.h ../cpp-native/include/safety.hpp
	@mkdir -p $(dir $(HUD_TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@ $(LDFLAGS)

$(BINDING_TEST): tests/movement_binding_test.cpp src/movement_binding.hpp
	@mkdir -p $(dir $(BINDING_TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@

$(MERGE_TEST): tests/walk_merge_test.cpp src/walk_merge.hpp src/walk_input.hpp src/katwalk_shm.h ../cpp-native/include/safety.hpp
	@mkdir -p $(dir $(MERGE_TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@

$(ENUM_TEST): tests/swapchain_enumeration_test.cpp src/swapchain_enumeration.hpp
	@mkdir -p $(dir $(ENUM_TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@

$(FRAME_OUTPUT_TEST): tests/frame_output_test.cpp src/frame_output.hpp src/katwalk_shm.h ../cpp-native/include/safety.hpp
	@mkdir -p $(dir $(FRAME_OUTPUT_TEST))
	$(CXX) $(TEST_CXXFLAGS) $< -o $@ $(LDFLAGS)

$(VULKAN_TEST): tests/vulkan_hud_policy_test.cpp src/vulkan_hud_policy.hpp
	@mkdir -p $(dir $(VULKAN_TEST))
	$(CXX) $(TEST_CXXFLAGS) $(VULKAN_CPPFLAGS) $< -o $@

# Header-only policy tests: require Vulkan SDK headers, not a loader or GPU.
test-vulkan: $(VULKAN_TEST)
	./$(VULKAN_TEST)

test: $(TEST) $(HUD_TEST) $(BINDING_TEST) $(FRAME_OUTPUT_TEST) $(MERGE_TEST) $(ENUM_TEST)
	./$(TEST)
	./$(HUD_TEST)
	./$(BINDING_TEST)
	./$(FRAME_OUTPUT_TEST)
	./$(MERGE_TEST)
	./$(ENUM_TEST)

.PHONY: clean test test-vulkan test-asan test-tsan

test-asan:
	@tmp=$$(mktemp "$${TMPDIR:-/tmp}/katwalk-openxr-asan.XXXXXX"); \
	  trap 'rm -f "$$tmp"' EXIT; \
	  printf 'int main() { return 0; }\n' | $(CXX) -x c++ -fsanitize=address,undefined - -o "$$tmp" \
	  >/dev/null 2>&1 || { echo 'ASan/UBSan runtime libraries are missing or not linkable.' >&2; exit 2; }
	$(MAKE) TEST=bin/walk-input-test-asan HUD_TEST=bin/hud-frame-test-asan TEST_CXXFLAGS='-std=c++20 -O1 -g3 -Wall -Wextra -Wpedantic -Werror -D_GLIBCXX_ASSERTIONS -fno-omit-frame-pointer -fsanitize=address,undefined -pthread -Isrc -I../cpp-native/include' LDFLAGS='-fsanitize=address,undefined' bin/walk-input-test-asan bin/hud-frame-test-asan
	ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1 ./bin/walk-input-test-asan
	ASAN_OPTIONS=detect_leaks=1:halt_on_error=1 UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1 ./bin/hud-frame-test-asan

test-tsan:
	@tmp=$$(mktemp "$${TMPDIR:-/tmp}/katwalk-openxr-tsan.XXXXXX"); \
	  trap 'rm -f "$$tmp"' EXIT; \
	  printf 'int main() { return 0; }\n' | $(CXX) -x c++ -fsanitize=thread - -o "$$tmp" \
	  >/dev/null 2>&1 || { echo 'TSan runtime library is missing or not linkable.' >&2; exit 2; }
	$(MAKE) TEST=bin/walk-input-test-tsan HUD_TEST=bin/hud-frame-test-tsan TEST_CXXFLAGS='-std=c++20 -O1 -g3 -Wall -Wextra -Wpedantic -Werror -D_GLIBCXX_ASSERTIONS -fno-omit-frame-pointer -fsanitize=thread -pthread -Isrc -I../cpp-native/include' LDFLAGS='-fsanitize=thread' bin/walk-input-test-tsan bin/hud-frame-test-tsan
	TSAN_OPTIONS=halt_on_error=1 ./bin/walk-input-test-tsan
	TSAN_OPTIONS=halt_on_error=1 ./bin/hud-frame-test-tsan

CXX ?= c++
SDK_HEADERS := ../../openxr-driver/openxr/headers
CPPFLAGS += -I$(SDK_HEADERS)
CXXFLAGS ?= -O2 -g
CXXFLAGS += -std=c++17 -Wall -Wextra -Wpedantic -Werror -pthread
VULKAN_HUD ?= 0
ifeq ($(VULKAN_HUD),1)
BUILD ?= build/vulkan
CPPFLAGS += -DKATWALK_VULKAN_HUD
VULKAN_TEST := $(BUILD)/hud_integration_test
VULKAN_MOCK := $(BUILD)/libmock_vulkan.so
else
BUILD ?= build
endif
LIB := $(BUILD)/libkatwalk_loader_candidate.so
TEST := $(BUILD)/mock_runtime_test
MOVEMENT_TEST := $(BUILD)/movement_test
POSE_TEST := $(BUILD)/pose_test
HUD_TEST := $(BUILD)/hud_test
TEST_LIB := $(BUILD)/libkatwalk_loader_candidate_test_io.so
HEADERS := $(SDK_HEADERS)/openxr.h $(SDK_HEADERS)/openxr_loader_negotiation.h $(SDK_HEADERS)/openxr_platform_defines.h
ifeq ($(VULKAN_HUD),1)
HEADERS += $(SDK_HEADERS)/openxr_platform.h
endif

.PHONY: all test clean
all: $(LIB)

$(BUILD):
	mkdir -p $@

SOURCES := layer.cpp movement_input.cpp movement_binding.cpp pose_tracking.cpp pose_record.cpp hud_record.cpp hud_swapchain.cpp hud_vulkan.cpp
MOVEMENT_HEADERS := movement_input.hpp movement_binding.hpp pose_tracking.hpp pose_record.hpp hud_record.hpp hud_swapchain.hpp

$(LIB): $(SOURCES) $(MOVEMENT_HEADERS) $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -fPIC -fvisibility=hidden -fvisibility-inlines-hidden -shared $(LDFLAGS) -o $@ $(SOURCES) -ldl

$(TEST_LIB): $(SOURCES) $(MOVEMENT_HEADERS) $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -DKATWALK_TEST_IO -fPIC -fvisibility=hidden -fvisibility-inlines-hidden -shared $(LDFLAGS) -o $@ $(SOURCES) -ldl

$(TEST): mock_runtime_test.cpp $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $(LDFLAGS) -o $@ $< -ldl

$(MOVEMENT_TEST): movement_test.cpp movement_input.cpp $(MOVEMENT_HEADERS) $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $(LDFLAGS) -o $@ movement_test.cpp movement_input.cpp -ldl

$(POSE_TEST): pose_test.cpp pose_record.hpp pose_tracking.hpp $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $(LDFLAGS) -o $@ $< -ldl

$(HUD_TEST): hud_test.cpp hud_record.cpp hud_swapchain.cpp hud_record.hpp hud_swapchain.hpp $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $(LDFLAGS) -o $@ hud_test.cpp hud_record.cpp hud_swapchain.cpp

ifeq ($(VULKAN_HUD),1)
$(VULKAN_MOCK): mock_vulkan.cpp mock_vulkan.hpp hud_record.hpp $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -fPIC -shared $(LDFLAGS) -o $@ $<

$(VULKAN_TEST): hud_integration_test.cpp mock_vulkan.hpp hud_record.hpp $(HEADERS) | $(BUILD)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $(LDFLAGS) -o $@ $< -ldl
endif

test: $(LIB) $(TEST) $(MOVEMENT_TEST) $(POSE_TEST) $(HUD_TEST) $(TEST_LIB) $(VULKAN_TEST) $(VULKAN_MOCK)
	$(TEST) $(LIB)
	$(MOVEMENT_TEST) $(LIB)
	$(POSE_TEST) $(TEST_LIB)
	$(HUD_TEST)
ifeq ($(VULKAN_HUD),1)
	$(VULKAN_TEST) $(TEST_LIB) $(VULKAN_MOCK)
endif

clean:
	rm -f $(LIB) $(TEST) $(MOVEMENT_TEST) $(POSE_TEST) $(HUD_TEST) $(TEST_LIB) $(VULKAN_TEST) $(VULKAN_MOCK)

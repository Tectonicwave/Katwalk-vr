CXX ?= g++
CPPFLAGS += -Iinclude -I../openxr-driver/src
VERSION := $(strip $(shell cat ../VERSION))
CPPFLAGS += -DKATWALK_VERSION='"$(VERSION)"'
CXXFLAGS ?= -O2 -g
CXXFLAGS += -std=c++20 -Wall -Wextra -Wpedantic -Werror -Wformat=2 -Wnull-dereference -D_GLIBCXX_ASSERTIONS -pthread
LDLIBS += -pthread
OVERLAY_LIBS ?= -l:libcairo.so.2
BIN ?= bin
OBJ ?= build
TARGETS := $(BIN)/katwalkd-cpp $(BIN)/katwalk-overlay $(BIN)/katwalk-tools $(BIN)/katwalk-gamepad
TOOLS_OBJECTS := $(OBJ)/tools.o $(OBJ)/usb_tools.o
DAEMON_OBJECTS := $(OBJ)/daemon.o $(OBJ)/sensor_decoder.o $(OBJ)/locomotion.o \
	$(OBJ)/vr_output.o $(OBJ)/motion_recorder.o $(TOOLS_OBJECTS)
KOKORO_MODEL_DIR ?=
KOKORO_VOCAB := $(abspath vendor/kokoro-onnx-0.5.0/config.json)
VOICEGEN_CPPFLAGS := -Ivendor/espeak-ng-1.52.0 -Ivendor/onnxruntime-1.26.0 \
	-DKATWALK_KOKORO_VOCAB_DEFAULT='"$(KOKORO_VOCAB)"'
VOICEGEN_LIBS := -l:libespeak-ng.so.1 -l:libonnxruntime.so.1 -lz

.PHONY: public-boundary all clean test test-asan test-tsan analyze check voicegen voicegen-test
all: $(TARGETS)

$(OBJ)/%.o: src/%.cpp ../VERSION
	@mkdir -p $(OBJ)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -MMD -MP -c $< -o $@

$(BIN)/katwalkd-cpp: $(OBJ)/daemon_main.o $(DAEMON_OBJECTS)
	@mkdir -p $(BIN)
	$(CXX) $(LDFLAGS) $^ $(LDLIBS) -o $@

$(BIN)/katwalk-gamepad: $(OBJ)/gamepad_main.o $(DAEMON_OBJECTS)
	@mkdir -p $(BIN)
	$(CXX) $(LDFLAGS) $^ $(LDLIBS) -o $@

$(BIN)/katwalk-overlay: $(OBJ)/overlay_main.o $(OBJ)/renderer.o
	@mkdir -p $(BIN)
	$(CXX) $(LDFLAGS) $^ $(LDLIBS) $(OVERLAY_LIBS) -o $@

$(BIN)/katwalk-tools: $(OBJ)/tools_main.o $(TOOLS_OBJECTS)
	@mkdir -p $(BIN)
	$(CXX) $(LDFLAGS) $^ $(LDLIBS) -o $@

# The Kokoro authoring tool is intentionally opt-in and is not part of `all`
# or any production daemon/runtime target. It links the GPL eSpeak NG library.
$(OBJ)/voice_generator.o: CPPFLAGS += $(VOICEGEN_CPPFLAGS)
$(BIN)/katwalk-voicegen: $(OBJ)/voice_generator_main.o $(OBJ)/voice_generator.o
	@mkdir -p $(BIN)
	$(CXX) $(LDFLAGS) $^ $(LDLIBS) $(VOICEGEN_LIBS) -o $@

$(BIN)/voice-generator-test: tests/voice_generator_test.cpp $(OBJ)/voice_generator.o
	@mkdir -p $(BIN)
	$(CXX) $(CPPFLAGS) $(VOICEGEN_CPPFLAGS) $(CXXFLAGS) $^ $(LDFLAGS) $(LDLIBS) $(VOICEGEN_LIBS) -o $@

voicegen: $(BIN)/katwalk-voicegen

voicegen-test: $(BIN)/voice-generator-test
	@test -n "$(KOKORO_MODEL_DIR)" || { echo "Specify KOKORO_MODEL_DIR with the local voice model directory."; exit 2; }
	$(BIN)/voice-generator-test "$(KOKORO_MODEL_DIR)" "$(KOKORO_VOCAB)"

$(BIN)/common-test: tests/common_test.cpp include/common.hpp include/config.hpp
	@mkdir -p $(BIN)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $< $(LDFLAGS) $(LDLIBS) -o $@

$(BIN)/safety-test: tests/safety_test.cpp include/safety.hpp
	@mkdir -p $(BIN)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $< $(LDFLAGS) $(LDLIBS) -o $@

$(BIN)/daemon-parity-test: tests/daemon_parity_test.cpp $(DAEMON_OBJECTS)
	@mkdir -p $(BIN)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $^ $(LDFLAGS) $(LDLIBS) -o $@

$(BIN)/reference-parity-test: tests/reference_parity_test.cpp $(DAEMON_OBJECTS)
	@mkdir -p $(BIN)
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) $^ $(LDFLAGS) $(LDLIBS) -o $@

public-boundary:
	bash ../scripts/check-public-boundary.sh --self-test
	bash ../scripts/check-public-boundary.sh

test: public-boundary all $(BIN)/common-test $(BIN)/safety-test $(BIN)/daemon-parity-test $(BIN)/reference-parity-test
	$(BIN)/safety-test
	$(BIN)/common-test
	$(BIN)/daemon-parity-test
	$(BIN)/reference-parity-test
	$(BIN)/katwalkd-cpp --self-test
	$(BIN)/katwalk-overlay --self-test
	$(BIN)/katwalk-tools self-test
	bash -n ../run
	bash tests/launcher_test.sh
	$(MAKE) -C ../openxr-driver test

# Keep diagnostic artifacts isolated from the optimized production binaries.
# ASan includes LeakSanitizer on supported Linux toolchains.
test-asan:
	@tmp=$$(mktemp "$${TMPDIR:-/tmp}/katwalk-asan-link.XXXXXX"); \
	  trap 'rm -f "$$tmp"' EXIT; \
	  printf 'int main() { return 0; }\n' | $(CXX) -x c++ -fsanitize=address,undefined - -o "$$tmp" \
	  >/dev/null 2>&1 || { echo 'ASan/UBSan runtime libraries are missing or not linkable; install the compiler sanitizer runtimes.' >&2; exit 2; }
	ASAN_OPTIONS=detect_leaks=1:halt_on_error=1:strict_string_checks=1 \
	UBSAN_OPTIONS=halt_on_error=1:print_stacktrace=1 \
	$(MAKE) BIN=bin-asan OBJ=build-asan \
	  CXXFLAGS='-O1 -g3 -std=c++20 -Wall -Wextra -Wpedantic -Werror -Wformat=2 -Wnull-dereference -D_GLIBCXX_ASSERTIONS -fno-omit-frame-pointer -fsanitize=address,undefined -pthread' \
	  LDFLAGS='-fsanitize=address,undefined' test
	$(MAKE) -C ../openxr-driver test-asan

# ThreadSanitizer must be a separate build from ASan/UBSan.
# Keep null-dereference diagnostics in the ASan/UBSan and GCC -fanalyzer lanes;
# GCC 15 emits a false positive from the vendored nlohmann header at -O1 when
# combining that warning with TSan. All other warnings remain errors here.
test-tsan:
	@tmp=$$(mktemp "$${TMPDIR:-/tmp}/katwalk-tsan-link.XXXXXX"); \
	  trap 'rm -f "$$tmp"' EXIT; \
	  printf 'int main() { return 0; }\n' | $(CXX) -x c++ -fsanitize=thread - -o "$$tmp" \
	  >/dev/null 2>&1 || { echo 'TSan runtime library is missing or not linkable; install the compiler sanitizer runtime.' >&2; exit 2; }
	TSAN_OPTIONS=halt_on_error=1:second_deadlock_stack=1 \
	$(MAKE) BIN=bin-tsan OBJ=build-tsan \
	  CXXFLAGS='-O1 -g3 -std=c++20 -Wall -Wextra -Wpedantic -Werror -Wformat=2 -D_GLIBCXX_ASSERTIONS -fno-omit-frame-pointer -fsanitize=thread -pthread' \
	  LDFLAGS='-fsanitize=thread' test
	$(MAKE) -C ../openxr-driver test-tsan

# GCC's interprocedural/static diagnostics; use a separate object directory.
analyze:
	$(MAKE) BIN=bin-analyzer OBJ=build-analyzer \
	  CXXFLAGS='-O0 -g -std=c++20 -Wall -Wextra -Wpedantic -Werror -Wformat=2 -Wnull-dereference -D_GLIBCXX_ASSERTIONS -fanalyzer -Wno-error=analyzer-malloc-leak -Wno-error=analyzer-use-of-uninitialized-value -pthread' test

check: test test-asan test-tsan analyze

clean:
	rm -rf build build-asan build-tsan build-analyzer bin bin-asan bin-tsan bin-analyzer
	$(MAKE) -C ../openxr-driver clean

-include $(wildcard $(OBJ)/*.d)

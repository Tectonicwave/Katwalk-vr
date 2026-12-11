CXX ?= g++
CXXFLAGS = -std=c++20 -O2 -g -fPIC -fvisibility=hidden -Wall -Wextra -Wpedantic -Werror -D_GLIBCXX_ASSERTIONS -isystem openvr/headers -I../openxr-driver/src -I../cpp-native/include
OUT = katwalk/bin/linux64/driver_katwalk.so
TEST = katwalk/bin/linux64/driver-test

$(OUT): src/driver_katwalk.cpp openvr/headers/openvr_driver.h ../openxr-driver/src/walk_input.hpp ../openxr-driver/src/vr_input_paths.hpp ../openxr-driver/src/output_status.hpp ../openxr-driver/src/katwalk_shm.h ../cpp-native/include/safety.hpp
	mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -shared -pthread -Wl,-z,defs $< -o $@

.PHONY: test clean
$(TEST): tests/driver_test.cpp src/driver_katwalk.cpp ../openxr-driver/src/walk_input.hpp ../openxr-driver/src/vr_input_paths.hpp ../openxr-driver/src/output_status.hpp ../openxr-driver/src/katwalk_shm.h ../cpp-native/include/safety.hpp openvr/headers/openvr_driver.h
	mkdir -p $(dir $@)
	$(CXX) $(CXXFLAGS) -pthread $< -o $@

test: $(OUT) $(TEST)
	./$(TEST)
	$(MAKE) -C ../openxr-driver test
	nm -D --defined-only $(OUT) | grep -w HmdDriverFactory

clean:
	rm -f $(OUT) $(TEST)

CXX ?= c++
SDK ?= ../../openvr-driver/openvr/headers
CPPFLAGS += -isystem $(SDK)
CXXFLAGS += -std=c++20 -Wall -Wextra -Wpedantic -Werror -O2
DRIVER := build/stridebridge/bin/linux64/driver_stridebridge.so
SOURCES := driver.cpp transport.cpp
HEADERS := driver.hpp transport.hpp

.PHONY: all test clean
all: $(DRIVER)

$(DRIVER): $(SOURCES) $(HEADERS) driver.vrdrivermanifest resources/input/treadmill_profile.json
	mkdir -p $(dir $@) build/stridebridge/resources/input
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) -fPIC -fvisibility=hidden -shared $(SOURCES) -o $@
	cp driver.vrdrivermanifest build/stridebridge/
	cp resources/input/treadmill_profile.json build/stridebridge/resources/input/

build/tests: tests.cpp $(SOURCES) $(HEADERS)
	mkdir -p build
	$(CXX) $(CPPFLAGS) $(CXXFLAGS) tests.cpp $(SOURCES) -o $@

test: all build/tests
	./build/tests
	nm -D --defined-only $(DRIVER) | grep ' T HmdDriverFactory$$'

clean:
	rm -rf build

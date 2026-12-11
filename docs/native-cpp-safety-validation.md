# Native C++ safety validation record

Last verified: 2026-12-11 (local offline host).

## Passed

- `make -C cpp-native -j2 test` — passed. Includes shared safety primitive tests,
  common/config tests, daemon parity, reference parity, daemon self-test,
  overlay self-test, 51 device-tool offline checks, launcher lifecycle tests and
  the OpenXR input freshness/recovery suite.
- `make -C cpp-native -j1 analyze` — passed with GCC `-fanalyzer`, strict warnings
  and `-Werror`; the analyzer-built binaries also passed the complete offline suite.
- `make -C openxr-driver -B -j2 VULKAN=<local SDK include>` — passed for the full
  OpenXR layer using C++20 and `-Werror`.
- `make -C openxr-driver test` — passed.
- `make -C cpp-native voicegen-test KOKORO_MODEL_DIR="/path/to/kokoro-model"`
  — passed, including the native eSpeak/ONNX path and eleven-prompt validation.
- `make -C cpp-native voicegen` — passed; `ldd` resolved the installed eSpeak NG,
  ONNX Runtime and zlib libraries.
- `ldd -r openxr-driver/bin/libkatwalk_xr_layer.so` — passed with no unresolved
  dynamic symbols.
- `git diff --check` — passed.

## Blocked by host packages, not source failures

- `make -C cpp-native test-asan` was attempted but linking failed because the host
  lacks the ASan runtime (`/usr/lib64/libasan.so.8.0.0` is absent). RPM queries also
  reported `libasan`, `libtsan` and `libubsan` are not installed.
- TSan was not run because its runtime is absent. Do not count this as a pass.
- Clang-Tidy, Cppcheck and Valgrind are not installed on this host; no results are
  claimed for them.

## Not performed

- No treadmill/receiver firmware changes, USB device access, headset/game launch,
  or live device validation was performed as part of this offline pass.
- No sanitizer-based zero-leak claim is made until the required runtimes are
  available and the separate ASan/UBSan/LSan and TSan lanes pass.

The verified claim is limited to the tests and tools listed above. It is not a
mathematical proof that every possible execution is free of leaks or undefined
behaviour.

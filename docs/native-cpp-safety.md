# Native C++ safety standard

This is a required engineering standard for every first-party C++ translation unit in
`cpp-native/` and `openxr-driver/`. The shared implementation lives in
`cpp-native/include/safety.hpp`; do not add a subsystem-specific owning wrapper when
the shared primitive covers the resource.

## 1. Ownership and lifetime

- Owning file descriptors use `kat::safety::UniqueFd`. Raw `int` descriptors are permitted
  only as borrowed parameters/return values with an explicit lifetime contract.
- Owning mappings use `kat::safety::MappedRegion`. Validate the backing file's type and
  length before mapping it. Keep the descriptor alive until mapping succeeds.
- Locks use a scoped lock owner; every successful `flock(LOCK_*)` has one owner and
  a deterministic unlock path.
- `FILE*` and other C handles use a `unique_ptr` with the correct deleter or the
  shared typed owner. Never hand-roll a boolean `closed` flag around a resource.
- Vulkan/OpenXR and other C API handles must be explicitly classified as borrowed
  or owned. Every successful create/allocate/map has one matching destroy/free/unmap
  on normal shutdown and every partial-initialization failure path. Do not destroy
  handles owned by the OpenXR runtime or the caller.
- Owning types are move-only. Do not use `shared_ptr` to avoid deciding ownership.
- No detached threads. A thread must have a clear stop signal and a join owner;
  prefer `std::jthread`/`stop_token` where appropriate. Do not destroy state while a
  worker can still access it.
- Constructors must be exception-safe: if step N fails, resources acquired in steps
  1..N-1 are released automatically and external devices are left in a safe state.
- Destructors must not throw. Operations whose failure matters expose an explicit
  checked `close`/`stop` method; destructors are final best-effort cleanup only.

## 2. Bounds, arithmetic and wire formats

- Public byte-buffer boundaries use `std::span` (C++20). Pointer/length pairs are
  limited to ABI or OS APIs and are validated at their boundary.
- Validate lengths before every decode, `memcpy`, `memmove`, indexing operation,
  allocation or mapping. Check multiplication/addition before computing byte sizes.
- No `operator[]` on externally supplied or unvalidated indices. Use checked access
  or prove the range immediately before the access.
- Validate file type, identity and size after opening, not only during discovery.
  For replaceable paths, compare the opened descriptor with the current path before
  trusting it.
- Preserve wire/HUD ABI layouts with static assertions and exact-size tests. Never
  change a packed/shared struct to make a test pass.
- Ordinary stream/file I/O uses exact helpers that handle `EINTR`, partial transfers
  and EOF explicitly. `write_all` is only for ordinary files/configuration/PCM streams;
  `pread_exact` is for regular-file snapshots followed by consistency validation.
- Fixed-size HID, shared-memory, laser, pose and other protocol records use exactly one
  `write`/`pwrite` syscall through `write_frame_once`/`pwrite_frame_once`. Never retry
  `EINTR` or complete a short frame with another syscall; fail closed instead.

## 3. Concurrency and failure handling

- Shared mutable state is protected by a mutex/atomic protocol whose memory ordering
  and lifetime are documented. `volatile` is not a synchronization primitive.
- No raw pointer/reference may outlive its owner or cross an asynchronous boundary
  without a documented stable owner.
- Device removal, truncated/replaced files, short I/O and failed initialization must
  fail closed and neutralize locomotion outputs before reconnect/retry.
- Do not swallow errors. Cleanup may be best-effort in a destructor, but explicit
  shutdown and state transitions must report failures and continue independent safety
  actions (for example, attempt STOP even when SLEEP fails).
- Avoid allocations in real-time render/input loops. Use fixed-size arrays, spans and
  preallocated buffers where measured and appropriate; safety checks must not add
  unbounded work to the hot path.

## 4. Required verification lanes

The native C++ suite must pass in distinct build directories for:

1. Optimized release build and offline tests.
2. AddressSanitizer + UndefinedBehaviorSanitizer, with LeakSanitizer enabled.
3. ThreadSanitizer as a separate build (never combined with ASan).
4. GCC `-fanalyzer` and strict compiler warnings treated as errors.
5. Repeated construction/destruction, failed partial initialization, short/error I/O,
   file replacement/truncation, worker shutdown and device-loss simulations.

Use Valgrind or Clang-Tidy when installed; absence of those optional tools is recorded,
not misreported as a pass. Sanitizer builds are diagnostics, not performance builds.
Compare release performance separately and reject material regressions in the render,
sensor polling or input publication hot paths.

## 5. Acceptance wording

The acceptance claim is **zero observed findings in the stated tests and tools**, not
an absolute proof that no execution can ever leak or invoke undefined behaviour.
Every suppressed finding needs a specific explanation and owner; no blanket suppressions
or silent fallbacks. Hardware/headset validation remains a separate gate and is never
implied by offline sanitizer success.

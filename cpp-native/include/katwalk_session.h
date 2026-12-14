#ifndef KATWALK_SESSION_H
#define KATWALK_SESSION_H
#include "katwalk_protocol.h"

#ifdef __cplusplus
extern "C" {
#endif

#define KATWALK_GAIT_UNKNOWN 0u
#define KATWALK_GAIT_WALKING 1u
#define KATWALK_GAIT_RUNNING 2u
#define KATWALK_GROUND_LEFT 1u
#define KATWALK_GROUND_RIGHT 2u
#define KATWALK_TELEMETRY_HEADING_VALID 1u
#define KATWALK_TELEMETRY_GROUND_VALID 2u

/* Raw observer deltas are optical candidate transitions, not device-issued
 * counters or authenticated proof. Timestamp is ns since reader start.
 * No struct can be imported as a trusted event by the recorder. */
typedef struct katwalk_telemetry_frame {
    uint32_t struct_size;
    uint32_t abi_version;
    uint64_t monotonic_ns;
    uint32_t left_step_delta;
    uint32_t right_step_delta;
    uint32_t gait_state;
    float heading_degrees;
    uint32_t ground_contact_flags;
    uint32_t known_fields;
} katwalk_telemetry_frame_t;

#ifdef __cplusplus
}
static_assert(sizeof(katwalk_telemetry_frame_t) == 40);
static_assert(alignof(katwalk_telemetry_frame_t) == 8);
static_assert(offsetof(katwalk_telemetry_frame_t, monotonic_ns) == 8);
static_assert(offsetof(katwalk_telemetry_frame_t, known_fields) == 36);
#else
_Static_assert(sizeof(katwalk_telemetry_frame_t) == 40, "telemetry ABI size");
_Static_assert(_Alignof(katwalk_telemetry_frame_t) == 8, "telemetry ABI alignment");
_Static_assert(offsetof(katwalk_telemetry_frame_t, monotonic_ns) == 8, "timestamp offset");
_Static_assert(offsetof(katwalk_telemetry_frame_t, known_fields) == 36, "flags offset");
#endif
#endif

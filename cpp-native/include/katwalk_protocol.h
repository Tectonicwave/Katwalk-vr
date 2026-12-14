#ifndef KATWALK_PROTOCOL_H
#define KATWALK_PROTOCOL_H
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Host ABI, not a USB packet layout. Unknown fields are zero with their
 * validity bit clear. Strings are UTF-8, NUL-terminated, never truncated. */
#define KATWALK_ABI_VERSION 1u
#define KATWALK_USB_VID 0xc4f4u
#define KATWALK_PID_C2_RECEIVER 0x2f37u
#define KATWALK_PID_C2_RECEIVER_ALT 0x3f37u
#define KATWALK_PID_RECEIVER 0x3f12u
#define KATWALK_PID_BASE 0xbf12u
#define KATWALK_SERIAL_BYTES 64u
#define KATWALK_FIRMWARE_BYTES 32u
#define KATWALK_SENSOR_LEFT 1u
#define KATWALK_SENSOR_RIGHT 2u
#define KATWALK_SENSOR_WAIST 4u
#define KATWALK_KNOWN_RECEIVER_SN 1u
#define KATWALK_KNOWN_CONNECTIONS 2u
#define KATWALK_KNOWN_FIRMWARE 4u
#define KATWALK_KNOWN_LEFT_SN 8u
#define KATWALK_KNOWN_RIGHT_SN 16u
#define KATWALK_KNOWN_WAIST_SN 32u
#define KATWALK_KNOWN_DEVICE_TYPE 64u
#define KATWALK_KNOWN_VEHICLE_HUB 128u

typedef struct katwalk_device_identity {
    uint32_t struct_size;
    uint32_t abi_version;
    uint8_t receiver_sn[KATWALK_SERIAL_BYTES];
    uint8_t left_sensor_sn[KATWALK_SERIAL_BYTES];
    uint8_t right_sensor_sn[KATWALK_SERIAL_BYTES];
    uint8_t waist_sensor_sn[KATWALK_SERIAL_BYTES];
    uint8_t firmware_version[KATWALK_FIRMWARE_BYTES];
    uint16_t usb_vendor;
    uint16_t usb_product;
    uint32_t device_type;
    uint32_t vehicle_hub;
    uint32_t sensor_connection_mask;
    uint32_t known_fields;
} katwalk_device_identity_t;

#ifdef __cplusplus
}
static_assert(sizeof(katwalk_device_identity_t) == 316);
static_assert(alignof(katwalk_device_identity_t) == 4);
static_assert(offsetof(katwalk_device_identity_t, usb_vendor) == 296);
static_assert(offsetof(katwalk_device_identity_t, known_fields) == 312);
#else
_Static_assert(sizeof(katwalk_device_identity_t) == 316, "identity ABI size");
_Static_assert(_Alignof(katwalk_device_identity_t) == 4, "identity ABI alignment");
_Static_assert(offsetof(katwalk_device_identity_t, usb_vendor) == 296, "identity USB offset");
_Static_assert(offsetof(katwalk_device_identity_t, known_fields) == 312, "identity flags offset");
#endif
#endif

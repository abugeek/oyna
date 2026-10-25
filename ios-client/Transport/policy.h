#ifndef ORCHARDPANE_POLICY_H
#define ORCHARDPANE_POLICY_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* One decoder's advertised limits. available is zero when the platform has no
 * hardware decoder for this codec. */
typedef struct OpPolicyCapability {
    uint8_t available;
    uint8_t hardware;
    uint16_t max_width;
    uint16_t max_height;
    uint16_t max_fps;
} OpPolicyCapability;

/* Runtime capabilities supplied by the platform adapter. */
typedef struct OpPolicyCapabilities {
    uint16_t display_hz;
    OpPolicyCapability h264;
    OpPolicyCapability hevc;
} OpPolicyCapabilities;

/* One sample interval of measurements. Counters are deltas since the previous
 * call. */
typedef struct OpPolicyMeasurements {
    uint32_t decode_p50_ms;
    uint32_t decode_p95_ms;
    uint16_t arrived_fps;
    uint16_t presented_fps;
    uint32_t dropped_frames;
    uint32_t late_frames;
    uint16_t decode_queue;
    uint32_t rtt_ms;
    uint32_t loss_ppm;
    uint32_t nack_ppm;
    uint32_t arrival_gap_p95_ms;
    uint8_t thermal;
    uint8_t low_power;
} OpPolicyMeasurements;

/* One concrete operating point. codec is 1 for H.264 and 2 for HEVC. */
typedef struct OpPolicyMode {
    uint16_t width;
    uint16_t height;
    uint16_t fps;
    uint8_t codec;
    uint8_t cq;
    uint32_t bitrate_cap_bps;
} OpPolicyMode;

/* The policy's answer for one update. reason is 0 hold, 1 decode, 2 thermal,
 * 3 low power, 4 network, 5 recover, 6 intent, 7 capabilities. */
typedef struct OpPolicyDecision {
    OpPolicyMode mode;
    uint8_t changed;
    uint8_t reason;
} OpPolicyDecision;

/* Creates a policy. Returns null when no mode is supported or the intent is
 * invalid. status is zero on success and negative on failure. */
void *op_policy_new(OpPolicyCapabilities capabilities, uint8_t intent, int32_t *status);

/* Creates a policy resumed at a specific mode, usually after a
 * resolution-changing reconnect. Better modes stay blocked for the backoff. */
void *op_policy_new_at(OpPolicyCapabilities capabilities, uint8_t intent,
                       OpPolicyMode mode, uint64_t now_ms, int32_t *status);

/* Releases a policy handle. Null is ignored. */
void op_policy_free(void *handle);

/* Returns the current mode. A null handle returns a zeroed mode. */
OpPolicyMode op_policy_mode(const void *handle);

/* Evaluates one sample interval. Returns zero on success. */
int32_t op_policy_update(void *handle, OpPolicyMeasurements measurements,
                         uint64_t now_ms, OpPolicyDecision *out);

/* Changes intent and returns the new decision. Returns zero on success. */
int32_t op_policy_set_intent(void *handle, uint8_t intent, OpPolicyDecision *out);

/* Changes capabilities and returns the new decision. Returns zero on success. */
int32_t op_policy_set_capabilities(void *handle, OpPolicyCapabilities capabilities,
                                   OpPolicyDecision *out);

#ifdef __cplusplus
}
#endif

#endif

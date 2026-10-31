#ifndef ORCHARDPANE_OPV2_H
#define ORCHARDPANE_OPV2_H

/* Canonical OPV2 C ABI header. macos-host/Sources/COPV2/include/opv2.h is a
 * byte-for-byte copy, checked by the native_video header-sync test in
 * src-tauri. Generate or update both together. */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Opaque sender handle. Create with opv2_sender_new, release with
 * opv2_sender_free. */
typedef void *Opv2SenderHandle;

typedef struct Opv2SenderStats {
    uint64_t frames_sent;
    uint64_t packets_sent;
    uint64_t bytes_sent;
    uint64_t dropped_frames;
    uint64_t dropped_packets;
    uint64_t retransmits;
    uint64_t send_errors;
} Opv2SenderStats;

typedef struct Opv2Decision {
    uint32_t target_bitrate_bps;
    uint8_t fec_parity_shards;
    uint8_t changed;
    uint8_t reason; /* 0 hold, 1 decrease, 2 increase */
    uint8_t resolution_percent; /* encoder scale, 100/75/50 */
} Opv2Decision;

Opv2SenderHandle opv2_sender_new(uint32_t session_id,
                                 const char *peer_ip,
                                 uint16_t peer_port,
                                 uint32_t bitrate_bps,
                                 uint8_t data_shards,
                                 uint8_t parity_shards,
                                 uint32_t queue_frames);

/* Authenticated/encrypted OPV2 sender keyed by the 32-byte pairing token. */
Opv2SenderHandle opv2_sender_new_authenticated(uint32_t session_id,
                                               const char *peer_ip,
                                               uint16_t peer_port,
                                               uint32_t bitrate_bps,
                                               uint8_t data_shards,
                                               uint8_t parity_shards,
                                               uint32_t queue_frames,
                                               const uint8_t *token,
                                               size_t token_len);

/* Like opv2_sender_new_authenticated, but the media and uplink keys also
 * depend on the host's 16-byte per-session nonce (hello-ack SESSION_KEYS). */
Opv2SenderHandle opv2_sender_new_authenticated_session(uint32_t session_id,
                                                       const char *peer_ip,
                                                       uint16_t peer_port,
                                                       uint32_t bitrate_bps,
                                                       uint8_t data_shards,
                                                       uint8_t parity_shards,
                                                       uint32_t queue_frames,
                                                       const uint8_t *token,
                                                       size_t token_len,
                                                       const uint8_t *nonce,
                                                       size_t nonce_len);

/* Fills out[0..len) with a fresh random per-session nonce for the hello ack.
 * len must be 16. Returns true on success. */
bool opv2_new_session_nonce(uint8_t *out, size_t len);

int32_t opv2_sender_send_frame(Opv2SenderHandle sender,
                               const uint8_t *data,
                               size_t len,
                               uint32_t pts_us,
                               uint8_t keyframe);

/* Retained-buffer handoff: Rust calls release(context) exactly once after the
 * frame is sent, evicted, or the queue closes. The bytes must stay readable
 * until that callback runs. */
int32_t opv2_sender_send_frame_borrowed(Opv2SenderHandle sender,
                                        const uint8_t *data,
                                        size_t len,
                                        uint32_t pts_us,
                                        uint8_t keyframe,
                                        void *context,
                                        void (*release)(void *context));

int32_t opv2_sender_nack(Opv2SenderHandle sender,
                         uint32_t frame_id,
                         uint16_t fec_group_id,
                         const uint8_t *indices,
                         size_t count);

int32_t opv2_sender_feedback(Opv2SenderHandle sender,
                             uint32_t received_packets,
                             uint32_t lost_packets,
                             uint32_t nack_requests,
                             uint32_t fec_recovered_packets,
                             uint32_t rtt_ms,
                             uint32_t arrival_gap_p95_ms,
                             uint16_t decode_queue,
                             uint16_t playout_queue,
                             Opv2Decision *out_decision);

/* Opus audio (one packet per call) on the media socket; sealed like video. */
int32_t opv2_sender_send_audio(Opv2SenderHandle sender,
                               const uint8_t *data,
                               size_t len,
                               uint64_t pts_us,
                               uint32_t sample_rate,
                               uint8_t channels,
                               uint32_t frame_duration_us);
/* Previous frames repeated in each audio datagram, 0-3. */
int32_t opv2_sender_set_audio_redundancy(Opv2SenderHandle sender, uint8_t frames);
void opv2_sender_get_audio_stats(Opv2SenderHandle sender,
                                 uint64_t *out_sent,
                                 uint64_t *out_retransmits);

int32_t opv2_sender_set_bitrate(Opv2SenderHandle sender, uint32_t bitrate_bps);
int32_t opv2_sender_set_parity(Opv2SenderHandle sender, uint8_t parity_shards);
uint16_t opv2_sender_local_port(Opv2SenderHandle sender);
void opv2_sender_get_stats(Opv2SenderHandle sender, Opv2SenderStats *out_stats);

/* UDP uplink counters for an authenticated sender: sealed client NACKs
 * accepted, and datagrams on the sender socket that were rejected. */
void opv2_sender_uplink_stats(Opv2SenderHandle sender,
                              uint64_t *out_accepted,
                              uint64_t *out_rejected);
void opv2_sender_free(Opv2SenderHandle sender);

#ifdef __cplusplus
}
#endif

#endif /* ORCHARDPANE_OPV2_H */

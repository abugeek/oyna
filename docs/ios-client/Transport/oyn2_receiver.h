#include <stddef.h>
#include <stdint.h>
typedef struct Opv2ReceivedFrame {
    const uint8_t *data;
    size_t len;
    uint32_t pts_us;
    uint32_t frame_id;
    uint8_t keyframe;
} Opv2ReceivedFrame;
/* One audio frame in sequence order; data is valid until the next pop_audio. */
typedef struct Opv2ReceivedAudio {
    const uint8_t *data;
    size_t len;
    uint64_t pts_us;
    uint32_t sequence;
    /* Frames declared lost immediately before this one. */
    uint32_t lost_before;
    uint32_t sample_rate;
    uint8_t channels;
    uint8_t encoding;
} Opv2ReceivedAudio;
typedef struct Opv2AudioStats {
    uint64_t received;
    uint64_t duplicates;
    uint64_t late;
    uint64_t recovered;
    uint64_t lost;
    uint64_t nacks;
    uint64_t malformed;
} Opv2AudioStats;
void *oyn2_receiver_new(uint32_t session_id);
void *oyn2_receiver_new_authenticated(uint32_t session_id, const uint8_t *token, size_t token_len);
void *oyn2_receiver_new_authenticated_session(uint32_t session_id, const uint8_t *token,
                                              size_t token_len, const uint8_t *nonce,
                                              size_t nonce_len);
int32_t oyn2_receiver_ingest(void *handle, const uint8_t *bytes, size_t len);
int32_t oyn2_receiver_pop(void *handle, Opv2ReceivedFrame *out);
int32_t oyn2_receiver_pop_audio(void *handle, Opv2ReceivedAudio *out);
int32_t oyn2_receiver_audio_stats(void *handle, Opv2AudioStats *out);
uint8_t oyn2_receiver_poll(void *handle);
int32_t oyn2_receiver_control(void *handle, const uint8_t **data, size_t *len);
/* Seals an encoded NACK from oyn2_receiver_control for the host's UDP sender
 * port. Returns the datagram length, 0 when the NACK must go over TCP
 * (unpaired, or the UDP uplink stopped getting answers), or -1 on error. */
ptrdiff_t oyn2_receiver_seal_nack(void *handle, const uint8_t *control, size_t control_len,
                                  uint8_t *out, size_t out_cap);
int32_t oyn2_receiver_report(void *handle, uint8_t *out, uint32_t rtt_ms, uint32_t frame_interval_ms);
void oyn2_receiver_free(void *handle);

#include <stddef.h>
#include <stdint.h>
typedef struct Opv2ReceivedFrame {
    const uint8_t *data;
    size_t len;
    uint32_t pts_us;
    uint32_t frame_id;
    uint8_t keyframe;
} Opv2ReceivedFrame;
void *opv2_receiver_new(uint32_t session_id);
void *opv2_receiver_new_authenticated(uint32_t session_id, const uint8_t *token, size_t token_len);
int32_t opv2_receiver_ingest(void *handle, const uint8_t *bytes, size_t len);
int32_t opv2_receiver_pop(void *handle, Opv2ReceivedFrame *out);
uint8_t opv2_receiver_poll(void *handle);
int32_t opv2_receiver_control(void *handle, const uint8_t **data, size_t *len);
int32_t opv2_receiver_report(void *handle, uint8_t *out, uint32_t rtt_ms, uint32_t frame_interval_ms);
void opv2_receiver_free(void *handle);

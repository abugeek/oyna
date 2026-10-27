#ifndef ORCHARDPANE_PAIRING_V2_H
#define ORCHARDPANE_PAIRING_V2_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/*
 * Pairing v2 (OPA2): CPace bound to the TLS leaf certificate.
 *
 * Swift and Kotlin only move frames across the network; the PAKE, transcript,
 * confirmation and token derivation stay in the Rust core. See
 * docs/design/pairing-v2.md for the wire format and test vectors.
 *
 * A context is single-use and confined to one thread at a time. Release it
 * with pair_v2_ctx_free().
 */

#define PAIR_V2_VERSION 1
#define PAIR_V2_MAX_CLIENT_ID_LEN 64
#define PAIR_V2_CLIENT_HELLO_MAX 118
#define PAIR_V2_SERVER_REPLY_LEN 37
#define PAIR_V2_CONFIRM_LEN 36
#define PAIR_V2_TOKEN_LEN 32

/* Status codes. */
#define PAIR_V2_OK 0
#define PAIR_V2_INVALID -1
#define PAIR_V2_STATE -2
#define PAIR_V2_CONFIRM_MISMATCH -3
#define PAIR_V2_MALFORMED -4
#define PAIR_V2_INCOMPATIBLE -5
#define PAIR_V2_INTERNAL -6
#define PAIR_V2_PIN_POLICY -7

typedef struct pair_v2_ctx pair_v2_ctx;

/* Client: pin and client_id are NUL-terminated UTF-8; binding is the 32-byte
 * SHA-256 of the server leaf certificate seen on this TLS connection. */
pair_v2_ctx *pair_v2_client_new(const char *pin, const char *client_id,
                                const uint8_t binding[32]);
int pair_v2_client_hello(pair_v2_ctx *context, uint8_t *out, size_t capacity,
                         size_t *out_len);
int pair_v2_client_finish(pair_v2_ctx *context, const uint8_t *server_reply,
                          size_t len, uint8_t *out_confirm, size_t capacity,
                          size_t *out_len, uint8_t out_token[32]);
int pair_v2_client_verify(pair_v2_ctx *context, const uint8_t *server_confirm,
                          size_t len);

/* Host: binding is the 32-byte SHA-256 of this host's own leaf certificate. */
pair_v2_ctx *pair_v2_server_new(const char *pin, const uint8_t binding[32]);
int pair_v2_server_reply(pair_v2_ctx *context, const uint8_t *hello, size_t len,
                         uint8_t *out, size_t capacity, size_t *out_len);
int pair_v2_server_verify(pair_v2_ctx *context, const uint8_t *confirm,
                          size_t len, uint8_t *out_confirm, size_t capacity,
                          size_t *out_len, uint8_t out_token[32],
                          char *out_client_id, size_t client_id_capacity);

void pair_v2_ctx_free(pair_v2_ctx *context);

#ifdef __cplusplus
}
#endif

#endif /* ORCHARDPANE_PAIRING_V2_H */

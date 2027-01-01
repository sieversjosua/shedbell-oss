// C interface of the Shedbell receive core (crates/shedbell-rx/src/lib.rs).
// Callbacks normally run on the receive thread, but setup failures in sb_client_new/sb_client_start report
// SB_STATE_DISCONNECTED synchronously on the caller's thread. sb_client_new blocks on DNS resolution.
// Never call sb_client_free from inside a callback. IPv4 tailnet addresses only (v1).
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct SbClient SbClient;

#define SB_STATE_CONNECTED 1     // media path up
#define SB_STATE_INPUT_READY 2   // `input` data channel open
#define SB_STATE_DISCONNECTED 3  // session over; `detail` says why
#define SB_STATE_MESSAGE 4       // JSON message from the shed on `input`; `detail` is the JSON, e.g. {"t":"clipboard","len":46}
#define SB_STATE_QUIET 5         // nothing from the shed for a moment: the picture is old
#define SB_STATE_HEARD 6         // the shed is back after SB_STATE_QUIET
#define SB_STATE_ANSWERED 7      // what came of sb_client_express: {"status":…,"text":…}; 200 open, 0 no answer (text: for /session?instead=), else refused

// rtp_ms: sender capture clock (ms, arbitrary origin). received_ms: local wall clock (ms since epoch)
// when the frame's first packet arrived. `data` is one Annex B H.264 access unit, valid only during the call.
typedef void (*SbFrameCallback)(void *ctx, const uint8_t *data, size_t len, bool keyframe, double rtp_ms, double received_ms);
typedef void (*SbStateCallback)(void *ctx, int32_t state, const char *detail);

// server_host: shed tailnet IP or MagicDNS name. Writes the SDP offer JSON to *offer_out
// (free with sb_string_free); POST it to /v1/requests/{id}/session, then pass the answer to sb_client_start.
SbClient *sb_client_new(const char *server_host, void *ctx, SbFrameCallback on_frame, SbStateCallback on_state, char **offer_out);
bool sb_client_start(SbClient *client, const char *answer_json);
// Instead of sb_client_new and sb_client_start: opens the session with one UDP packet to `port` (docs/protocol.md,
// "Express opening"). request_json: {"req":"r_…","w":402,"h":700,"density":3,"app":"…"}. SB_STATE_ANSWERED follows;
// unless its status is 200, the client is done and only needs sb_client_free. Null on failure.
SbClient *sb_client_express(const char *server_host, uint16_t port, const char *request_json, void *ctx, SbFrameCallback on_frame, SbStateCallback on_state);
// json: one input message from docs/protocol.md. Queued until the channel is open.
bool sb_client_send_input(SbClient *client, const char *json);
void sb_client_free(SbClient *client);
void sb_string_free(char *s);

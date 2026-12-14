// C interface of the Rust receive core (core/src/lib.rs).
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct SbClient SbClient;
typedef void (*SbFrameCallback)(void *ctx, const uint8_t *data, size_t len, bool keyframe, double rtp_ms, double received_ms);
typedef void (*SbLogCallback)(void *ctx, const char *msg);

SbClient *sb_client_new(const char *server_ip, void *ctx, SbFrameCallback on_frame, SbLogCallback on_log, char **offer_out);
bool sb_client_start(SbClient *client, const char *answer_json);
void sb_client_free(SbClient *client);
void sb_string_free(char *s);

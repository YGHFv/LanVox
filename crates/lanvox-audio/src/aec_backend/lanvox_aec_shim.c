/* LanVox project shim; MIT OR Apache-2.0. No upstream modifications. */
#include "lanvox_aec_shim.h"
#include "speex/speex_echo.h"
#include "os_support_custom.h"

enum { LANVOX_FRAME = 480, LANVOX_RATE = 48000, LANVOX_FILTER = 9600 };
_Static_assert(sizeof(spx_int16_t) == sizeof(int16_t), "Speex i16 ABI");
_Static_assert(sizeof(int) == 4, "Speex ctl C int ABI");

struct LanvoxAec {
    SpeexEchoState *echo;
    int speakers;
};

LanvoxAec *lanvox_aec_create(int speakers, int *error) {
    LanvoxAec *state;
    int rate = LANVOX_RATE;
    int actual_rate = 0;
    int actual_frame = 0;
    if (!error) return NULL;
    *error = 1;
    if (speakers != 1 && speakers != 2) return NULL;
    state = (LanvoxAec *)speex_alloc((int)sizeof(LanvoxAec));
    state->speakers = speakers;
    state->echo = speex_echo_state_init_mc(LANVOX_FRAME, LANVOX_FILTER, 1, speakers);
    if (!state->echo) {
        speex_free(state);
        *error = 2;
        return NULL;
    }
    if (speex_echo_ctl(state->echo, SPEEX_ECHO_SET_SAMPLING_RATE, &rate) != 0 ||
        speex_echo_ctl(state->echo, SPEEX_ECHO_GET_SAMPLING_RATE, &actual_rate) != 0 ||
        speex_echo_ctl(state->echo, SPEEX_ECHO_GET_FRAME_SIZE, &actual_frame) != 0 ||
        actual_rate != LANVOX_RATE || actual_frame != LANVOX_FRAME) {
        lanvox_aec_destroy(state);
        *error = 3;
        return NULL;
    }
    *error = 0;
    return state;
}

void lanvox_aec_destroy(LanvoxAec *state) {
    if (!state) return;
    if (state->echo) speex_echo_state_destroy(state->echo);
    state->echo = NULL;
    speex_free(state);
}

int lanvox_aec_process(LanvoxAec *state, const int16_t *near, int near_len,
                      const int16_t *render, int render_len,
                      int16_t *output, int output_len) {
    if (!state || !state->echo || !near || !render || !output) return 1;
    if (near_len != LANVOX_FRAME || output_len != LANVOX_FRAME ||
        (state->speakers != 1 && state->speakers != 2) ||
        render_len != LANVOX_FRAME * state->speakers) return 1;
    /* Direct synchronous cancellation, no hidden playback/capture delay FIFO. */
    speex_echo_cancellation(state->echo, near, render, output);
    return 0;
}

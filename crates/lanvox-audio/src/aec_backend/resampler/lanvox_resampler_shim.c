/* LanVox private resampler shim; MIT OR Apache-2.0. See upstream COPYING. */
#include "lanvox_resampler_shim.h"
#include "speex/speex_resampler.h"
/* Same reviewed abort-on-OOM policy as the echo backend. */
#include "os_support_custom.h"
#include <math.h>

#define MAX_INPUT_FRAMES 960
#define MAX_OUTPUT_FRAMES 1920
struct LanvoxResampler {
    SpeexResamplerState *inner;
    uint32_t channels;
};

LanvoxResampler *lanvox_resampler_create(uint32_t input_rate, uint32_t channels,
                                         int *error) {
    LanvoxResampler *state;
    SpeexResamplerState *inner;
    spx_uint32_t actual_input, actual_output;
    int quality, result;
    if (!error) return NULL;
    *error = -1;
    if ((input_rate != 44100 && input_rate != 48000) ||
        (channels != 1 && channels != 2)) return NULL;
    inner = speex_resampler_init(channels, input_rate, 48000, 5, &result);
    if (!inner || result != RESAMPLER_ERR_SUCCESS) {
        if (inner) speex_resampler_destroy(inner);
        *error = -2;
        return NULL;
    }
    speex_resampler_get_rate(inner, &actual_input, &actual_output);
    speex_resampler_get_quality(inner, &quality);
    if (actual_input != input_rate || actual_output != 48000 || quality != 5 ||
        speex_resampler_get_input_latency(inner) < 0 ||
        speex_resampler_get_output_latency(inner) < 0) {
        speex_resampler_destroy(inner);
        *error = -3;
        return NULL;
    }
    state = (LanvoxResampler *)speex_alloc((int)sizeof(*state));
    state->inner = inner;
    state->channels = channels;
    *error = 0;
    return state;
}

void lanvox_resampler_destroy(LanvoxResampler *state) {
    if (!state) return;
    speex_resampler_destroy(state->inner);
    state->inner = NULL;
    speex_free(state);
}

int lanvox_resampler_latency(const LanvoxResampler *state,
                            uint32_t *input_frames, uint32_t *output_frames) {
    int input_latency, output_latency;
    if (!state || !state->inner || !input_frames || !output_frames) return -1;
    input_latency = speex_resampler_get_input_latency(state->inner);
    output_latency = speex_resampler_get_output_latency(state->inner);
    if (input_latency < 0 || output_latency < 0) return -3;
    *input_frames = (uint32_t)input_latency;
    *output_frames = (uint32_t)output_latency;
    return 0;
}

int lanvox_resampler_process(LanvoxResampler *state, const float *input,
                            int input_samples, float *output, int output_samples,
                            uint32_t *input_frames, uint32_t *output_frames) {
    spx_uint32_t consumed, produced;
    int result, i;
    if (!input_frames || !output_frames) return -1;
    *input_frames = 0;
    *output_frames = 0;
    if (!state || !state->inner || !input || !output || input_samples < 0 ||
        output_samples < 0 || (state->channels != 1 && state->channels != 2)) return -1;
    if (input_samples % (int)state->channels || output_samples % (int)state->channels ||
        input_samples / (int)state->channels > MAX_INPUT_FRAMES ||
        output_samples / (int)state->channels > MAX_OUTPUT_FRAMES) return -1;
    for (i = 0; i < input_samples; ++i) if (!isfinite(input[i])) return -1;
    if (input_samples == 0 || output_samples == 0) return 0;
    consumed = (spx_uint32_t)input_samples / state->channels;
    produced = (spx_uint32_t)output_samples / state->channels;
    result = speex_resampler_process_interleaved_float(state->inner, input,
                                                      &consumed, output, &produced);
    if (result != RESAMPLER_ERR_SUCCESS) return result;
    if (consumed > (spx_uint32_t)input_samples / state->channels ||
        produced > (spx_uint32_t)output_samples / state->channels) return -3;
    for (i = 0; i < (int)(produced * state->channels); ++i)
        if (!isfinite(output[i])) return -3;
    *input_frames = consumed;
    *output_frames = produced;
    return 0;
}

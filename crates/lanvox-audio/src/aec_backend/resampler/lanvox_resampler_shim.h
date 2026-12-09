/* LanVox private resampler shim; MIT OR Apache-2.0. See upstream COPYING. */
#ifndef LANVOX_RESAMPLER_SHIM_H
#define LANVOX_RESAMPLER_SHIM_H
#include <stdint.h>
typedef struct LanvoxResampler LanvoxResampler;
/* Fixed output=48000, quality=5. error: 0=ok, -1=argument,
 * -2=initialization, -3=configuration; process positive=Speex error. */
LanvoxResampler *lanvox_resampler_create(uint32_t input_rate, uint32_t channels,
                                         int *error);
void lanvox_resampler_destroy(LanvoxResampler *state);
/* Lengths are TOTAL interleaved samples; progress is PER-CHANNEL frames.
 * Caller owns valid nonoverlapping storage. Zero lengths are no-op, never flush.
 * No output/progress is usable after an error. */
int lanvox_resampler_process(LanvoxResampler *state, const float *input,
                            int input_samples, float *output, int output_samples,
                            uint32_t *input_frames, uint32_t *output_frames);
int lanvox_resampler_latency(const LanvoxResampler *state,
                            uint32_t *input_frames, uint32_t *output_frames);
#endif

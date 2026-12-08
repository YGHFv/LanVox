/* LanVox project shim; MIT OR Apache-2.0. Upstream license remains COPYING. */
#ifndef LANVOX_AEC_SHIM_H
#define LANVOX_AEC_SHIM_H
#include <stdint.h>
typedef struct LanvoxAec LanvoxAec;
/* error: 0=ok, 1=argument, 2=init, 3=verified configuration mismatch */
LanvoxAec *lanvox_aec_create(int speakers, int *error);
void lanvox_aec_destroy(LanvoxAec *state);
int lanvox_aec_process(LanvoxAec *state, const int16_t *near, int near_len,
                      const int16_t *render, int render_len,
                      int16_t *output, int output_len);
#endif

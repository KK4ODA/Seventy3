/* Seventy3: a small C interface to libspecbleach for NR4.
 *
 * Keeping the library's parameter struct on the C side means Rust never has
 * to mirror its layout. Copyright (C) 2026 the Seventy3 authors,
 * GPL-3.0-or-later. libspecbleach itself is LGPL-2.1-or-later.
 */

#include <math.h>
#include <stdbool.h>
#include <stdint.h>

#include <specbleach_denoiser.h>

void* s73_nr4_new(uint32_t sample_rate, float frame_ms) {
  return specbleach_denoiser_initialize(sample_rate, frame_ms, 0u);
}

void* s73_nr4_new_ex(uint32_t sample_rate, float frame_ms, uint32_t flags) {
  return specbleach_denoiser_initialize(sample_rate, frame_ms, flags);
}

void s73_nr4_free(void* nr) {
  if (nr) {
    specbleach_denoiser_free((specbleach_denoiser*)nr);
  }
}

/* reduction_db: how far noise is pushed down (e.g. 10 dB).
 * smoothing, whitening: 0..1.
 * method: 0 SPP-MMSE, 1 Brandt, 2 Martin minimum statistics. */
bool s73_nr4_configure(void* nr, float reduction_db, float smoothing, float whitening, int method) {
  if (!nr) {
    return false;
  }
  SpecbleachDenoiserParameters p = specbleach_denoiser_get_default_parameters();
  p.learn_noise = SPECBLEACH_LEARN_OFF;
  p.adaptive_noise = true;
  p.noise_estimation_method = (SpecbleachNoiseEstimationMethod)(method < 0 ? 0 : (method > 2 ? 2 : method));
  p.reduction_gain = powf(10.0f, -fabsf(reduction_db) / 20.0f);
  p.tonal_reduction_gain = p.reduction_gain;
  p.smoothing_factor = smoothing;
  p.whitening_factor = whitening;
  return specbleach_denoiser_load_parameters((specbleach_denoiser*)nr, &p, (uint32_t)sizeof(p));
}

/* Every libspecbleach setting NR4 can use (see specbleach_denoiser.h). */
typedef struct S73Nr4Params {
  float reduction_db;
  float tonal_reduction_db;
  float smoothing;
  int smoothing_mode;
  float dftt_strength;
  float whitening;
  int method;
  float masking_depth;
  float suppression_strength;
  float aggressiveness;
  bool transient_protection;
  float noise_profile_scale;
  float tonal_noise_profile_scale;
  float reduction_blend;
} S73Nr4Params;

bool s73_nr4_configure_ex(void* nr, const S73Nr4Params* x) {
  if (!nr || !x) {
    return false;
  }
  SpecbleachDenoiserParameters p = specbleach_denoiser_get_default_parameters();
  p.learn_noise = SPECBLEACH_LEARN_OFF;
  p.adaptive_noise = true;
  p.noise_estimation_method = (SpecbleachNoiseEstimationMethod)(x->method < 0 ? 0 : (x->method > 2 ? 2 : x->method));
  p.reduction_gain = powf(10.0f, -fabsf(x->reduction_db) / 20.0f);
  p.tonal_reduction_gain = powf(10.0f, -fabsf(x->tonal_reduction_db) / 20.0f);
  p.smoothing_factor = x->smoothing;
  p.smoothing_mode = (SpecbleachSmoothingMode)(x->smoothing_mode < 0 ? 0 : (x->smoothing_mode > 3 ? 3 : x->smoothing_mode));
  p.dftt_strength = x->dftt_strength;
  p.whitening_factor = x->whitening;
  p.masking_depth = x->masking_depth;
  p.suppression_strength = x->suppression_strength;
  p.aggressiveness = x->aggressiveness;
  p.transient_protection_enable = x->transient_protection;
  p.noise_profile_scale = x->noise_profile_scale;
  p.tonal_noise_profile_scale = x->tonal_noise_profile_scale;
  p.reduction_blend = x->reduction_blend;
  return specbleach_denoiser_load_parameters((specbleach_denoiser*)nr, &p, (uint32_t)sizeof(p));
}

bool s73_nr4_process(void* nr, uint32_t n, const float* in, float* out) {
  if (!nr) {
    return false;
  }
  return specbleach_denoiser_process((specbleach_denoiser*)nr, n, in, out);
}

uint32_t s73_nr4_latency(void* nr) {
  return nr ? specbleach_denoiser_get_latency((specbleach_denoiser*)nr) : 0u;
}

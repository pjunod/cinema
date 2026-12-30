// SPDX-License-Identifier: Apache-2.0
// Dual-layer (FEL) composition on the GPU as ETSI GS CCM 001 V1.1.1 specifies
// it, for the pq-ccm001-* representation identities.
//
// Where the GPU has compute and storable targets and the EL is half size, two
// tiled compute passes (luma, chroma) do all of it, sharing the EL samples in
// workgroup memory. Otherwise these fragment passes give the same integers:
//   EL vertical (half-size EL only): Annex B.3's vertical filters, once per
//           EL column and output row, into R16 (Y) and RG16 (Cb, Cr);
//   luma:   W x H        BL Y, EL Y          -> R16  holding h << (16 - hdr)
//   chroma: W/2 x H/2    BL Y/Cb/Cr, EL Cb/Cr -> RG16 holding Cb, Cr likewise
// The luma and chroma passes finish Annex B's up-sampling with the horizontal
// filter, map the BL sample (clause 5.4.2: polynomial pieces from a per-frame
// table of every BL code, MMR in the shader with the luma down-sampled to the
// chroma grid), add the LINEAR_DZ residual clamped
// at vdr_in_max (clause 5.4.3.2) and round to hdr_bit_depth (clause 5.4.3.3). The result is the 4:2:0 picture before chroma
// up-sampling. fel_compose_frame() hands it back to libplacebo as a Dolby
// Vision frame with no reshaping, no NLQ and no enhancement layer, so
// libplacebo performs only chroma up-sampling and the RPU colour matrices.
//
// The fixed-point coefficients are used as transmitted, within clause
// 5.3.3's ranges. Mapping sums run in a 96-bit two's-complement accumulator
// built from 32-bit words (MMR terms reach 2^69), so no result depends on GPU
// float precision or on optional 64-bit shader support.
//
// tools/dv_processing/fel_reference_composer.h is the independent CPU
// reference this stage is checked against (controls/fel_compose_control.c);
// the two share no code. docs/streaming/FEL-REFERENCE-COMPOSITION-PLAN.md
// sections 8 and 10 record the clause readings and the parity evidence.
#ifndef PLURX_FEL_COMPOSE_H
#define PLURX_FEL_COMPOSE_H
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
// FEL_COMPOSE_CPU_ONLY keeps the parameters, checks, mapping table, uniform
// packing and GLSL, without FFmpeg or libplacebo: the CPU port of the shader
// (controls/fel_compose_cpu_port.py) builds on it.
#ifndef FEL_COMPOSE_CPU_ONLY
#include <libavutil/dovi_meta.h>
#include <libplacebo/dispatch.h>
#include <libplacebo/renderer.h>
#include <libplacebo/shaders/custom.h>
#endif

#define FEL_COMPOSE_METHOD "ccm001-integer-v1"

enum {
  FEL_COMPOSE_PIECES = 8,                        // AV_DOVI_MAX_PIECES
  FEL_COMPOSE_PIVOTS = FEL_COMPOSE_PIECES + 1,
  FEL_COMPOSE_TERMS = 22,                        // MMR constant + 3 x 7
  FEL_COMPOSE_TABLE_WIDTH = 2048,
  FEL_COMPOSE_TABLE_ROWS = 3,
};
#ifndef FEL_COMPOSE_CPU_ONLY
_Static_assert(AV_DOVI_MAX_PIECES == FEL_COMPOSE_PIECES, "FFmpeg's piece count");
#endif

// Exact parameters of one frame, in the specification's fixed-point units.
struct fel_compose_params {
  int coefficient_log2_denom, bl_bit_depth, el_bit_depth, hdr_bit_depth;
  bool disable_residual;
  struct {
    int num_pivots;
    int pivot[FEL_COMPOSE_PIVOTS];
    int mapping_idc[FEL_COMPOSE_PIECES];   // 0 polynomial, 1 MMR
    int order[FEL_COMPOSE_PIECES];         // poly_order or mmr_order (1..)
    // Polynomial: coef[0..order]. MMR: coef[0] is the constant, then
    // coef[1 + 7 * (i - 1) + j] for order i and term j.
    int64_t coef[FEL_COMPOSE_PIECES][FEL_COMPOSE_TERMS];
  } map[3];
  struct {
    int offset;
    uint64_t slope, threshold, hdr_in_max;
  } nlq[3];
};

// Returns NULL when the stage implements the parameters, else why not.
static inline const char *fel_compose_check(const struct fel_compose_params *p) {
  if ((p->bl_bit_depth != 8 && p->bl_bit_depth != 10) ||
      (p->el_bit_depth != 8 && p->el_bit_depth != 10) ||
      (p->hdr_bit_depth != 10 && p->hdr_bit_depth != 12))
    return "CCM 001 composition: bit depths outside clause 5.3.2";
  if (p->coefficient_log2_denom < p->el_bit_depth + 5 || p->coefficient_log2_denom > 32)
    return "CCM 001 composition: coefficient_log2_denom outside clause 5.3.2";
  for (int c = 0; c < 3; c++) {
    int n = p->map[c].num_pivots;
    if (n < 2 || n > FEL_COMPOSE_PIVOTS)
      return "CCM 001 composition: pivot count";
    if (p->map[c].pivot[0] < 0 || p->map[c].pivot[n - 1] > (1 << p->bl_bit_depth) - 1)
      return "CCM 001 composition: pivots outside the BL code range";
    for (int i = 1; i < n; i++)
      if (p->map[c].pivot[i] < p->map[c].pivot[i - 1])
        return "CCM 001 composition: decreasing pivots";
    for (int k = 0; k < n - 1; k++) {
      int idc = p->map[c].mapping_idc[k], order = p->map[c].order[k];
      if (idc == 0 ? (order < 1 || order > 2) :
          idc == 1 ? (c == 0 || order < 1 || order > 3) : true)
        return "CCM 001 composition: mapping method or order";
      // Clause 5.3.3's integer-part ranges: polynomial -64..63, MMR
      // -65536..65535. MMR terms then reach 2^69, inside the accumulator.
      int64_t limit = (idc == 0 ? INT64_C(64) : INT64_C(65536)) << p->coefficient_log2_denom;
      int terms = idc == 0 ? order + 1 : 1 + 7 * order;
      for (int t = 0; t < terms; t++)
        if (p->map[c].coef[k][t] < -limit || p->map[c].coef[k][t] >= limit)
          return "CCM 001 composition: coefficient outside clause 5.3.3's range";
    }
    if (p->nlq[c].offset < 0 || p->nlq[c].offset > (1 << p->el_bit_depth) - 1)
      return "CCM 001 composition: nlq_offset outside clause 5.3.4";
    // 2^12 residual magnitudes times the slope stay below 2^63, so adding the
    // shifted threshold (below 2^63) cannot carry out of 64 bits.
    int up = 11 - p->el_bit_depth;
    if (p->nlq[c].slope >= (UINT64_C(1) << 51) ||
        p->nlq[c].threshold >= (UINT64_C(1) << (63 - up)) ||
        p->nlq[c].hdr_in_max >= (UINT64_C(1) << (63 - up)))
      return "CCM 001 composition: NLQ parameter range";
  }
  return NULL;
}

#ifndef FEL_COMPOSE_CPU_ONLY
// The exact values FFmpeg decoded from the RPU (pivots already accumulated).
static inline const char *fel_compose_from_avdovi(const AVDOVIMetadata *data,
                                                  struct fel_compose_params *p) {
  const AVDOVIRpuDataHeader *h = av_dovi_get_header(data);
  const AVDOVIDataMapping *m = av_dovi_get_mapping(data);
  memset(p, 0, sizeof(*p));
  if (m->nlq_method_idc != AV_DOVI_NLQ_LINEAR_DZ || m->num_x_partitions != 1 ||
      m->num_y_partitions != 1)
    return "CCM 001 composition: LINEAR_DZ with one partition only";
  p->coefficient_log2_denom = h->coef_log2_denom;
  p->bl_bit_depth = h->bl_bit_depth;
  p->el_bit_depth = h->el_bit_depth;
  p->hdr_bit_depth = h->vdr_bit_depth;
  p->disable_residual = h->disable_residual_flag;
  for (int c = 0; c < 3; c++) {
    const AVDOVIReshapingCurve *curve = &m->curves[c];
    if (curve->num_pivots < 2 || curve->num_pivots > FEL_COMPOSE_PIVOTS)
      return "CCM 001 composition: pivot count";
    p->map[c].num_pivots = curve->num_pivots;
    for (int i = 0; i < curve->num_pivots; i++)
      p->map[c].pivot[i] = curve->pivots[i];
    for (int k = 0; k < curve->num_pivots - 1; k++) {
      if (curve->mapping_idc[k] == AV_DOVI_MAPPING_POLYNOMIAL) {
        p->map[c].mapping_idc[k] = 0;
        p->map[c].order[k] = curve->poly_order[k];
        for (int i = 0; i <= curve->poly_order[k] && i < 3; i++)
          p->map[c].coef[k][i] = curve->poly_coef[k][i];
      } else {
        p->map[c].mapping_idc[k] = 1;
        p->map[c].order[k] = curve->mmr_order[k];
        p->map[c].coef[k][0] = curve->mmr_constant[k];
        for (int i = 0; i < curve->mmr_order[k] && i < 3; i++)
          for (int j = 0; j < 7; j++)
            p->map[c].coef[k][1 + 7 * i + j] = curve->mmr_coef[k][i][j];
      }
    }
    p->nlq[c].offset = m->nlq[c].nlq_offset;
    p->nlq[c].slope = m->nlq[c].linear_deadzone_slope;
    p->nlq[c].threshold = m->nlq[c].linear_deadzone_threshold;
    p->nlq[c].hdr_in_max = m->nlq[c].vdr_in_max;
  }
  return fel_compose_check(p);
}
#endif

// Clauses 5.4.2.2 and 5.4.2.3.2 for every BL code of every component: the
// piece the code selects and, for a polynomial piece, its mapped value; an
// MMR piece is marked 1 + its index for the shader, which has the other two
// BL samples MMR needs. Within clause 5.3.3.2's coefficient range each term
// is below 2^58, so int64 is exact. Computed once per frame on the CPU, it
// replaces a per-pixel pivot search and 96-bit polynomial on the GPU.
static inline void fel_compose_table(const struct fel_compose_params *p,
                                     int32_t table[FEL_COMPOSE_TABLE_ROWS][FEL_COMPOSE_TABLE_WIDTH][2]) {
  memset(table, 0, sizeof(int32_t) * FEL_COMPOSE_TABLE_ROWS * FEL_COMPOSE_TABLE_WIDTH * 2);
  const int bd = p->bl_bit_depth;
  for (int c = 0; c < 3; c++) {
    const int n = p->map[c].num_pivots;
    const int lo = p->map[c].pivot[0], hi = p->map[c].pivot[n - 1];
    for (int s = 0; s < (1 << bd); s++) {
      int k = n - 2;
      for (int i = 0; i < n - 1; i++)
        if (s < p->map[c].pivot[i + 1]) { k = i; break; }
      if (p->map[c].mapping_idc[k] != 0) {
        table[c][s][0] = -(k + 1);
        continue;
      }
      int64_t clamped = s < lo ? lo : s > hi ? hi : s, ss = 1, vv = 0;
      int shift = 20;
      for (int i = 0; i <= p->map[c].order[k]; i++) {
        vv += p->map[c].coef[k][i] * (ss << shift);
        ss *= clamped;
        shift -= bd;
      }
      int64_t v = vv < 0 ? 0 : vv >> (4 + p->coefficient_log2_denom);
      table[c][s][0] = (int32_t)(v > 0xffff ? 0xffff : v);
    }

    // Annex B's positive tap sums bound filtered EL to fewer than 2^(EL+1)
    // codes: the vertical luma bound is 140/128 of full scale, then the
    // horizontal bound is 5144/4096 of that. Chroma has a no-larger bound.
    // At either bit depth the scaled residual magnitude is below 2^12.
    int up = 11 - p->el_bit_depth;
    int shift = p->coefficient_log2_denom - 5 - p->el_bit_depth;
    uint64_t threshold = p->nlq[c].threshold << up;
    uint64_t limit = p->nlq[c].hdr_in_max << up;
    for (int e = 0; e < (1 << (p->el_bit_depth + 1)); e++) {
      int r = e - p->nlq[c].offset;
      if (r == 0)
        continue;
      uint64_t mag = (uint64_t)(2 * (r < 0 ? -r : r) - 1) << (10 - p->el_bit_depth);
      uint64_t num = mag * p->nlq[c].slope + threshold;
      if (num > limit)
        num = limit;
      // A negative residual floors toward minus infinity.
      if (r < 0)
        num += (UINT64_C(1) << shift) - 1;
      uint64_t q = num >> shift;
      const uint32_t cap = UINT32_C(1) << 30;
      int32_t value = (int32_t)(q > cap ? cap : q);
      table[c][e][1] = r < 0 ? -value : value;
    }
  }
}

// Luma admits only polynomial pieces. Chroma needs the general shader only
// when one of its admitted pieces uses MMR.
static inline bool fel_compose_chroma_has_mmr(const struct fel_compose_params *p) {
  for (int c = 1; c < 3; c++)
    for (int k = 0; k < p->map[c].num_pivots - 1; k++)
      if (p->map[c].mapping_idc[k] == 1)
        return true;
  return false;
}

// Uniform layout, ivec4 slots. An int64 is (low word, high word).
enum {
  FC_U_HEADER = 0,   // (denom, bl depth, el depth, hdr depth)
  FC_U_FLAGS = 1,    // (el scale, disable residual, 16 - bl depth, 16 - el depth)
  FC_U_CHANNEL = 2,  // BL channels (Y, Cb, Cr, -), then EL channels at 3
  FC_U_PIVOTS = 4,   // component c: slots 4 + 3c .. 6 + 3c: count, pivots
  FC_U_PIECES = 13,  // component c: slots 13 + 2c, 14 + 2c: idc << 8 | order
  FC_U_COEF = 19,    // ((c * 8 + k) * 22 + t) int64s, two per slot
  FC_U_SIZE = FC_U_COEF + 3 * FEL_COMPOSE_PIECES * FEL_COMPOSE_TERMS / 2,
};

static inline void fel_compose_pack(const struct fel_compose_params *p, int el_scale,
                                    const int bl_channel[3], const int el_channel[3],
                                    int32_t u[FC_U_SIZE][4]) {
  memset(u, 0, sizeof(int32_t) * FC_U_SIZE * 4);
  u[FC_U_HEADER][0] = p->coefficient_log2_denom;
  u[FC_U_HEADER][1] = p->bl_bit_depth;
  u[FC_U_HEADER][2] = p->el_bit_depth;
  u[FC_U_HEADER][3] = p->hdr_bit_depth;
  u[FC_U_FLAGS][0] = el_scale;
  u[FC_U_FLAGS][1] = p->disable_residual;
  u[FC_U_FLAGS][2] = 16 - p->bl_bit_depth;
  u[FC_U_FLAGS][3] = 16 - p->el_bit_depth;
  int32_t *ints = &u[0][0];
  for (int c = 0; c < 3; c++) {
    u[FC_U_CHANNEL][c] = bl_channel[c];
    u[FC_U_CHANNEL + 1][c] = el_channel[c];
    int32_t *pv = ints + 4 * (FC_U_PIVOTS + 3 * c);
    pv[0] = p->map[c].num_pivots;
    for (int i = 0; i < p->map[c].num_pivots; i++)
      pv[1 + i] = p->map[c].pivot[i];
    int32_t *pc = ints + 4 * (FC_U_PIECES + 2 * c);
    for (int k = 0; k < FEL_COMPOSE_PIECES; k++)
      pc[k] = p->map[c].mapping_idc[k] << 8 | p->map[c].order[k];
    for (int k = 0; k < FEL_COMPOSE_PIECES; k++)
      for (int t = 0; t < FEL_COMPOSE_TERMS; t++) {
        // The MMR shader adds terms past an order-2 piece's; zero them here.
        bool used = t < (p->map[c].mapping_idc[k] ? 1 + 7 * p->map[c].order[k] : 1 + p->map[c].order[k]);
        uint64_t bits = used ? (uint64_t)p->map[c].coef[k][t] : 0;
        int32_t *slot = ints + 4 * FC_U_COEF + 2 * ((c * FEL_COMPOSE_PIECES + k) * FEL_COMPOSE_TERMS + t);
        slot[0] = (int32_t)(uint32_t)bits;
        slot[1] = (int32_t)(uint32_t)(bits >> 32);
      }
  }
}

// GLSL shared by the passes. Descriptors: bl0..bl2 and el0..el2 (nearest,
// clamped), ev0/ev1 (the vertical pass), lut (signed map and NLQ table),
// uniform fc[] as laid out above. Signed >> in GLSL extends the
// sign, so it is clause 3.2.2's floor shift.
static const char fel_compose_glsl_header[] =
  "int fc_code(sampler2D t, int ch, int shift, ivec2 p) {\n"
  "  p = clamp(p, ivec2(0), textureSize(t, 0) - 1);\n"
  // For the admitted shifts 6 and 8, one raw UNORM16 step is at
  // least 1/256 code. The bias absorbs two FP32 roundings at <= 1024
  // codes and stays below the nearest lower code's fractional gap.
  "  float step = 65535.0 / float(1 << shift);\n"
  "  return int(texelFetch(t, p, 0)[ch] * step + 0.0009765625);\n"
  "}\n"
  "int fc_bl(int c, ivec2 p) {\n"
  "  int sh = fc[1].z;\n"
  "  if (c == 0) return fc_code(bl0, fc[2].x, sh, p);\n"
  "  if (c == 1) return fc_code(bl1, fc[2].y, sh, p);\n"
  "  return fc_code(bl2, fc[2].z, sh, p);\n"
  "}\n"
  "int fc_el(int c, ivec2 p) {\n"
  "  int sh = fc[1].w;\n"
  "  if (c == 0) return fc_code(el0, fc[3].x, sh, p);\n"
  "  if (c == 1) return fc_code(el1, fc[3].y, sh, p);\n"
  "  return fc_code(el2, fc[3].z, sh, p);\n"
  "}\n"
  // Annex B.3: vertical EL filter of column x at output row y, clipped.
  "int fc_el_v(int c, int x, int y) {\n"
  "  int k = y >> 1, v;\n"
  "  if (c == 0) {\n"
  "    v = (y & 1) == 0 ?\n"
  "      (-3 * fc_el(0, ivec2(x, k - 2)) + 29 * fc_el(0, ivec2(x, k - 1)) + 111 * fc_el(0, ivec2(x, k)) - 9 * fc_el(0, ivec2(x, k + 1)) + 64) >> 7 :\n"
  "      (-9 * fc_el(0, ivec2(x, k - 1)) + 111 * fc_el(0, ivec2(x, k)) + 29 * fc_el(0, ivec2(x, k + 1)) - 3 * fc_el(0, ivec2(x, k + 2)) + 64) >> 7;\n"
  "  } else {\n"
  "    v = (y & 1) == 0 ?\n"
  "      (64 * fc_el(c, ivec2(x, k - 1)) + 192 * fc_el(c, ivec2(x, k)) + 128) >> 8 :\n"
  "      (192 * fc_el(c, ivec2(x, k)) + 64 * fc_el(c, ivec2(x, k + 1)) + 128) >> 8;\n"
  "  }\n"
  "  return clamp(v, 0, 65535);\n"
  "}\n"
  // Annex B.2 horizontal filter after the vertical one; the clamp of the
  // column index is the edge replication of both filters.
  // The vertical pass's result (ev0: Y, ev1: Cb and Cr), column-clamped,
  // which is the horizontal filter's edge replication.
  "int fc_ev(int c, ivec2 p) {\n"
  "  if (c == 0) { p = clamp(p, ivec2(0), textureSize(ev0, 0) - 1); return int(round(texelFetch(ev0, p, 0).r * 65535.0)); }\n"
  "  p = clamp(p, ivec2(0), textureSize(ev1, 0) - 1);\n"
  "  vec2 v = texelFetch(ev1, p, 0).rg;\n"
  "  return int(round((c == 1 ? v.x : v.y) * 65535.0));\n"
  "}\n"
  "int fc_el_up(int c, ivec2 q) {\n"
  "  int k = q.x >> 1;\n"
  "  if ((q.x & 1) == 0) return fc_ev(c, ivec2(k, q.y));\n"
  "  const int tap[8] = int[8](22, 94, -524, 2456, 2456, -524, 94, 22);\n"
  "  int s = 2048;\n"
  "  for (int i = 0; i < 8; i++) s += tap[i] * fc_ev(c, ivec2(k - 3 + i, q.y));\n"
  "  return clamp(s >> 12, 0, 65535);\n"
  "}\n"
  "int fc_el_at(int c, ivec2 q) { return fc[1].x == 1 ? fc_el(c, q) : fc_el_up(c, q); }\n"
  "int fc_int(int c, int i) { return fc[4 + 3 * c + (i >> 2)][i & 3]; }\n"
  "int fc_npiv(int c) { return fc_int(c, 0); }\n"
  "int fc_piv(int c, int i) { return fc_int(c, 1 + i); }\n"
  "int fc_piece_word(int c, int k) { return fc[13 + 2 * c + (k >> 2)][k & 3]; }\n"
  "int fc_clamp_piv(int c, int s) { return clamp(s, fc_piv(c, 0), fc_piv(c, fc_npiv(c) - 1)); }\n"
  // a (96-bit two's complement, x lowest) += coefficient * t, t < 2^21.
  "void fc_madd(inout uvec3 a, ivec2 coef, uint t) {\n"
  "  uint m, l, c0, c1, c2;\n"
  "  umulExtended(uint(coef.x), t, m, l);\n"
  "  a.x = uaddCarry(a.x, l, c0);\n"
  "  a.y = uaddCarry(a.y, m, c1);\n"
  "  a.y = uaddCarry(a.y, c0, c2);\n"
  "  a.z += c1 + c2;\n"
  "  int mh, lh;\n"
  "  imulExtended(coef.y, int(t), mh, lh);\n"
  "  a.y = uaddCarry(a.y, uint(lh), c0);\n"
  "  a.z += uint(mh) + c0;\n"
  "}\n"
  // max(a, 0) >> n, clipped to 0xFFFF (clauses 5.4.2.3.2 and 5.4.2.3.3).
  "int fc_mapped(uvec3 a, int n) {\n"
  "  if (int(a.z) < 0) return 0;\n"
  "  uvec3 r;\n"
  "  if (n >= 64) { r = uvec3(a.z >> (n - 64), 0u, 0u); }\n"
  "  else if (n >= 32) { int k = n - 32; r = uvec3(k == 0 ? a.y : (a.y >> k) | (a.z << (32 - k)), a.z >> k, 0u); }\n"
  "  else { int k = n; r = uvec3(k == 0 ? a.x : (a.x >> k) | (a.y << (32 - k)), k == 0 ? a.y : (a.y >> k) | (a.z << (32 - k)), a.z >> k); }\n"
  "  if (r.y != 0u || r.z != 0u || r.x > 65535u) return 65535;\n"
  "  return int(r.x);\n"
  "}\n"
  // (a * b) >> 20 for a, b < 2^21.
  "uint fc_mul20(uint a, uint b) { uint m, l; umulExtended(a, b, m, l); return (m << 12) | (l >> 20); }\n"
  // Clause 5.4.2.3.3's terms, which Cb and Cr share: one evaluation per
  // pixel. s0 is the down-sampled BL luma. Constant indices keep the terms
  // in registers; indexing them in a loop puts them in memory on some GPUs.
  "uint fc_t[22];\n"
  "void fc_mmr_terms(int s0, int s1, int s2) {\n"
  "  int bd = fc[0].y;\n"
  "  uint a0 = uint(fc_clamp_piv(0, s0)), a1 = uint(fc_clamp_piv(1, s1)), a2 = uint(fc_clamp_piv(2, s2));\n"
  "  uint b1 = uint(20 - bd), b2 = uint(20 - 2 * bd);\n"
  "  fc_t[0] = 1u << 20;\n"
  "  fc_t[1] = a0 << b1; fc_t[2] = a1 << b1; fc_t[3] = a2 << b1;\n"
  "  fc_t[4] = (a0 * a1) << b2; fc_t[5] = (a0 * a2) << b2; fc_t[6] = (a1 * a2) << b2;\n"
  "  fc_t[7] = fc_mul20(fc_t[4], fc_t[3]);\n"
  "  fc_t[8] = (a0 * a0) << b2; fc_t[9] = (a1 * a1) << b2; fc_t[10] = (a2 * a2) << b2;\n"
  "  fc_t[11] = fc_mul20(fc_t[4], fc_t[4]); fc_t[12] = fc_mul20(fc_t[5], fc_t[5]);\n"
  "  fc_t[13] = fc_mul20(fc_t[6], fc_t[6]); fc_t[14] = fc_mul20(fc_t[7], fc_t[7]);\n"
  "  fc_t[15] = fc_mul20(fc_t[1], fc_t[8]); fc_t[16] = fc_mul20(fc_t[2], fc_t[9]); fc_t[17] = fc_mul20(fc_t[3], fc_t[10]);\n"
  "  fc_t[18] = fc_mul20(fc_t[4], fc_t[11]); fc_t[19] = fc_mul20(fc_t[5], fc_t[12]);\n"
  "  fc_t[20] = fc_mul20(fc_t[6], fc_t[13]); fc_t[21] = fc_mul20(fc_t[7], fc_t[14]);\n"
  "}\n"
  // One uniform slot holds two coefficients.
  "void fc_madd2(inout uvec3 a, int e, uint t0, uint t1) {\n"
  "  ivec4 s = fc[e];\n"
  "  fc_madd(a, s.xy, t0);\n"
  "  fc_madd(a, s.zw, t1);\n"
  "}\n"
  // The coefficients past a piece's order are zero (fel_compose_pack), so
  // order 2 may add order 3's terms.
  "int fc_mmr(int c, int k) {\n"
  "  int e = 19 + (c * 8 + k) * 11;\n"
  "  uvec3 a = uvec3(0u);\n"
  "  fc_madd2(a, e + 0, fc_t[0], fc_t[1]);\n"
  "  fc_madd2(a, e + 1, fc_t[2], fc_t[3]);\n"
  "  fc_madd2(a, e + 2, fc_t[4], fc_t[5]);\n"
  "  fc_madd2(a, e + 3, fc_t[6], fc_t[7]);\n"
  "  if ((fc_piece_word(c, k) & 255) > 1) {\n"
  "    fc_madd2(a, e + 4, fc_t[8], fc_t[9]);\n"
  "    fc_madd2(a, e + 5, fc_t[10], fc_t[11]);\n"
  "    fc_madd2(a, e + 6, fc_t[12], fc_t[13]);\n"
  "    fc_madd2(a, e + 7, fc_t[14], fc_t[15]);\n"
  "    fc_madd2(a, e + 8, fc_t[16], fc_t[17]);\n"
  "    fc_madd2(a, e + 9, fc_t[18], fc_t[19]);\n"
  "    fc_madd2(a, e + 10, fc_t[20], fc_t[21]);\n"
  "  }\n"
  "  return fc_mapped(a, 4 + fc[0].x);\n"
  "}\n"
  // Clause 5.4.2.3.3's BL luma at chroma position q: [1 2 1] on two rows.
  "int fc_down(ivec2 q) {\n"
  "  int x = 2 * q.x, y = 2 * q.y;\n"
  "  int top = (fc_bl(0, ivec2(x - 1, y)) + 2 * fc_bl(0, ivec2(x, y)) + fc_bl(0, ivec2(x + 1, y)) + 2) >> 2;\n"
  "  int bot = (fc_bl(0, ivec2(x - 1, y + 1)) + 2 * fc_bl(0, ivec2(x, y + 1)) + fc_bl(0, ivec2(x + 1, y + 1)) + 2) >> 2;\n"
  "  return (top + bot + 1) >> 1;\n"
  "}\n"
  // Clause 5.4.3.2 LINEAR_DZ, clamped at vdr_in_max; saturated at 2^30,
  // beyond which clause 5.4.3.3 clips the same way.
  "int fc_nlq(int c, int e) {\n"
  "  return texelFetch(lut, ivec2(e, c), 0).g;\n"
  "}\n"
  // Clause 5.4.3.3 for a PQ base layer; returns h << (16 - hdr) / 65535.
  "float fc_out(int v, int r) {\n"
  "  int hdr = fc[0].w;\n"
  "  int h = v + (fc[1].y != 0 ? 0 : r) + (1 << (15 - hdr));\n"
  "  h = clamp(h >> (16 - hdr), 0, (1 << hdr) - 1);\n"
  "  return float(h << (16 - hdr)) / 65535.0;\n"
  "}\n"
  // The frame's table (fel_compose_table): the mapped value of a
  // polynomial piece, or the negative of 1 + the MMR piece index. MMR needs
  // the three BL samples, so the chroma pass computes it.
  "int fc_map_poly(int c, int s) {\n"
  "  return texelFetch(lut, ivec2(s, c), 0).r;\n"
  "}\n"
  "ivec2 fc_chroma_poly(ivec2 q) {\n"
  "  return ivec2(fc_map_poly(1, fc_bl(1, q)), fc_map_poly(2, fc_bl(2, q)));\n"
  "}\n"
  "ivec2 fc_chroma_mmr(ivec2 q) {\n"
  "  int cb = fc_bl(1, q), cr = fc_bl(2, q);\n"
  "  ivec2 v = ivec2(fc_map_poly(1, cb), fc_map_poly(2, cr));\n"
  "  if (v.x < 0 || v.y < 0) {\n"
  "    fc_mmr_terms(fc_down(q), cb, cr);\n"
  "    if (v.x < 0) v.x = fc_mmr(1, -v.x - 1);\n"
  "    if (v.y < 0) v.y = fc_mmr(2, -v.y - 1);\n"
  "  }\n"
  "  return v;\n"
  "}\n";

// Annex B.3's vertical EL filters: EL width x BL height (Y) or half of each
// (Cb, Cr), clipped to 0..0xFFFF.
static const char fel_compose_glsl_v_luma[] =
  "ivec2 q = ivec2(gl_FragCoord.xy);\n"
  "color = vec4(float(fc_el_v(0, q.x, q.y)) / 65535.0, 0.0, 0.0, 1.0);\n";

static const char fel_compose_glsl_v_chroma[] =
  "ivec2 q = ivec2(gl_FragCoord.xy);\n"
  "color = vec4(float(fc_el_v(1, q.x, q.y)) / 65535.0, float(fc_el_v(2, q.x, q.y)) / 65535.0, 0.0, 1.0);\n";

static const char fel_compose_glsl_luma[] =
  "ivec2 q = ivec2(gl_FragCoord.xy);\n"
  "int v = fc_map_poly(0, fc_bl(0, q));\n"
  "color = vec4(fc_out(v, fc_nlq(0, fc_el_at(0, q))), 0.0, 0.0, 1.0);\n";

static const char fel_compose_glsl_chroma_poly[] =
  "ivec2 q = ivec2(gl_FragCoord.xy);\n"
  "ivec2 v = fc_chroma_poly(q);\n"
  "color = vec4(fc_out(v.x, fc_nlq(1, fc_el_at(1, q))), fc_out(v.y, fc_nlq(2, fc_el_at(2, q))), 0.0, 1.0);\n";

static const char fel_compose_glsl_chroma[] =
  "ivec2 q = ivec2(gl_FragCoord.xy);\n"
  "ivec2 v = fc_chroma_mmr(q);\n"
  "color = vec4(fc_out(v.x, fc_nlq(1, fc_el_at(1, q))), fc_out(v.y, fc_nlq(2, fc_el_at(2, q))), 0.0, 1.0);\n";

#ifndef FEL_COMPOSE_CPU_ONLY
// Each workgroup writes 64 by 8 pixels. Its 32 EL columns and seven halo
// columns fit in a row of shared memory. Reuse the source rows for vertical
// filtering, and clip that intermediate result before the horizontal taps.
enum {
  FC_TILE_X = 32,
  FC_TILE_Y = 8,
  FC_TILE_SHARED_BYTES = 2 * FC_TILE_Y * (FC_TILE_X + 7) * sizeof(uint32_t),
};
static const char fel_compose_glsl_tile_header[] =
  "shared uint tile[8][39], raw_tile[8][39];\n"
  "int fc_shared_v(int c, int x, int local_y) {\n"
  "  int k = (local_y >> 1) + 2;\n"
  "  uint part = c <= 1 ? 0u : 16u;\n"
  "  int a = int((raw_tile[k - 1][x] >> part) & 65535u);\n"
  "  int b = int((raw_tile[k][x] >> part) & 65535u);\n"
  "  int d = int((raw_tile[k + 1][x] >> part) & 65535u);\n"
  "  int v;\n"
  "  if (c == 0) {\n"
  "    v = (local_y & 1) == 0 ? (-3 * int(raw_tile[k - 2][x]) + 29 * a + 111 * b - 9 * d + 64) >> 7 :\n"
  "      (-9 * a + 111 * b + 29 * d - 3 * int(raw_tile[k + 2][x]) + 64) >> 7;\n"
  "  } else {\n"
  "    v = ((local_y & 1) == 0 ? 64 * a + 192 * b + 128 : 192 * b + 64 * d + 128) >> 8;\n"
  "  }\n"
  "  return clamp(v, 0, 65535);\n"
  "}\n"
  "int fc_tile_odd(int c, ivec2 local) {\n"
  "  uint part = c <= 1 ? 0u : 16u;\n"
  "  const int tap[4] = int[4](22, 94, -524, 2456);\n"
  "  int s = 2048;\n"
  "  for (int i = 0; i < 4; i++) {\n"
  "    int a = int((tile[local.y][local.x + i] >> part) & 65535u);\n"
  "    int b = int((tile[local.y][local.x + 7 - i] >> part) & 65535u);\n"
  "    s += tap[i] * (a + b);\n"
  "  }\n"
  "  return clamp(s >> 12, 0, 65535);\n"
  "}\n"
  "uint fc_tile_chroma_in(int x, int y) { return uint(fc_el(1, ivec2(x, y))) | (uint(fc_el(2, ivec2(x, y))) << 16); }\n"
  "uint fc_tile_chroma_v(int x, int y) { return uint(fc_shared_v(1, x, y)) | (uint(fc_shared_v(2, x, y)) << 16); }\n";

static const char fel_compose_glsl_tile_luma[] =
  "ivec2 g = ivec2(gl_GlobalInvocationID.xy);\n"
  "ivec2 local = ivec2(gl_LocalInvocationID.xy);\n"
  "int last = imageSize(fc_target).x / 2 - 1;\n"
  "int x = g.x - 3;\n"
  "int y0 = int(gl_WorkGroupID.y) * 4 + local.y - 2;\n"
  "raw_tile[local.y][local.x] = uint(fc_el(0, ivec2(clamp(x, 0, last), y0)));\n"
  "if (local.x < 7) raw_tile[local.y][local.x + 32] = uint(fc_el(0, ivec2(clamp(x + 32, 0, last), y0)));\n"
  "barrier();\n"
  "tile[local.y][local.x] = uint(fc_shared_v(0, local.x, local.y));\n"
  "if (local.x < 7) tile[local.y][local.x + 32] = uint(fc_shared_v(0, local.x + 32, local.y));\n"
  "barrier();\n"
  "ivec2 q = ivec2(2 * g.x, g.y);\n"
  "if (all(lessThan(q, imageSize(fc_target)))) {\n"
  "  int even_el = int(tile[local.y][local.x + 3]);\n"
  "  float y = fc_out(fc_map_poly(0, fc_bl(0, q)), fc_nlq(0, even_el));\n"
  "  imageStore(fc_target, q, vec4(y, 0.0, 0.0, 1.0));\n"
  "  q.x++;\n"
  "  y = fc_out(fc_map_poly(0, fc_bl(0, q)), fc_nlq(0, fc_tile_odd(0, local)));\n"
  "  imageStore(fc_target, q, vec4(y, 0.0, 0.0, 1.0));\n"
  "}\n";

// MAP is fc_chroma_poly, or fc_chroma_mmr when a chroma piece is MMR.
#define FC_TILE_CHROMA_BODY(MAP) \
  "ivec2 g = ivec2(gl_GlobalInvocationID.xy);\n" \
  "ivec2 local = ivec2(gl_LocalInvocationID.xy);\n" \
  "int last = imageSize(fc_target).x / 2 - 1;\n" \
  "int x = g.x - 3;\n" \
  "int y0 = int(gl_WorkGroupID.y) * 4 + local.y - 2;\n" \
  "raw_tile[local.y][local.x] = fc_tile_chroma_in(clamp(x, 0, last), y0);\n" \
  "if (local.x < 7) raw_tile[local.y][local.x + 32] = fc_tile_chroma_in(clamp(x + 32, 0, last), y0);\n" \
  "barrier();\n" \
  "tile[local.y][local.x] = fc_tile_chroma_v(local.x, local.y);\n" \
  "if (local.x < 7) tile[local.y][local.x + 32] = fc_tile_chroma_v(local.x + 32, local.y);\n" \
  "barrier();\n" \
  "ivec2 q = ivec2(2 * g.x, g.y);\n" \
  "if (all(lessThan(q, imageSize(fc_target)))) {\n" \
  "  uint even_el = tile[local.y][local.x + 3];\n" \
  "  ivec2 v = " MAP "(q);\n" \
  "  float cb = fc_out(v.x, fc_nlq(1, int(even_el & 65535u)));\n" \
  "  float cr = fc_out(v.y, fc_nlq(2, int(even_el >> 16)));\n" \
  "  imageStore(fc_target, q, vec4(cb, cr, 0.0, 1.0));\n" \
  "  q.x++;\n" \
  "  v = " MAP "(q);\n" \
  "  cb = fc_out(v.x, fc_nlq(1, fc_tile_odd(1, local)));\n" \
  "  cr = fc_out(v.y, fc_nlq(2, fc_tile_odd(2, local)));\n" \
  "  imageStore(fc_target, q, vec4(cb, cr, 0.0, 1.0));\n" \
  "}\n"
static const char fel_compose_glsl_tile_chroma_poly[] = FC_TILE_CHROMA_BODY("fc_chroma_poly");
static const char fel_compose_glsl_tile_chroma[] = FC_TILE_CHROMA_BODY("fc_chroma_mmr");

// One layer's planes: the texture and channel holding each component, as
// UNORM16 with the code in the top bits (code << (16 - bit depth)).
struct fel_compose_layer {
  pl_tex tex[3];
  int channel[3];
};

static struct {
  pl_dispatch dispatch;
  pl_tex luma, chroma, v_luma, v_chroma, unused, table;
  int32_t u[FC_U_SIZE][4];
  int32_t table_data[FEL_COMPOSE_TABLE_ROWS][FEL_COMPOSE_TABLE_WIDTH][2];
  struct fel_compose_params table_params;
  bool table_valid;
  // The controls only: compose with the fragment passes where the GPU could
  // tile, so that both paths are checked.
  bool fragment_only;
  // Diagnostic only (the controls and the window helper's frame stage rows):
  // when set, each pass's GPU time (ns, from earlier frames; a query the GPU
  // has not answered yet reads 0) accumulates in timing_ns, and timing_samples
  // counts the answered queries. Nothing reads them back to decide anything.
  bool timing;
  pl_gpu gpu_for_timing;
  pl_timer timer[4];
  uint64_t timing_ns[4];
  unsigned timing_samples[4];
} fel_compose_gpu;

static inline pl_tex fel_compose_target(pl_gpu gpu, pl_tex *t, int w, int h, int comps) {
  if (*t && ((*t)->params.w != w || (*t)->params.h != h)) pl_tex_destroy(gpu, t);
  if (!*t) {
    pl_fmt fmt = pl_find_fmt(gpu, PL_FMT_UNORM, comps, 16, 16,
                             PL_FMT_CAP_RENDERABLE | PL_FMT_CAP_SAMPLEABLE | PL_FMT_CAP_LINEAR);
    if (!fmt) return NULL;
    *t = pl_tex_create(gpu, pl_tex_params(.w = w, .h = h, .format = fmt,
                                          .sampleable = true, .renderable = true,
                                          .storable = fmt->caps & PL_FMT_CAP_STORABLE,
                                          .host_readable = fmt->caps & PL_FMT_CAP_HOST_READABLE));
  }
  return *t;
}

// ev0/ev1 are the vertical pass's results, or (an EL at BL size, or the
// vertical pass itself) a 1x1 placeholder the body never reads. libplacebo
// binds each texture once, and the layers often share one (Cb and Cr
// interleaved in a mapped P010 surface), so each distinct texture becomes
// one descriptor fct<n> and the shader's names are #defined onto them.
static inline bool fel_compose_pass(int index, pl_tex target, const struct fel_compose_layer *bl,
                                    const struct fel_compose_layer *el, pl_tex ev0, pl_tex ev1,
                                    const char *body) {
  pl_timer timer = NULL;
  if (fel_compose_gpu.timing) {
    timer = fel_compose_gpu.timer[index];
    if (timer) {
      uint64_t ns = pl_timer_query(fel_compose_gpu.gpu_for_timing, timer);
      fel_compose_gpu.timing_ns[index] += ns;
      fel_compose_gpu.timing_samples[index] += ns != 0;
    }
  }
  static const char *names[9] = {"bl0", "bl1", "bl2", "el0", "el1", "el2", "ev0", "ev1", "lut"};
  static const char *slots[9] = {"fct0", "fct1", "fct2", "fct3", "fct4", "fct5", "fct6", "fct7", "fct8"};
  const pl_tex objects[9] = {bl->tex[0], bl->tex[1], bl->tex[2], el->tex[0], el->tex[1], el->tex[2],
                             ev0 ? ev0 : fel_compose_gpu.unused, ev1 ? ev1 : fel_compose_gpu.unused,
                             fel_compose_gpu.table};
  struct pl_shader_desc d[10];
  int count = 0;
  bool tiled = body == fel_compose_glsl_tile_luma || body == fel_compose_glsl_tile_chroma_poly ||
               body == fel_compose_glsl_tile_chroma;
  char header[sizeof(fel_compose_glsl_header) + sizeof(fel_compose_glsl_tile_header) + 9 * 24];
  int used = 0;
  for (int i = 0; i < 9; i++) {
    int slot = 0;
    while (slot < count && d[slot].binding.object != objects[i]) slot++;
    if (slot == count)
      d[count++] = (struct pl_shader_desc){
          .desc = {.name = slots[slot], .type = PL_DESC_SAMPLED_TEX},
          .binding = {.object = objects[i],
                      .address_mode = PL_TEX_ADDRESS_CLAMP,
                      .sample_mode = PL_TEX_SAMPLE_NEAREST}};
    used += snprintf(header + used, sizeof(header) - used, "#define %s %s\n", names[i], slots[slot]);
  }
  snprintf(header + used, sizeof(header) - used, "%s%s", fel_compose_glsl_header,
           tiled ? fel_compose_glsl_tile_header : "");
  if (tiled)
    d[count++] = (struct pl_shader_desc){
        .desc = {.name = "fc_target", .type = PL_DESC_STORAGE_IMG,
                 .access = PL_DESC_ACCESS_WRITEONLY},
        .binding = {.object = target}};
  struct pl_var var = pl_var_ivec4("fc");
  var.dim_a = FC_U_SIZE;
  struct pl_shader_var v = {.var = var, .data = fel_compose_gpu.u, .dynamic = true};
  pl_shader sh = pl_dispatch_begin(fel_compose_gpu.dispatch);
  bool ok = pl_shader_custom(sh, &(struct pl_custom_shader){
      .description = FEL_COMPOSE_METHOD, .header = header, .body = body,
      .input = PL_SHADER_SIG_NONE, .output = tiled ? PL_SHADER_SIG_NONE : PL_SHADER_SIG_COLOR,
      .descriptors = d, .num_descriptors = count, .variables = &v, .num_variables = 1,
      .output_w = tiled ? 0 : target->params.w, .output_h = tiled ? 0 : target->params.h,
      .compute = tiled, .compute_shmem = tiled ? FC_TILE_SHARED_BYTES : 0,
      .compute_group_size = {tiled ? FC_TILE_X : 0, tiled ? FC_TILE_Y : 0}});
  if (!ok) {
    pl_dispatch_abort(fel_compose_gpu.dispatch, &sh);
    return false;
  }
  if (tiled) {
    const int block_w = FC_TILE_X * 2;
    int w = target->params.w, h = target->params.h;
    return pl_dispatch_compute(fel_compose_gpu.dispatch, pl_dispatch_compute_params(
        .shader = &sh, .timer = timer,
        .dispatch_size = {(w + block_w - 1) / block_w, (h + FC_TILE_Y - 1) / FC_TILE_Y, 1}));
  }
  return pl_dispatch_finish(fel_compose_gpu.dispatch,
                            pl_dispatch_params(.shader = &sh, .target = target, .timer = timer));
}

// Composes one frame. width x height is the BL; the EL is the same size or
// half of it. On success *luma (R16) and *chroma (RG16, Cb then Cr) hold the
// composed codes << (16 - hdr_bit_depth). Returns NULL or why it refused.
static inline const char *fel_compose_render(pl_log log, pl_gpu gpu,
                                             const struct fel_compose_params *p,
                                             const struct fel_compose_layer *bl,
                                             const struct fel_compose_layer *el,
                                             int width, int height, int el_width, int el_height,
                                             pl_tex *luma, pl_tex *chroma) {
  const char *why = fel_compose_check(p);
  if (why) return why;
  if (gpu->glsl.version < 400 || !gpu->glsl.vulkan)
    return "CCM 001 composition needs Vulkan GLSL 4.00 integer arithmetic";
  if (width < 2 || height < 2 || (width & 1) || (height & 1))
    return "CCM 001 composition: BL must have positive even dimensions";
  int scale = el_width == width && el_height == height ? 1 :
              2 * el_width == width && 2 * el_height == height ? 2 : 0;
  if (!scale) return "CCM 001 composition: EL must be BL size or half of it";
  if (!fel_compose_gpu.dispatch) fel_compose_gpu.dispatch = pl_dispatch_create(log, gpu);
  if (fel_compose_gpu.timing && !fel_compose_gpu.timer[0]) {
    fel_compose_gpu.gpu_for_timing = gpu;
    for (int i = 0; i < 4; i++) fel_compose_gpu.timer[i] = pl_timer_create(gpu);
  }
  if (!fel_compose_gpu.dispatch ||
      !fel_compose_target(gpu, &fel_compose_gpu.luma, width, height, 1) ||
      !fel_compose_target(gpu, &fel_compose_gpu.chroma, width / 2, height / 2, 2) ||
      !fel_compose_target(gpu, &fel_compose_gpu.unused, 1, 1, 2))
    return "CCM 001 composition: renderable UNORM16 R and RG targets";
  if (!fel_compose_gpu.table) {
    pl_fmt fmt = pl_find_fmt(gpu, PL_FMT_SINT, 2, 32, 32, PL_FMT_CAP_SAMPLEABLE);
    if (fmt)
      fel_compose_gpu.table = pl_tex_create(gpu, pl_tex_params(.w = FEL_COMPOSE_TABLE_WIDTH, .h = FEL_COMPOSE_TABLE_ROWS, .format = fmt,
                                                                .sampleable = true, .host_writable = true));
  }
  if (!fel_compose_gpu.table)
    return "CCM 001 composition: mapping table";
  // The same composition parameters can accompany different per-frame
  // display metadata. Reuse the table only on an exact parameter match.
  if (!fel_compose_gpu.table_valid ||
      memcmp(&fel_compose_gpu.table_params, p, sizeof(*p)) != 0) {
    fel_compose_table(p, fel_compose_gpu.table_data);
    if (!pl_tex_upload(gpu, pl_tex_transfer_params(.tex = fel_compose_gpu.table,
                                                    .ptr = fel_compose_gpu.table_data)))
      return "CCM 001 composition: mapping table upload";
    memcpy(&fel_compose_gpu.table_params, p, sizeof(*p));
    fel_compose_gpu.table_valid = true;
  }
  fel_compose_pack(p, scale, bl->channel, el->channel, fel_compose_gpu.u);
  bool mmr = fel_compose_chroma_has_mmr(p);
  // Both output planes must have an even width for adjacent-pixel writes.
  bool tiled = !fel_compose_gpu.fragment_only && scale == 2 && width % 4 == 0 && gpu->glsl.compute &&
               gpu->glsl.max_shmem_size >= FC_TILE_SHARED_BYTES &&
               gpu->glsl.max_group_threads >= FC_TILE_X * FC_TILE_Y &&
               gpu->glsl.max_group_size[0] >= FC_TILE_X && gpu->glsl.max_group_size[1] >= FC_TILE_Y &&
               fel_compose_gpu.luma->params.storable && fel_compose_gpu.chroma->params.storable;
  pl_tex ev0 = NULL, ev1 = NULL;
  if (scale == 2 && !tiled) {
    if (!(ev0 = fel_compose_target(gpu, &fel_compose_gpu.v_luma, el_width, height, 1)) ||
        !(ev1 = fel_compose_target(gpu, &fel_compose_gpu.v_chroma, el_width / 2, height / 2, 2)))
      return "CCM 001 composition: renderable UNORM16 R and RG targets";
    if (!fel_compose_pass(0, ev0, bl, el, NULL, NULL, fel_compose_glsl_v_luma) ||
        !fel_compose_pass(1, ev1, bl, el, NULL, NULL, fel_compose_glsl_v_chroma))
      return "CCM 001 composition shader dispatch";
  }
  const char *luma_body = tiled ? fel_compose_glsl_tile_luma : fel_compose_glsl_luma;
  const char *chroma_body = tiled ? (mmr ? fel_compose_glsl_tile_chroma : fel_compose_glsl_tile_chroma_poly) :
                            mmr ? fel_compose_glsl_chroma : fel_compose_glsl_chroma_poly;
  if (!fel_compose_pass(2, fel_compose_gpu.luma, bl, el, ev0, ev1, luma_body) ||
      !fel_compose_pass(3, fel_compose_gpu.chroma, bl, el, ev0, ev1, chroma_body))
    return "CCM 001 composition shader dispatch";
  *luma = fel_compose_gpu.luma;
  *chroma = fel_compose_gpu.chroma;
  return NULL;
}

// The composed picture as a libplacebo frame: Dolby Vision colour with the
// RPU's matrices and offsets, no reshaping (no pivots), no NLQ and no
// enhancement layer. *dovi receives the metadata the frame points at.
static inline struct pl_frame fel_compose_frame(pl_tex luma, pl_tex chroma, int hdr_bit_depth,
                                                const struct pl_dovi_metadata *rpu,
                                                struct pl_dovi_metadata *dovi) {
  *dovi = *rpu;
  for (int c = 0; c < 3; c++)
    dovi->comp[c].num_pivots = 0;
  dovi->nlq_active = false;
  return (struct pl_frame){
      .num_planes = 2,
      .planes = {{.texture = luma, .components = 1,
                  .component_mapping = {0, PL_CHANNEL_NONE, PL_CHANNEL_NONE, PL_CHANNEL_NONE}},
                 {.texture = chroma, .components = 2,
                  .component_mapping = {1, 2, PL_CHANNEL_NONE, PL_CHANNEL_NONE}}},
      .repr = {.sys = PL_COLOR_SYSTEM_DOLBYVISION, .levels = PL_COLOR_LEVELS_FULL, .dovi = dovi,
               .bits = {.sample_depth = 16, .color_depth = hdr_bit_depth,
                        .bit_shift = 16 - hdr_bit_depth}}};
}

// Waits for the GPU, then collects every pass time it has not reported yet.
static inline void fel_compose_timing_drain(pl_gpu gpu) {
  if (!fel_compose_gpu.timing) return;
  pl_gpu_finish(gpu);
  for (int k = 0; k < 4; k++)
    for (uint64_t ns; fel_compose_gpu.timer[k] && (ns = pl_timer_query(gpu, fel_compose_gpu.timer[k])); ) {
      fel_compose_gpu.timing_ns[k] += ns;
      fel_compose_gpu.timing_samples[k]++;
    }
}

static inline void fel_compose_destroy(pl_gpu gpu) {
  pl_tex_destroy(gpu, &fel_compose_gpu.luma);
  pl_tex_destroy(gpu, &fel_compose_gpu.chroma);
  pl_tex_destroy(gpu, &fel_compose_gpu.v_luma);
  pl_tex_destroy(gpu, &fel_compose_gpu.v_chroma);
  pl_tex_destroy(gpu, &fel_compose_gpu.unused);
  pl_tex_destroy(gpu, &fel_compose_gpu.table);
  fel_compose_gpu.table_valid = false;
  for (int i = 0; i < 4; i++) pl_timer_destroy(gpu, &fel_compose_gpu.timer[i]);
  pl_dispatch_destroy(&fel_compose_gpu.dispatch);
}
#endif  // FEL_COMPOSE_CPU_ONLY
#endif

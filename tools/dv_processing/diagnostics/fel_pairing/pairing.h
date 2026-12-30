// SPDX-License-Identifier: Apache-2.0
#ifndef PLURX_FEL_PAIRING_PROTOTYPE_H
#define PLURX_FEL_PAIRING_PROTOTYPE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// An entire closed, shared-IDR window must fit. The prototype does not infer a
// safe fence from a reorder depth. Scanning and runtime stage metadata and
// borrowed frame references respectively; neither queue grows with the title.
enum { PAIR_LIMIT = 33 };
enum pair_layer { PAIR_BL, PAIR_EL, PAIR_LAYERS };
enum pair_kind { PAIR_UNKNOWN, PAIR_FEL, PAIR_MEL };
enum pair_result {
  PAIR_OK, PAIR_SKIP_MEL, PAIR_KIND, PAIR_BOUND, PAIR_INCOMPLETE, PAIR_ANCHOR,
  PAIR_IDENTITY, PAIR_DUPLICATE, PAIR_TIMING, PAIR_DISCONTINUITY, PAIR_DECODE,
  PAIR_STATE,
};
enum pair_timing_origin { PAIR_INVALID, PAIR_CONTAINER, PAIR_SYNTHESIZED };

struct pair_time {
  int64_t pts, duration;
};

struct pair_picture {
  uint64_t au;       // Source AU ordinal. The common IDR AU defines the epoch.
  uint64_t witness;  // Fixture stand-in for a digest of coded layer and RPU input.
  int32_t poc;       // Full POC, derived independently for each layer.
  bool closed_idr;
  enum pair_timing_origin timing_origin;
  struct pair_time time;  // Original presentation tuple, in the BL time base.
};

struct pair_window {
  enum pair_kind kind;
  int64_t start, end;
  // Scanner has observed both closed boundaries (or a proved complete EOF)
  // and supported syntax with one output picture per layer per source AU.
  bool complete;
};

struct pair_receipt {
  enum pair_result result;
  size_t count;
  // Preserve decoder input order independently for each layer.
  struct pair_picture coded[PAIR_LAYERS][PAIR_LIMIT];
  size_t display[PAIR_LAYERS][PAIR_LIMIT];  // Coded ordinal -> display ordinal.
  struct pair_time times[PAIR_LIMIT];
};

static inline bool pair_same_time(struct pair_time a, struct pair_time b) {
  return a.pts == b.pts && a.duration == b.duration;
}

static inline bool pair_valid_time(struct pair_picture p) {
  return p.timing_origin == PAIR_CONTAINER && p.time.pts >= 0 &&
         p.time.duration > 0 && p.time.pts < INT64_MAX - p.time.duration;
}

static inline enum pair_result pair_scan(
    struct pair_receipt *out, struct pair_window window,
    const struct pair_picture *bl, size_t bl_count,
    const struct pair_picture *el, size_t el_count) {
  *out = (struct pair_receipt){.result = PAIR_INCOMPLETE};
  if (window.kind == PAIR_MEL)
    return out->result = PAIR_SKIP_MEL;
  if (window.kind != PAIR_FEL)
    return out->result = PAIR_KIND;
  if (bl_count > PAIR_LIMIT || el_count > PAIR_LIMIT)
    return out->result = PAIR_BOUND;
  if (!window.complete || !bl_count || bl_count != el_count)
    return out->result;
  if (!bl[0].closed_idr || !el[0].closed_idr || bl[0].poc || el[0].poc ||
      bl[0].au != el[0].au)
    return out->result = PAIR_ANCHOR;

  for (size_t i = 0; i < bl_count; i++) {
    if (i && (bl[i].closed_idr || el[i].closed_idr || bl[i].au <= bl[i - 1].au))
      return out->result = PAIR_DISCONTINUITY;
    if (bl[i].au != el[i].au || !bl[i].witness || !el[i].witness ||
        bl[i].poc < 0 || el[i].poc < 0)
      return out->result = PAIR_IDENTITY;
    if (!pair_valid_time(bl[i]) || !pair_valid_time(el[i]))
      return out->result = PAIR_TIMING;
    if (!pair_same_time(bl[i].time, el[i].time))
      return out->result = PAIR_TIMING;  // The input must inherit one source AU tuple.
    for (size_t j = 0; j < i; j++) {
      if (bl[j].poc == bl[i].poc || el[j].poc == el[i].poc ||
          bl[j].time.pts == bl[i].time.pts)
        return out->result = PAIR_DUPLICATE;
    }
  }

  // Every BL picture has precisely one EL partner with the same full POC.
  // For this small fixed bound, rank and join directly without allocation.
  for (size_t i = 0; i < bl_count; i++) {
    size_t rank = 0, match = el_count;
    for (size_t j = 0; j < bl_count; j++) {
      rank += bl[j].poc < bl[i].poc;
      if (el[j].poc == bl[i].poc)
        match = j;
    }
    if (match == el_count)
      return out->result = PAIR_IDENTITY;
    out->coded[PAIR_BL][i] = bl[i];
    out->coded[PAIR_EL][match] = el[match];
    out->display[PAIR_BL][i] = out->display[PAIR_EL][match] = rank;
    out->times[rank] = bl[i].time;
  }

  // Coverage is proved by the BL, including both boundaries. The EL tuple is
  // sourced from this exact BL picture, never inferred from decoder output.
  int64_t next = window.start;
  for (size_t i = 0; i < bl_count; i++) {
    if (out->times[i].pts != next)
      return out->result = PAIR_DISCONTINUITY;
    next += out->times[i].duration;
  }
  if (next != window.end)
    return out->result = PAIR_INCOMPLETE;
  out->count = bl_count;
  return out->result = PAIR_OK;
}

// A displaced closed group can be replayed against an independently
// verified intact reference for the same edit. A layer offset, even at two
// successive IDRs, is insufficient. The reference binds the base timeline
// and both coded identities in their own submission orders. Here the EL
// witness includes the RPU that travels with it, including inherited state.
// The caller must establish those witnesses independently of AU timing.
static inline enum pair_result pair_recover_late_el(
    struct pair_receipt *out, const struct pair_receipt *reference,
    const struct pair_picture *bl, const struct pair_picture *el, size_t count,
    const struct pair_picture *next_bl) {
  *out = (struct pair_receipt){.result = PAIR_INCOMPLETE};
  if (!reference || !next_bl || reference->result != PAIR_OK || !count ||
      count > PAIR_LIMIT || count != reference->count)
    return out->result;
  for (size_t i = 0; i < count; i++) {
    const struct pair_picture b = reference->coded[PAIR_BL][i];
    const struct pair_picture e = reference->coded[PAIR_EL][i];
    if (bl[i].au == UINT64_MAX || el[i].au != bl[i].au + 1 ||
        (i && bl[i].au != bl[i - 1].au + 1))
      return out->result = PAIR_DISCONTINUITY;
    if (bl[i].closed_idr != (i == 0) || el[i].closed_idr != (i == 0))
      return out->result = PAIR_ANCHOR;
    if (!b.witness || !e.witness || bl[i].witness != b.witness ||
        el[i].witness != e.witness || bl[i].poc != b.poc || el[i].poc != e.poc)
      return out->result = PAIR_IDENTITY;
    const struct pair_picture *carrier = i + 1 < count ? &bl[i + 1] : next_bl;
    if (carrier->au != el[i].au)
      return out->result = PAIR_DISCONTINUITY;
    if (!pair_valid_time(bl[i]) || !pair_valid_time(el[i]) ||
        !pair_valid_time(*carrier) || !pair_same_time(bl[i].time, b.time) ||
        !pair_same_time(el[i].time, carrier->time))
      return out->result = PAIR_TIMING;
  }
  // Preserve the scan's POC mapping, but recheck the actual source AUs and
  // inherited timestamps at submission, including the EL lookahead packet.
  *out = *reference;
  for (size_t i = 0; i < count; i++) {
    out->coded[PAIR_BL][i] = bl[i];
    out->coded[PAIR_EL][i] = el[i];
  }
  return PAIR_OK;
}

// The decoder adapter transports the exact token assigned to an admitted AU.
// It may see a repaired PTS/duration but cannot mint or recover a lost token.
struct pair_token {
  uint64_t generation;
  enum pair_layer layer;
  size_t ordinal;
};

struct pair_submission {
  struct pair_token token;
  struct pair_time time;  // Always write both values before sending to the decoder.
};

struct pair_runtime {
  const struct pair_receipt *receipt;
  uint64_t generation;
  enum pair_result failure;
  size_t submitted[PAIR_LAYERS], retained, peak;
  const void *frames[PAIR_LAYERS][PAIR_LIMIT];
  bool committed;
};

static inline void pair_flush(struct pair_runtime *rt) {
  *rt = (struct pair_runtime){.generation = rt->generation};
}

static inline enum pair_result pair_refuse(struct pair_runtime *rt,
                                          enum pair_result reason) {
  if (rt->failure == PAIR_OK)
    rt->failure = reason;
  // Borrowed references are released by the adapter. Invalidate all results.
  rt->committed = false;
  rt->retained = 0;
  for (size_t layer = 0; layer < PAIR_LAYERS; layer++)
    for (size_t i = 0; i < PAIR_LIMIT; i++)
      rt->frames[layer][i] = NULL;
  return rt->failure;
}

static inline enum pair_result pair_begin(struct pair_runtime *rt,
                                         const struct pair_receipt *receipt) {
  if (rt->failure != PAIR_OK)
    return rt->failure;
  if (rt->receipt || rt->generation == UINT64_MAX)
    return pair_refuse(rt, PAIR_STATE);
  if (receipt->result != PAIR_OK)
    return pair_refuse(rt, receipt->result);
  if (!receipt->count || receipt->count > PAIR_LIMIT)
    return pair_refuse(rt, PAIR_STATE);
  rt->receipt = receipt;
  rt->generation++;
  return PAIR_OK;
}

static inline enum pair_result pair_submit(
    struct pair_runtime *rt, enum pair_layer layer, struct pair_picture observed,
    struct pair_submission *out) {
  *out = (struct pair_submission){0};
  if (rt->failure != PAIR_OK)
    return rt->failure;
  if (!rt->receipt || rt->committed || (unsigned)layer >= PAIR_LAYERS)
    return pair_refuse(rt, PAIR_STATE);
  if (!pair_valid_time(observed))
    return pair_refuse(rt, PAIR_TIMING);

  size_t i = rt->submitted[layer];
  if (i >= rt->receipt->count)
    return pair_refuse(rt, PAIR_IDENTITY);
  struct pair_picture expected = rt->receipt->coded[layer][i];
  if (observed.au != expected.au || observed.witness != expected.witness ||
      observed.poc != expected.poc || observed.closed_idr != expected.closed_idr)
    return pair_refuse(rt, PAIR_IDENTITY);
  if (!pair_same_time(observed.time, expected.time))
    return pair_refuse(rt, PAIR_TIMING);

  out->token = (struct pair_token){rt->generation, layer, i};
  out->time = rt->receipt->times[rt->receipt->display[layer][i]];
  rt->submitted[layer]++;
  return PAIR_OK;
}

static inline enum pair_result pair_receive(
    struct pair_runtime *rt, enum pair_layer layer, struct pair_token token,
    struct pair_time reported, bool timing_invalid, const void *frame) {
  if (rt->failure != PAIR_OK)
    return rt->failure;
  if (!rt->receipt || rt->committed || (unsigned)layer >= PAIR_LAYERS)
    return pair_refuse(rt, PAIR_STATE);
  if (timing_invalid || !frame || token.generation != rt->generation ||
      token.layer != layer || token.ordinal >= rt->submitted[layer])
    return pair_refuse(rt, PAIR_DECODE);

  size_t rank = rt->receipt->display[layer][token.ordinal];
  if (!pair_same_time(reported, rt->receipt->times[rank]))
    return pair_refuse(rt, PAIR_TIMING);
  if (rt->frames[layer][rank])
    return pair_refuse(rt, PAIR_DUPLICATE);
  rt->frames[layer][rank] = frame;
  rt->retained++;
  if (rt->retained > rt->peak)
    rt->peak = rt->retained;
  return PAIR_OK;
}

static inline enum pair_result pair_finish(struct pair_runtime *rt,
                                          bool decoders_drained) {
  if (rt->failure != PAIR_OK)
    return rt->failure;
  if (!rt->receipt || rt->committed)
    return pair_refuse(rt, PAIR_STATE);
  if (!decoders_drained || rt->retained != PAIR_LAYERS * rt->receipt->count)
    return pair_refuse(rt, PAIR_INCOMPLETE);
  rt->committed = true;
  return PAIR_OK;
}

static inline bool pair_get(const struct pair_runtime *rt, size_t rank,
                            const void **bl, const void **el) {
  *bl = *el = NULL;
  if (!rt->committed || rank >= rt->receipt->count)
    return false;
  *bl = rt->frames[PAIR_BL][rank];
  *el = rt->frames[PAIR_EL][rank];
  return true;
}

#endif

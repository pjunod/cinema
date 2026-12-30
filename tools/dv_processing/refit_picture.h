// SPDX-License-Identifier: Apache-2.0
#ifndef PLURX_REFIT_PICTURE_H
#define PLURX_REFIT_PICTURE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// Only classify a demonstrable gap in a length-prefixed Profile 7 AU.
// The splitter can emit EL headers without a picture. Conversely, a timed
// non-picture packet need not carry either layer. Leave malformed framing,
// continuation slices without a start, and other ambiguities to the decoder.
static inline bool refit_missing_el(const uint8_t *p, size_t size, unsigned width) {
  if (!width || width > 4)
    return false;
  unsigned bl = 0;
  while (size) {
    if (size < width)
      return false;
    uint32_t n = 0;
    for (unsigned i = 0; i < width; i++)
      n = (n << 8) | *p++;
    size -= width;
    if (n < 2 || n > size || (p[0] & 0x81) || (p[1] & 0xf8) || !(p[1] & 7))
      return false;
    unsigned type = p[0] >> 1;
    if (type < 32) {
      if ((type > 9 && type < 16) || type > 21)
        return false;  // Reserved VCL type.
      if (n < 3 || (!bl && !(p[2] & 128)))
        return false;
      bl += (p[2] & 128) != 0;
    } else if (type == 63) {
      if (n < 4 || (p[2] & 0x81) || (p[3] & 0xf8) || !(p[3] & 7))
        return false;
      // Any EL VCL, even a damaged or duplicate slice, rules out absence.
      if ((p[2] >> 1) < 32)
        return false;
    }
    size -= n;
    p += n;
  }
  return bl == 1;
}

// For a decoder that already rejected a picture, look for a lost BL slot
// followed by two displaced closed restarts. Independent GOP lengths, decode
// reorder or one unshared IDR alone are insufficient. Never repair timestamps.
enum { REFIT_GOP_MAX = 32 };
struct refit_gap {
  int64_t pts[REFIT_GOP_MAX];
  int bl_poc[REFIT_GOP_MAX], el_poc[REFIT_GOP_MAX];
  int64_t span;
  unsigned count, period;
  bool expect_el, confirmed;
};

enum refit_anchor { REFIT_UNKNOWN, REFIT_TRAIL, REFIT_IDR };

// Only accept unambiguous single-slice TRAIL and IDR_N_LP pictures. Exclude
// leading pictures and CRA: their coded positions need not be display fences.
static inline enum refit_anchor refit_anchor_type(const uint8_t *p, size_t size) {
  if (size < 6 || (p[0] & 0x81) || p[1] != 1 || !(p[2] & 128))
    return REFIT_UNKNOWN;
  unsigned type = p[0] >> 1;
  if (type == 20)
    return REFIT_IDR;
  return type <= 1 ? REFIT_TRAIL : REFIT_UNKNOWN;
}

static inline bool refit_anchors(const uint8_t *p, size_t size, unsigned width,
                                  enum refit_anchor *bl, enum refit_anchor *el) {
  *bl = *el = REFIT_UNKNOWN;
  if (!width || width > 4)
    return false;
  while (size) {
    if (size < width)
      return false;
    uint32_t n = 0;
    for (unsigned i = 0; i < width; i++)
      n = (n << 8) | *p++;
    size -= width;
    if (n < 2 || n > size || (p[0] & 0x81) || p[1] != 1)
      return false;
    if ((p[0] >> 1) < 32) {
      if (*bl)
        return false;
      *bl = refit_anchor_type(p, n);
      if (!*bl)
        return false;
    } else if ((p[0] >> 1) == 63) {
      if (n < 4 || (p[2] & 0x81) || p[3] != 1)
        return false;
      if ((p[2] >> 1) < 32) {
        if (*el)
          return false;
        *el = refit_anchor_type(p + 2, n - 2);
        if (!*el)
          return false;
      }
    }
    p += n;
    size -= n;
  }
  return *bl && *el;
}

// The first closed group must have one interior gap on a regular BL grid.
// The second must cover every slot on the same grid. Check the complete
// presentation set, never the order the B pictures arrived in.
static inline bool refit_grid(const struct refit_gap *g, int64_t end, unsigned slots) {
  if (slots < 4 || slots > REFIT_GOP_MAX || end <= g->pts[0])
    return false;
  int64_t span = end - g->pts[0];
  if (span < 4 * (int64_t)slots || span > INT64_MAX / slots ||
      (g->period && (span < g->span - 1 || span > g->span + 1)))
    return false;
  uint64_t seen = 0;
  for (unsigned i = 0; i < g->count; i++) {
    if (g->pts[i] < g->pts[0] || g->pts[i] >= end ||
        g->bl_poc[i] < 0 || (unsigned)g->bl_poc[i] >= slots)
      return false;
    unsigned slot = (unsigned)g->bl_poc[i];
    int64_t delta = (g->pts[i] - g->pts[0]) * slots - slot * span;
    if (delta < -(int64_t)slots || delta > slots || (seen & (UINT64_C(1) << slot)))
      return false;
    seen |= UINT64_C(1) << slot;
  }
  return (seen & 1) && (seen & (UINT64_C(1) << (slots - 1)));
}

static inline void refit_observe_gap(struct refit_gap *g, enum refit_anchor bl,
                                    enum refit_anchor el, int64_t pts, int bp, int ep) {
  if (pts < 0 || !bl || !el || g->confirmed || bp < 0 || ep < 0 ||
      (bl == REFIT_IDR) != (bp == 0) || (el == REFIT_IDR) != (ep == 0)) {
    *g = (struct refit_gap){0};
    return;
  }
  if (bl == REFIT_IDR && el == REFIT_IDR) {
    *g = (struct refit_gap){.pts = {pts}, .count = 1};
    return;
  }
  if (!g->count)
    return;
  if (g->expect_el) {
    if (el != REFIT_IDR || bl != REFIT_TRAIL) {
      *g = (struct refit_gap){0};
      return;
    }
    // The delayed IDR closes the independent EL set. It must contain
    // every POC, including the BL hole, exactly once.
    uint64_t seen = 0;
    for (unsigned j = 0; j < g->period; j++) {
      unsigned poc = (unsigned)g->el_poc[j];
      if (poc >= g->period || (seen & (UINT64_C(1) << poc))) {
        *g = (struct refit_gap){0};
        return;
      }
      seen |= UINT64_C(1) << poc;
    }
    g->expect_el = false;
    if (g->count == 1 && g->period == 0) {
      g->confirmed = true;
      return;
    }
  } else if (bl == REFIT_IDR && el == REFIT_TRAIL) {
    unsigned slots = g->period ? g->period : g->count + 1;
    if ((g->period && g->count != slots) || !refit_grid(g, pts, slots)) {
      *g = (struct refit_gap){0};
      return;
    }
    int64_t span = pts - g->pts[0];
    if (!g->period) {
      g->el_poc[g->count] = ep;
      g->period = slots;
    } else {
      g->period = 0;
    }
    g->count = 1;
    g->span = span;
    g->expect_el = true;
    g->pts[0] = pts;
    g->bl_poc[0] = 0;
    return;
  } else if (el == REFIT_IDR || g->count == REFIT_GOP_MAX) {
    *g = (struct refit_gap){0};
    return;
  }
  g->pts[g->count] = pts;
  g->bl_poc[g->count] = bp;
  if (!g->period)
    g->el_poc[g->count] = ep;
  g->count++;
}

#endif

// SPDX-License-Identifier: Apache-2.0
#include "../refit_picture.h"
#include <assert.h>
#include <string.h>

static size_t append(uint8_t *p, unsigned width, const uint8_t *nal, size_t n) {
  memset(p, 0, width);
  p[width - 1] = (uint8_t)n;
  memcpy(p + width, nal, n);
  return width + n;
}

// A shared closed start, a missing interior BL picture (time 2), then
// two groups whose EL IDRs both trail BL by one AU. Include B reordering.
static void test_displaced_restarts(void) {
  const int ticks[] = {0, 4, 1, 3, 5, 8, 6, 7, 9, 10, 11};
  for (int fault = 0; fault < 12; fault++) {
    struct refit_gap g = {0};
    for (unsigned i = 0; i < sizeof ticks / sizeof ticks[0]; i++) {
      enum refit_anchor bl = i == 0 || i == 4 || i == 9 ? REFIT_IDR : REFIT_TRAIL;
      enum refit_anchor el = i == 0 || i == 5 || i == 10 ? REFIT_IDR : REFIT_TRAIL;
      int64_t pts = ticks[i] * 40;
      if (fault == 1) el = bl;                         // Common starts.
      if (fault == 2 && i == 5) el = REFIT_TRAIL;     // No delayed EL restart.
      if (fault == 3 && i == 8) bl = REFIT_UNKNOWN;   // Ambiguous coded input.
      if (fault == 4 && i == 4) pts = 40;             // Duplicate time.
      if (fault == 5 && i == 2) pts = -1;             // Unknown timing.
      if (fault == 6 && i == 9) pts += 50;           // Cadence change.
      if (fault == 7 && i == 10) el = REFIT_TRAIL;    // Only one shifted restart.
      if (fault == 8 && i == 0) bl = REFIT_TRAIL;     // No shared anchor.
      if (fault == 9 && i == 4) pts = 240;            // More than one slot lost.
      assert(!g.confirmed);
      const int enhancement[] = {0, 4, 2, 1, 3, 0, 3, 1, 2, 4, 0};
      int bp = ticks[i] % 5, ep = enhancement[i];
      if (fault == 10 && i >= 3) bp = 2; // Timing hole without a POC hole.
      if (fault == 11 && i == 2) ep = 1; // Duplicate in the other layer.
      refit_observe_gap(&g, bl, el, pts, bp, ep);
    }
    assert(g.confirmed == (fault == 0));
  }
}

// Closed groups of 24 at 24000/1001 on a millisecond clock. The two layers
// have a picture in every AU, even when one BL reference went missing.
static void test_reordered_clock(void) {
  const int order[] = {0, 8, 4, 2, 1, 3, 6, 5, 7, 16, 12, 10,
                       9, 11, 14, 13, 15, 23, 20, 18, 17, 19, 22, 21};
  for (unsigned dropped = 0; dropped <= 2; dropped++) {
    struct refit_gap g = {0};
    unsigned au = 0;
    for (unsigned i = 0; i <= 49; i++) {
      unsigned display = i / 24 * 24 + order[i % 24];
      if ((dropped && display == 6) || (dropped == 2 && display == 5))
        continue;
      int64_t pts = (display * 1001 + 12) / 24;
      refit_observe_gap(&g, i % 24 ? REFIT_TRAIL : REFIT_IDR,
                        au % 24 ? REFIT_TRAIL : REFIT_IDR, pts, display % 24, au % 24);
      if (!dropped && au == 48)
        break;
      au++;
    }
    assert(g.confirmed == (dropped == 1));
  }
}

int main(void) {
  test_reordered_clock();
  test_displaced_restarts();
  const uint8_t base_key[] = {40, 1, 0x80, 1, 2, 3};
  const uint8_t extra_key[] = {126, 1, 40, 1, 0x80, 1, 2, 3};
  const uint8_t aud[] = {70, 1, 0x10};
  const uint8_t bl[] = {2, 1, 0x80};
  const uint8_t el_pps[] = {126, 1, 68, 1, 0x80};
  const uint8_t el[] = {126, 1, 2, 1, 0x80};
  for (unsigned width = 1; width <= 4; width++) {
    const uint8_t base_trail[] = {2, 1, 0x80, 1, 2, 3};
    const uint8_t extra_trail[] = {126, 1, 2, 1, 0x80, 1, 2, 3};
    uint8_t au[64];
    enum refit_anchor b, e;
    size_t length = append(au, width, base_key, sizeof base_key);
    length += append(au + length, width, extra_trail, sizeof extra_trail);
    assert(refit_anchors(au, length, width, &b, &e) && b == REFIT_IDR && e == REFIT_TRAIL);
    assert(!refit_anchors(au, length - 1, width, &b, &e));
    length += append(au + length, width, extra_trail, sizeof extra_trail);
    assert(!refit_anchors(au, length, width, &b, &e));
    length = append(au, width, base_trail, sizeof base_trail);
    length += append(au + length, width, extra_key, sizeof extra_key);
    assert(refit_anchors(au, length, width, &b, &e) && b == REFIT_TRAIL && e == REFIT_IDR);
    au[length - 4] = 0;
    assert(!refit_anchors(au, length, width, &b, &e));
    size_t n = append(au, width, aud, sizeof aud);
    assert(!refit_missing_el(au, n, width));
    n += append(au + n, width, el_pps, sizeof el_pps);
    assert(!refit_missing_el(au, n, width));
    const uint8_t reserved[] = {20, 1, 0x80};
    size_t extra = append(au + n, width, reserved, sizeof reserved);
    assert(!refit_missing_el(au, n + extra, width));
    n += append(au + n, width, bl, sizeof bl);
    assert(refit_missing_el(au, n, width));
    assert(!refit_missing_el(au, n - 1, width));
    size_t duplicate = append(au + n, width, bl, sizeof bl);
    assert(!refit_missing_el(au, n + duplicate, width));
    n += append(au + n, width, el, sizeof el);
    assert(!refit_missing_el(au, n, width));
    n += append(au + n, width, el, sizeof el);
    assert(!refit_missing_el(au, n, width));
  }
  return 0;
}

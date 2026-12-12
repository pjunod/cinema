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

int main(void) {
  const uint8_t aud[] = {70, 1, 0x10};
  const uint8_t bl[] = {2, 1, 0x80};
  const uint8_t el_pps[] = {126, 1, 68, 1, 0x80};
  const uint8_t el[] = {126, 1, 2, 1, 0x80};
  for (unsigned width = 1; width <= 4; width++) {
    uint8_t au[64];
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

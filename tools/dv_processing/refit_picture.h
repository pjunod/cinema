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

#endif

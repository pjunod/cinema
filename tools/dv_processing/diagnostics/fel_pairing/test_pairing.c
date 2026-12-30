// SPDX-License-Identifier: Apache-2.0
#include "pairing.h"
#include "../../fel_reference_composer.h"
#include <assert.h>
#include <stdio.h>

enum { FIXTURE_COUNT = 4 };
static const struct pair_window window = {PAIR_FEL, 100, 250, true};
static const struct pair_time timeline[] = {{100, 40}, {140, 25}, {165, 60}, {225, 25}};
static const int bl_order[] = {0, 3, 1, 2};
static const int el_order[] = {0, 2, 3, 1};

// Payloads deliberately name the actual coded picture, independent of timing
// and pair_scan's result. Constant planes make each expected value exact.
struct sample {
  int poc;
  uint16_t level;
};
static const struct sample base[] = {{0, 256}, {1, 300}, {2, 400}, {3, 500}};
static const struct sample enhancement[] = {{0, 512}, {1, 513}, {2, 520}, {3, 511}};

struct fixture {
  struct pair_picture bl[FIXTURE_COUNT], el[FIXTURE_COUNT];
};

static struct fixture fixture_from_order(const int *el_poc) {
  struct fixture f;
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    int bp = bl_order[i], ep = el_poc[i];
    f.bl[i] = (struct pair_picture){.au = 80 + i, .witness = (uint64_t)(100 + bp),
        .poc = bp, .closed_idr = i == 0, .timing_origin = PAIR_CONTAINER,
        .time = timeline[bp]};
    f.el[i] = (struct pair_picture){.au = 80 + i, .witness = (uint64_t)(200 + ep),
        .poc = ep, .closed_idr = i == 0, .timing_origin = PAIR_CONTAINER,
        .time = timeline[bp]};
  }
  return f;
}

static enum pair_result scan(struct pair_receipt *receipt, const struct fixture *f) {
  return pair_scan(receipt, window, f->bl, FIXTURE_COUNT, f->el, FIXTURE_COUNT);
}

static void closed(const struct pair_runtime *rt) {
  const void *bl = base, *el = enhancement;
  assert(!pair_get(rt, 0, &bl, &el) && !bl && !el);
}

static void compose_reference(const struct sample *bl, const struct sample *el,
                              uint16_t result[24]) {
  uint16_t by[16], bu[4], bv[4], ey[4], eu[1], ev[1];
  int32_t sy[16], su[4], sv[4];
  for (size_t i = 0; i < 16; i++)
    by[i] = bl->level;
  for (size_t i = 0; i < 4; i++) {
    bu[i] = bv[i] = bl->level;
    ey[i] = el->level;
  }
  eu[0] = ev[0] = el->level;
  struct frc_picture b = {{{by, 4, 4, 4}, {bu, 2, 2, 2}, {bv, 2, 2, 2}}};
  struct frc_picture e = {{{ey, 2, 2, 2}, {eu, 1, 1, 1}, {ev, 1, 1, 1}}};
  struct frc_output out = {{result, result + 16, result + 20}, {4, 2, 2}, {sy, su, sv}};
  struct frc_params p = {.coefficient_log2_denom = 23, .bl_bit_depth = 10,
                         .el_bit_depth = 10, .hdr_bit_depth = 12};
  for (size_t c = 0; c < 3; c++) {
    p.map[c].num_pivots = 2;
    p.map[c].pivot_value[1] = 1023;
    p.map[c].piece[0].mapping_idc = FRC_MAPPING_POLYNOMIAL;
    p.map[c].piece[0].poly_order = 1;
    p.map[c].piece[0].poly_coef[1] = INT64_C(1) << 23;
    p.nlq[c].offset = 512;
    p.nlq[c].slope = 2048;
    p.nlq[c].threshold = 4096;
    p.nlq[c].hdr_in_max = 16384;
  }
  assert(frc_compose(&p, &b, &e, &out) == NULL);
}

static void render_verified(const struct fixture *f, const struct pair_receipt *receipt,
                            uint16_t result[FIXTURE_COUNT][24]) {
  struct pair_runtime rt = {0};
  struct pair_submission sent[PAIR_LAYERS][FIXTURE_COUNT];
  assert(pair_begin(&rt, receipt) == PAIR_OK);
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    assert(pair_submit(&rt, PAIR_BL, f->bl[i], &sent[PAIR_BL][i]) == PAIR_OK);
    assert(pair_same_time(sent[PAIR_BL][i].time, timeline[f->bl[i].poc]));
    assert(pair_submit(&rt, PAIR_EL, f->el[i], &sent[PAIR_EL][i]) == PAIR_OK);
    assert(pair_same_time(sent[PAIR_EL][i].time, timeline[f->el[i].poc]));
  }
  // Model decoders returning pictures in different orders and at different
  // rates. Only the coded provenance token carries identity through decode.
  const size_t arrival[PAIR_LAYERS][FIXTURE_COUNT] = {{0, 2, 3, 1}, {0, 3, 1, 2}};
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    const size_t bi = arrival[PAIR_BL][i], ei = arrival[PAIR_EL][i];
    struct pair_submission bs = sent[PAIR_BL][bi], es = sent[PAIR_EL][ei];
    assert(pair_receive(&rt, PAIR_BL, bs.token, bs.time, false, &base[f->bl[bi].poc]) == PAIR_OK);
    assert(pair_receive(&rt, PAIR_EL, es.token, es.time, false, &enhancement[f->el[ei].poc]) == PAIR_OK);
    closed(&rt);
  }
  assert(pair_finish(&rt, true) == PAIR_OK && rt.peak == 8);
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    const void *b, *e;
    assert(pair_get(&rt, i, &b, &e));
    assert(((const struct sample *)b)->poc == (int)i);
    assert(((const struct sample *)e)->poc == (int)i);
    compose_reference(b, e, result[i]);
  }
}

static void render(const struct fixture *f, uint16_t result[FIXTURE_COUNT][24]) {
  struct pair_receipt receipt;
  assert(scan(&receipt, f) == PAIR_OK);
  render_verified(f, &receipt, result);
}

static void test_late_epoch(void) {
  struct fixture f = fixture_from_order(el_order);
  struct pair_receipt reference, proof;
  const struct pair_picture next_bl = {
      .au = f.bl[FIXTURE_COUNT - 1].au + 1, .closed_idr = true,
      .timing_origin = PAIR_CONTAINER, .time = {window.end, 40}};
  assert(scan(&reference, &f) == PAIR_OK);
  uint16_t expected[FIXTURE_COUNT][24], actual[FIXTURE_COUNT][24];
  render_verified(&f, &reference, expected);

  // The last EL packet shares the next BL epoch's first AU. The scanner
  // supplies the complete closed group for each layer in its own order.
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    f.el[i].au++;
    f.el[i].time = i + 1 < FIXTURE_COUNT ? f.bl[i + 1].time
                                         : next_bl.time;
  }
  assert(scan(&proof, &f) == PAIR_ANCHOR);
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_OK);
  render_verified(&f, &proof, actual);
  assert(!memcmp(expected, actual, sizeof(actual)));

  // Reset POC and inherited timestamps survive a substitution from a
  // different epoch. A changed enhancement or RPU must invalidate the proof.
  f.el[2].witness++;
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_IDENTITY);
  struct pair_runtime rt = {0};
  assert(pair_begin(&rt, &proof) == PAIR_IDENTITY);
  closed(&rt);
  f.el[2].witness--;
  f.el[2].au++;
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_DISCONTINUITY);
  f.el[2].au--;
  f.el[1].time.duration++;
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_TIMING);
  f.el[1].time.duration--;
  f.el[FIXTURE_COUNT - 1].time.duration++;
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_TIMING);
  f.el[FIXTURE_COUNT - 1].time.duration--;
  assert(pair_recover_late_el(&proof, &reference, f.bl, f.el, FIXTURE_COUNT,
                              NULL) == PAIR_INCOMPLETE);
  assert(pair_recover_late_el(&proof, NULL, f.bl, f.el, FIXTURE_COUNT,
                              &next_bl) == PAIR_INCOMPLETE);
}

static void test_reorder_and_pixels(void) {
  const struct fixture aligned = fixture_from_order(bl_order);
  uint16_t expected[FIXTURE_COUNT][24], observed[FIXTURE_COUNT][24];
  const uint16_t values[] = {1024, 1203, 1608, 1998};
  // Applying the hand-computed NLQ/reconstruction vectors to flat pictures
  // gives residuals 0, +40, +128 (clamped), -40 in Q16 before rounding.
  for (size_t i = 0; i < FIXTURE_COUNT; i++)
    for (size_t j = 0; j < 24; j++)
      expected[i][j] = values[i];
  render(&aligned, observed);
  assert(!memcmp(expected, observed, sizeof(expected)));

  size_t permutations = 0;
  for (int a = 1; a < FIXTURE_COUNT; a++) {
    for (int b = 1; b < FIXTURE_COUNT; b++) {
      if (b == a)
        continue;
      const int order[] = {0, a, b, 6 - a - b};
      const struct fixture reordered = fixture_from_order(order);
      render(&reordered, observed);
      assert(!memcmp(expected, observed, sizeof(expected)));
      permutations++;
    }
  }
  assert(permutations == 6);

  // A pairing based solely on the equal container PTS at AU #81 would use
  // POC 2's residual for POC 3. The ordered PTS list stays identical.
  uint16_t wrong[24];
  compose_reference(&base[3], &enhancement[2], wrong);
  assert(wrong[0] == 2008 && wrong[0] != expected[3][0]);
  printf("oracle: 6 EL orders, 4 identities and 96 exact 12-bit samples per order\n");
}

// E-3050909F4E synthetic timing-only case in the census handoff.
static void test_census_control(void) {
  const struct pair_picture bl[] = {
      {80, 100, 0, true, PAIR_CONTAINER, {0, 40}},
      {81, 101, 1, false, PAIR_CONTAINER, {40, 30}},
      {82, 102, 2, false, PAIR_CONTAINER, {70, 50}},
  };
  const struct pair_picture el[] = {
      {80, 200, 0, true, PAIR_CONTAINER, {0, 40}},
      {81, 202, 2, false, PAIR_CONTAINER, {40, 30}},
      {82, 201, 1, false, PAIR_CONTAINER, {70, 50}},
  };
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  struct pair_submission sent;
  const struct pair_window w = {PAIR_FEL, 0, 120, true};
  assert(pair_scan(&proof, w, bl, 3, el, 3) == PAIR_OK);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  for (size_t i = 0; i < 3; i++) {
    assert(pair_submit(&rt, PAIR_EL, el[i], &sent) == PAIR_OK);
    assert(pair_same_time(sent.time, bl[el[i].poc].time));
  }
}

static void test_scan_refusals(void) {
  const struct fixture valid = fixture_from_order(el_order);
  struct fixture f = valid;
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  assert(pair_scan(&proof, window, f.bl, 4, f.el, 3) == PAIR_INCOMPLETE);
  assert(pair_scan(&proof, window, f.bl, 3, f.el, 4) == PAIR_INCOMPLETE);
  assert(pair_scan(&proof, window, f.bl, 3, f.el, 3) == PAIR_IDENTITY);

  f.el[1].poc = f.el[2].poc;
  assert(scan(&proof, &f) == PAIR_DUPLICATE);
  f = valid;
  f.bl[1].poc = f.bl[2].poc;
  assert(scan(&proof, &f) == PAIR_DUPLICATE);
  f = valid;
  f.el[1].poc = 4;  // Same count, unique POCs and identical timestamp slots.
  assert(scan(&proof, &f) == PAIR_IDENTITY);
  assert(pair_begin(&rt, &proof) == PAIR_IDENTITY);
  closed(&rt);

  f = valid;
  f.el[1].timing_origin = PAIR_SYNTHESIZED;
  assert(scan(&proof, &f) == PAIR_TIMING);
  f.el[1].timing_origin = PAIR_INVALID;
  assert(scan(&proof, &f) == PAIR_TIMING);
  f = valid;
  f.el[2].time.duration++;  // PTS unchanged: duration-only mismatch in input.
  assert(scan(&proof, &f) == PAIR_TIMING);
  f = valid;
  f.bl[0].time = f.el[0].time = (struct pair_time){INT64_MAX - 2, 3};
  assert(scan(&proof, &f) == PAIR_TIMING);
  f = valid;
  f.bl[0].time.duration = f.el[0].time.duration = 0;
  assert(scan(&proof, &f) == PAIR_TIMING);
  f = valid;
  f.bl[3].time.pts = f.el[3].time.pts = f.bl[2].time.pts;
  assert(scan(&proof, &f) == PAIR_DUPLICATE);

  f = valid;
  f.bl[2].time.pts = f.el[2].time.pts = 141;
  assert(scan(&proof, &f) == PAIR_DISCONTINUITY);
  f.bl[2].time.pts = f.el[2].time.pts = 139;
  assert(scan(&proof, &f) == PAIR_DISCONTINUITY);
  f = valid;
  f.bl[2].closed_idr = f.el[2].closed_idr = true;
  assert(scan(&proof, &f) == PAIR_DISCONTINUITY);
  f = valid;
  f.el[0].au++;
  assert(scan(&proof, &f) == PAIR_ANCHOR);
  f = valid;
  f.el[1].au++;
  assert(scan(&proof, &f) == PAIR_IDENTITY);

  struct pair_window unproved = window;
  unproved.complete = false;
  assert(pair_scan(&proof, unproved, valid.bl, 4, valid.el, 4) == PAIR_INCOMPLETE);
  unproved = window;
  unproved.end++;
  assert(pair_scan(&proof, unproved, valid.bl, 4, valid.el, 4) == PAIR_INCOMPLETE);
  assert(pair_scan(&proof, window, valid.bl + 1, 3, valid.el + 1, 3) == PAIR_ANCHOR);
}

static void test_decode_refusals_and_restart(void) {
  struct fixture f = fixture_from_order(el_order);
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  struct pair_submission bl, el;
  assert(scan(&proof, &f) == PAIR_OK);

  const struct pair_picture bad_time = {.au = f.el[0].au, .witness = f.el[0].witness,
      .poc = 0, .closed_idr = true, .timing_origin = PAIR_SYNTHESIZED, .time = timeline[0]};
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_BL, f.bl[0], &bl) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_BL, bl.token, bl.time, false, &base[0]) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, bad_time, &el) == PAIR_TIMING);
  assert(!el.token.generation && !rt.retained);
  // Even supplying the exact timestamp the decoder could invent is useless.
  assert(pair_receive(&rt, PAIR_EL, el.token, timeline[0], false, &enhancement[0]) == PAIR_TIMING);
  assert(pair_begin(&rt, &proof) == PAIR_TIMING);
  assert(pair_finish(&rt, true) == PAIR_TIMING);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_BL, f.bl[0], &bl) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  const struct pair_token stale = el.token;
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, true, &enhancement[0]) == PAIR_DECODE);
  closed(&rt);
  // Reset the decoders and move to a distinct shared IDR at a later source
  // offset. This fixture deliberately reuses POCs and timestamps across seek.
  pair_flush(&rt);
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    f.bl[i].au += FIXTURE_COUNT;
    f.el[i].au += FIXTURE_COUNT;
  }
  assert(scan(&proof, &f) == PAIR_OK);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  assert(el.token.generation != stale.generation);
  assert(pair_receive(&rt, PAIR_EL, stale, el.time, false, &enhancement[0]) == PAIR_DECODE);
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[0]) == PAIR_DECODE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_BL, f.bl[0], &bl) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_BL, bl.token, bl.time, false, &base[0]) == PAIR_OK);
  assert(pair_refuse(&rt, PAIR_DISCONTINUITY) == PAIR_DISCONTINUITY);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_DISCONTINUITY);
  assert(pair_finish(&rt, true) == PAIR_DISCONTINUITY);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    assert(pair_submit(&rt, PAIR_BL, f.bl[i], &bl) == PAIR_OK);
    assert(pair_submit(&rt, PAIR_EL, f.el[i], &el) == PAIR_OK);
    assert(pair_receive(&rt, PAIR_BL, bl.token, bl.time, false, &base[f.bl[i].poc]) == PAIR_OK);
    assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[f.el[i].poc]) == PAIR_OK);
  }
  assert(pair_finish(&rt, true) == PAIR_OK);
  const void *b, *e;
  assert(pair_get(&rt, 3, &b, &e) && b == &base[3] && e == &enhancement[3]);
  pair_flush(&rt);
  closed(&rt);
}

static void test_runtime_mismatches(void) {
  const struct fixture f = fixture_from_order(el_order);
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  struct pair_submission bl, el;
  assert(scan(&proof, &f) == PAIR_OK);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  struct pair_picture swapped = f.el[0];
  swapped.witness = f.el[1].witness;
  assert(pair_submit(&rt, PAIR_EL, swapped, &el) == PAIR_IDENTITY);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_EL, (struct pair_token){0}, el.time, false, &enhancement[0]) == PAIR_DECODE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_BL, f.bl[0], &bl) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_EL, bl.token, el.time, false, &enhancement[0]) == PAIR_DECODE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, NULL) == PAIR_DECODE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  el.time.duration++;
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[0]) == PAIR_TIMING);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_submit(&rt, PAIR_EL, f.el[0], &el) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[0]) == PAIR_OK);
  assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[0]) == PAIR_DUPLICATE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  for (size_t i = 0; i < FIXTURE_COUNT; i++) {
    assert(pair_submit(&rt, PAIR_BL, f.bl[i], &bl) == PAIR_OK);
    assert(pair_submit(&rt, PAIR_EL, f.el[i], &el) == PAIR_OK);
    assert(pair_receive(&rt, PAIR_BL, bl.token, bl.time, false, &base[f.bl[i].poc]) == PAIR_OK);
    if (i + 1 < FIXTURE_COUNT)
      assert(pair_receive(&rt, PAIR_EL, el.token, el.time, false, &enhancement[f.el[i].poc]) == PAIR_OK);
  }
  assert(pair_finish(&rt, true) == PAIR_INCOMPLETE);
  closed(&rt);

  pair_flush(&rt);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  assert(pair_finish(&rt, false) == PAIR_INCOMPLETE);
  closed(&rt);
}

static void test_mel(void) {
  struct pair_window mel = window;
  mel.kind = PAIR_MEL;
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  assert(pair_scan(&proof, mel, NULL, 0, NULL, 0) == PAIR_SKIP_MEL);
  assert(pair_begin(&rt, &proof) == PAIR_SKIP_MEL);
  struct pair_submission blocked;
  assert(pair_submit(&rt, PAIR_EL, (struct pair_picture){0}, &blocked) == PAIR_SKIP_MEL);
  assert(!blocked.token.generation);
  assert(rt.submitted[PAIR_EL] == 0 && rt.peak == 0);
  closed(&rt);
  mel.kind = PAIR_UNKNOWN;
  assert(pair_scan(&proof, mel, NULL, 0, NULL, 0) == PAIR_KIND);
}

static void test_bound(void) {
  struct pair_picture pictures[PAIR_LIMIT + 1];
  struct pair_window full = {PAIR_FEL, 0, PAIR_LIMIT * 40, true};
  struct pair_receipt proof;
  struct pair_runtime rt = {0};
  struct pair_submission submission;
  for (size_t i = 0; i <= PAIR_LIMIT; i++) {
    pictures[i] = (struct pair_picture){.au = i, .witness = i + 1,
        .poc = (int32_t)i, .closed_idr = i == 0, .timing_origin = PAIR_CONTAINER,
        .time = {(int64_t)i * 40, 40}};
  }
  assert(pair_scan(&proof, full, pictures, PAIR_LIMIT + 1, pictures, PAIR_LIMIT + 1) == PAIR_BOUND);
  assert(pair_scan(&proof, full, pictures, PAIR_LIMIT, pictures, PAIR_LIMIT) == PAIR_OK);
  assert(pair_begin(&rt, &proof) == PAIR_OK);
  for (enum pair_layer layer = PAIR_BL; layer < PAIR_LAYERS; layer++) {
    for (size_t i = 0; i < PAIR_LIMIT; i++) {
      assert(pair_submit(&rt, layer, pictures[i], &submission) == PAIR_OK);
      assert(pair_receive(&rt, layer, submission.token, submission.time, false, &pictures[i]) == PAIR_OK);
      closed(&rt);
    }
  }
  assert(rt.peak == 2 * PAIR_LIMIT);
  assert(pair_finish(&rt, true) == PAIR_OK);
  const void *b, *e;
  assert(pair_get(&rt, PAIR_LIMIT - 1, &b, &e) && b == e);
  assert(!pair_get(&rt, PAIR_LIMIT, &b, &e));
  printf("buffer: fixture 8 handles/150 ticks; bound %zu handles/%lld ticks at 40 ticks per picture; "
         "receipt %zu bytes, runtime %zu bytes (excludes surfaces and decoder DPB)\n",
         rt.peak, (long long)full.end, sizeof(proof), sizeof(rt));
}

int main(void) {
  test_reorder_and_pixels();
  test_late_epoch();
  test_census_control();
  test_scan_refusals();
  test_decode_refusals_and_restart();
  test_runtime_mismatches();
  test_mel();
  test_bound();
  puts("FEL pairing prototype: OK");
  return 0;
}

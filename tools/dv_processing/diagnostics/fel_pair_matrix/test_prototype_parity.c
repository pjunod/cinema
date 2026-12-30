// SPDX-License-Identifier: Apache-2.0
// Drives Cinema's bounded pairing prototype (../fel_pairing/pairing.h, from
// pull request #2455) over the matrix scenarios and compares it, scenario by
// scenario, with the `identity` method of policies.h. It builds only where
// that header exists. See README.md.
#include "policies.h"
#include "scenarios.h"
#include "../fel_pairing/pairing.h"
#include <stdio.h>
#include <string.h>

static const char *const result_name[] = {
    [PAIR_OK] = "ok",
    [PAIR_SKIP_MEL] = "skip_mel",
    [PAIR_KIND] = "kind",
    [PAIR_BOUND] = "bound",
    [PAIR_INCOMPLETE] = "incomplete",
    [PAIR_ANCHOR] = "anchor",
    [PAIR_IDENTITY] = "identity",
    [PAIR_DUPLICATE] = "duplicate",
    [PAIR_TIMING] = "timing",
    [PAIR_DISCONTINUITY] = "discontinuity",
    [PAIR_DECODE] = "decode",
    [PAIR_STATE] = "state",
};

struct outcome {
  enum pair_result result;
  unsigned exact, wrong;
  unsigned abandoned;  // AUs of windows a seek left before they could commit.
  size_t peak;         // Most frames one window retained.
};

// The prototype admits one complete window per decode session: it starts at
// an IDR both layers share, and nothing is paired until both decoders have
// drained. Run AUs [first, last) that way.
static enum pair_result run_window(const struct fpm_scenario *scenario, size_t first,
                                   size_t last, struct outcome *out) {
  static struct pair_receipt receipt;
  struct pair_picture coded[FPM_LAYERS][FPM_MAX_AUS];
  size_t counts[FPM_LAYERS] = {0, 0};
  struct fpm_parser parser[FPM_LAYERS] = {{.fresh = true}, {.fresh = true}};
  struct pair_window window = {PAIR_FEL, INT64_MAX, 0, true};
  for (size_t i = first; i < last; i++) {
    const struct fpm_coded *au = &scenario->au[i];
    const char type[FPM_LAYERS] = {au->bl_type, au->el_type};
    const int display[FPM_LAYERS] = {au->bl, au->el};
    struct fpm_time time = fpm_time_of(au->bl);
    if (time.pts < window.start)
      window.start = time.pts;
    if (time.pts + time.duration > window.end)
      window.end = time.pts + time.duration;
    for (int layer = 0; layer < FPM_LAYERS; layer++) {
      bool timed = !(au->flags & FPM_NO_TIME) &&
                   !(layer == FPM_EL && (au->flags & FPM_EL_NO_TIME));
      struct fpm_coded_view view =
          fpm_parse(&parser[layer], type[layer], display[layer], time);
      if (!view.present)
        continue;
      coded[layer][counts[layer]++] = (struct pair_picture){
          .au = i,
          .witness = (uint64_t)(1 + layer * 1000 + display[layer]),
          .poc = view.poc_known ? view.poc : -1,
          .closed_idr = type[layer] == 'I',
          .timing_origin = timed ? PAIR_CONTAINER : PAIR_INVALID,
          .time = {time.pts, time.duration}};
    }
  }
  enum pair_result result = pair_scan(&receipt, window, coded[FPM_BL], counts[FPM_BL],
                                      coded[FPM_EL], counts[FPM_EL]);
  struct pair_runtime runtime = {0};
  if (result != PAIR_OK || (result = pair_begin(&runtime, &receipt)) != PAIR_OK)
    return result;

  struct fpm_decoder decoder[FPM_LAYERS] = {
      {.reorder = scenario->reorder[FPM_BL], .fresh = true},
      {.reorder = scenario->reorder[FPM_EL], .fresh = true}};
  struct pair_submission sent[FPM_LAYERS][FPM_MAX_AUS];
  struct fpm_frame kept[FPM_LAYERS * FPM_MAX_AUS], decoded[FPM_MAX_AUS];
  size_t ordinal[FPM_LAYERS] = {0, 0}, kept_count = 0;
  for (size_t i = first; i <= last; i++) {  // The last turn drains.
    for (int layer = 0; layer < FPM_LAYERS; layer++) {
      size_t count = 0;
      if (i == last) {
        count = fpm_drain(&decoder[layer], decoded);
      } else {
        const struct fpm_coded *au = &scenario->au[i];
        char type = layer == FPM_BL ? au->bl_type : au->el_type;
        if (type == '-')
          continue;
        size_t k = ordinal[layer]++;
        result = pair_submit(&runtime, (enum pair_layer)layer, coded[layer][k],
                             &sent[layer][k]);
        if (result != PAIR_OK)
          return result;
        bool el = layer == FPM_EL;
        struct fpm_frame frame = {
            .layer = layer,
            .token = el && (au->flags & FPM_EL_NO_TOKEN) ? 0 : k + 1,
            .truth = layer == FPM_BL ? au->bl : au->el};
        count = fpm_decode(&decoder[layer], type, el && (au->flags & FPM_EL_LOST),
                           frame, decoded);
      }
      for (size_t j = 0; j < count; j++) {
        // The decoder returns the token and the time written at submit, or
        // nothing where the scenario says it loses the token.
        struct pair_submission carried = {0};
        if (decoded[j].token)
          carried = sent[layer][decoded[j].token - 1];
        kept[kept_count] = decoded[j];
        result = pair_receive(&runtime, (enum pair_layer)layer, carried.token,
                              carried.time, false, &kept[kept_count++]);
        // A refusal discards pairs, but the window still retained frames.
        if (runtime.peak > out->peak)
          out->peak = runtime.peak;
        if (result != PAIR_OK)
          return result;
      }
    }
  }
  if ((result = pair_finish(&runtime, true)) != PAIR_OK)
    return result;
  for (size_t rank = 0; rank < receipt.count; rank++) {
    const void *bl, *el;
    if (!pair_get(&runtime, rank, &bl, &el))
      return PAIR_STATE;
    if (((const struct fpm_frame *)bl)->truth == ((const struct fpm_frame *)el)->truth)
      out->exact++;
    else
      out->wrong++;
  }
  return PAIR_OK;
}

// Windows end at the next IDR both layers share, at a seek or at the end. A
// refusal ends the run, as the helper's exit does. A seek abandons the window
// it interrupts: the prototype has paired nothing of it yet.
static struct outcome run_prototype(const struct fpm_scenario *scenario) {
  struct outcome out = {.result = PAIR_OK};
  size_t count = fpm_count(scenario), first = 0;
  for (size_t i = 1; i <= count; i++) {
    const struct fpm_coded *au = &scenario->au[i];
    bool seek = i < count && (au->flags & FPM_SEEK);
    if (i < count && !seek && !(au->bl_type == 'I' && au->el_type == 'I'))
      continue;
    if (seek)
      out.abandoned += (unsigned)(i - first);
    else if (out.result == PAIR_OK)
      out.result = run_window(scenario, first, i, &out);
    first = i;
  }
  return out;
}

struct expected {
  enum pair_result result;
  unsigned exact, abandoned;
  size_t peak;
  // How the outcome compares with `identity` on the same scenario.
  const char *agreement;
};

#define SAME "same pairs"
#define BOTH_REFUSE "both refuse"
#define ONLY_PROTOTYPE "only the prototype pairs"
#define ONLY_IDENTITY "only identity pairs"
#define IDENTITY_MORE "identity pairs more"

static const struct expected expected[] = {
    {PAIR_OK, 12, 0, 14, SAME},              // aligned_closed_gops
    {PAIR_OK, 4, 0, 8, SAME},                // el_decode_order_differs
    {PAIR_OK, 3, 0, 6, SAME},                // census_timing_permutation
    {PAIR_OK, 12, 0, 24, SAME},              // el_output_late
    // A whole window has no reorder bound: 20 pictures fit its limit of 33.
    {PAIR_OK, 20, 0, 40, ONLY_PROTOTYPE},    // el_output_beyond_window
    {PAIR_TIMING, 0, 0, 0, BOTH_REFUSE},     // au_without_time
    // The prototype needs the EL packet to carry its AU's original tuple.
    {PAIR_TIMING, 0, 0, 0, ONLY_IDENTITY},   // el_without_time
    {PAIR_TIMING, 0, 0, 0, BOTH_REFUSE},     // el_without_time_one_lost
    {PAIR_DISCONTINUITY, 0, 0, 0, BOTH_REFUSE},  // el_extra_random_access
    {PAIR_DISCONTINUITY, 0, 0, 0, BOTH_REFUSE},  // el_random_access_in_reordered_au
    {PAIR_ANCHOR, 0, 0, 0, BOTH_REFUSE},     // start_at_base_only_random_access
    // The prototype starts only at a closed IDR, so not at a shared CRA.
    {PAIR_ANCHOR, 0, 0, 0, ONLY_IDENTITY},   // open_gop_start_shared
    {PAIR_ANCHOR, 0, 0, 0, BOTH_REFUSE},     // leading_pictures_base_only_skips
    {PAIR_OK, 6, 0, 12, SAME},               // open_gop_mid_stream
    // The five AUs before the seek never commit; identity had output three.
    {PAIR_OK, 5, 5, 10, IDENTITY_MORE},      // seek_el_returns_old_frames
    {PAIR_TIMING, 0, 5, 0, ONLY_IDENTITY},   // seek_el_returns_old_frames_without_time
    {PAIR_OK, 4, 0, 8, SAME},                // drain_reordered_tail
    {PAIR_INCOMPLETE, 0, 0, 0, BOTH_REFUSE}, // final_au_without_el
    // Drain refuses after five BL and four EL frames were retained.
    {PAIR_INCOMPLETE, 0, 0, 9, BOTH_REFUSE}, // el_decoder_loses_last_picture
    {PAIR_INCOMPLETE, 0, 0, 0, BOTH_REFUSE}, // au_without_el
    // Receive refuses the third EL after two complete pairs and a third BL.
    {PAIR_DECODE, 0, 0, 5, BOTH_REFUSE},     // el_token_lost
};
_Static_assert(sizeof(expected) / sizeof(expected[0]) == FPM_SCENARIOS,
               "one expected row per scenario");

int main(void) {
  static struct identity_state identity;
  int failures = 0;
  for (size_t s = 0; s < FPM_SCENARIOS; s++) {
    const struct fpm_scenario *scenario = &fpm_scenarios[s];
    struct outcome prototype = run_prototype(scenario);
    struct fpm_result candidate = fpm_run(scenario, &identity_policy, &identity);
    // A refusal discards what was paired before it.
    unsigned prototype_pairs = prototype.result == PAIR_OK ? prototype.exact : 0;
    unsigned identity_pairs = candidate.refusal == FPM_NOT_REFUSED ? candidate.exact : 0;
    const char *agreement =
        !prototype_pairs && !identity_pairs ? BOTH_REFUSE
        : !identity_pairs                   ? ONLY_PROTOTYPE
        : !prototype_pairs                  ? ONLY_IDENTITY
        : prototype_pairs == identity_pairs ? SAME
        : identity_pairs > prototype_pairs  ? IDENTITY_MORE
                                            : "the prototype pairs more";
    printf("{\"kind\":\"prototype_parity\",\"scenario\":\"%s\",\"prototype\":\"%s\","
           "\"prototype_exact_pairs\":%u,\"prototype_wrong_pairs\":%u,"
           "\"prototype_abandoned_aus\":%u,\"prototype_peak_live_frames\":%zu,"
           "\"identity_exact_pairs\":%u,\"identity_reason\":\"%s\","
           "\"agreement\":\"%s\"}\n",
           scenario->name, result_name[prototype.result], prototype_pairs,
           prototype.wrong, prototype.abandoned, prototype.peak, identity_pairs,
           candidate.reason ? candidate.reason : "", agreement);
    const struct expected *e = &expected[s];
    if (prototype.result != e->result || prototype_pairs != e->exact ||
        prototype.wrong || prototype.abandoned != e->abandoned ||
        prototype.peak != e->peak || strcmp(agreement, e->agreement)) {
      fprintf(stderr,
              "%s: prototype %s with %u exact, %u wrong, %u abandoned, peak %zu "
              "(%s); expected %s with %u exact, 0 wrong, %u abandoned, peak %zu (%s)\n",
              scenario->name, result_name[prototype.result], prototype_pairs,
              prototype.wrong, prototype.abandoned, prototype.peak, agreement,
              result_name[e->result], e->exact, e->abandoned, e->peak, e->agreement);
      failures++;
    }
  }
  return failures ? 1 : 0;
}

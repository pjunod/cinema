// SPDX-License-Identifier: Apache-2.0
// Runs every pairing method over every scenario, checks each outcome against
// the table below and prints one JSON line per run. See README.md.
#include "policies.h"
#include "scenarios.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct expected {
  unsigned exact, wrong, base_only;
  enum fpm_refusal refusal;
  const char *reason;
  int first_exact_au;
  unsigned peak_live;
};

enum { STRICT, IDENTITY, IDENTITY_DEGRADE, RECOVERY, LENIENT, POLICIES };
#define OK(exact, wrong, base_only, first, peak)                               \
  {exact, wrong, base_only, FPM_NOT_REFUSED, NULL, first, peak}
#define PAIRING(exact, reason, first, peak)                                    \
  {exact, 0, 0, FPM_REFUSED_PAIRING, reason, first, peak}
#define OTHER(exact, reason, first, peak)                                      \
  {exact, 0, 0, FPM_REFUSED_OTHER, reason, first, peak}

// One row per scenario, in the order above: strict, identity,
// identity_degrade, described_recovery, lenient_control. `exact` in a refused
// run counts the pairs made before the refusal; the refusal discards them.
static const struct expected expected[][POLICIES] = {
    // aligned_closed_gops
    {OK(12, 0, 0, 3, 3), OK(12, 0, 0, 3, 3), OK(12, 0, 0, 3, 3), OK(12, 0, 0, 3, 3),
     OK(12, 0, 0, 3, 3)},
    // el_decode_order_differs: the second base picture meets the enhancement
    // picture that inherited the third slot's timestamps.
    {PAIRING(1, STRICT_MISMATCH, 3, 2), OK(4, 0, 0, 3, 3), OK(4, 0, 0, 3, 3),
     OK(4, 0, 0, 3, 3), OK(1, 1, 2, 3, 6)},
    // census_timing_permutation: fails first at picture 1, as the census says.
    {PAIRING(1, STRICT_MISMATCH, 2, 2), OK(3, 0, 0, 2, 2), OK(3, 0, 0, 2, 2),
     OK(3, 0, 0, 2, 2), OK(1, 1, 1, 2, 4)},
    // el_output_late: three timeouts in a row make described_recovery drop the
    // enhancement layer until a random-access picture that never comes.
    {OK(12, 0, 0, 7, 8), OK(12, 0, 0, 7, 8), OK(6, 0, 6, 12, 7), OK(0, 0, 12, -1, 7),
     OK(12, 0, 0, 7, 8)},
    // el_output_beyond_window
    {PAIRING(0, STRICT_CAPACITY, -1, 16), PAIRING(0, STRICT_CAPACITY, -1, 16),
     OK(6, 0, 14, 20, 7), OK(0, 0, 20, -1, 7), OK(7, 0, 13, 20, 15)},
    // au_without_time
    {OTHER(3, STRICT_AU_TIME, 1, 2), OTHER(3, IDENTITY_NO_BASE_TIME, 1, 2),
     OTHER(3, IDENTITY_NO_BASE_TIME, 1, 2), OTHER(3, IDENTITY_NO_BASE_TIME, 1, 2),
     OK(6, 0, 0, 1, 2)},
    // el_without_time
    {OTHER(0, STRICT_SPLIT_TIME, -1, 0), OK(6, 0, 0, 1, 2), OK(6, 0, 0, 1, 2),
     OK(6, 0, 0, 1, 2), OK(6, 0, 0, 1, 2)},
    // el_without_time_one_lost: the control pairs three shifted pictures.
    {OTHER(0, STRICT_SPLIT_TIME, -1, 0), PAIRING(2, IDENTITY_NO_PARTNER, 1, 3),
     OK(5, 0, 1, 1, 3), OK(5, 0, 1, 1, 3), OK(2, 3, 1, 1, 3)},
    // el_extra_random_access: timestamps prove what picture order cannot.
    {OK(8, 0, 0, 1, 2), PAIRING(4, IDENTITY_NO_ANCHOR, 1, 2), OK(4, 0, 4, 1, 5),
     OK(8, 0, 0, 1, 2), OK(8, 0, 0, 1, 2)},
    // el_random_access_in_reordered_au: rank placement takes the enhancement
    // layer's new start for the base picture of its AU, which is another picture.
    {PAIRING(1, STRICT_MISMATCH, 2, 2), PAIRING(2, IDENTITY_NO_ANCHOR, 2, 2),
     OK(2, 0, 5, 2, 4), OK(3, 3, 1, 2, 2), OK(1, 4, 2, 2, 7)},
    // start_at_base_only_random_access: the helper's enhancement decoder
    // rejects the first packet it is given. That is not a pairing refusal.
    {OTHER(0, FPM_DECODER_REFUSED, -1, 1), PAIRING(0, IDENTITY_NO_ANCHOR, -1, 5),
     OK(4, 0, 8, 9, 7), OK(9, 0, 3, 4, 5), OK(9, 0, 3, 10, 14)},
    // open_gop_start_shared
    {OK(4, 0, 0, 5, 3), OK(4, 0, 0, 5, 3), OK(4, 0, 0, 5, 3), OK(4, 0, 0, 5, 3),
     OK(4, 0, 0, 5, 3)},
    // leading_pictures_base_only_skips
    {PAIRING(0, STRICT_MISMATCH, -1, 3), PAIRING(0, IDENTITY_NO_PARTNER, -1, 3),
     OK(4, 0, 0, 5, 3), OK(4, 0, 0, 5, 3), OK(4, 0, 0, 5, 4)},
    // open_gop_mid_stream
    {OK(6, 0, 0, 3, 3), OK(6, 0, 0, 3, 3), OK(6, 0, 0, 3, 3), OK(6, 0, 0, 3, 3),
     OK(6, 0, 0, 3, 3)},
    // seek_el_returns_old_frames
    {PAIRING(3, STRICT_MISMATCH, -1, 3), OK(8, 0, 0, 3, 3), OK(8, 0, 0, 3, 3),
     OK(8, 0, 0, 3, 3), OK(8, 0, 0, 3, 4)},
    // seek_el_returns_old_frames_without_time: the control composes all five
    // pictures after the seek from the wrong enhancement picture.
    {OTHER(0, STRICT_SPLIT_TIME, -1, 0), OK(8, 0, 0, 3, 3), OK(8, 0, 0, 3, 3),
     OK(8, 0, 0, 3, 3), OK(3, 5, 0, -1, 3)},
    // drain_reordered_tail
    {OK(4, 0, 0, 3, 3), OK(4, 0, 0, 3, 3), OK(4, 0, 0, 3, 3), OK(4, 0, 0, 3, 3),
     OK(4, 0, 0, 3, 3)},
    // final_au_without_el
    {PAIRING(4, STRICT_AU_EL, 1, 2), PAIRING(4, STRICT_AU_EL, 1, 2),
     OK(4, 0, 1, 1, 2), OK(4, 0, 1, 1, 2), OK(4, 0, 1, 1, 2)},
    // el_decoder_loses_last_picture
    {OTHER(4, STRICT_COVERAGE, 1, 2), PAIRING(4, IDENTITY_NO_PARTNER, 1, 2),
     OK(4, 0, 1, 1, 2), OK(4, 0, 1, 1, 2), OK(4, 0, 1, 1, 2)},
    // au_without_el
    {PAIRING(2, STRICT_AU_EL, 1, 2), PAIRING(2, STRICT_AU_EL, 1, 2),
     OK(5, 0, 1, 1, 3), OK(5, 0, 1, 1, 3), OK(5, 0, 1, 1, 7)},
    // el_token_lost
    {OK(4, 0, 0, 1, 2), PAIRING(2, IDENTITY_NO_TOKEN, 1, 2), OK(3, 0, 1, 1, 3),
     OK(3, 0, 1, 1, 3), OK(4, 0, 0, 1, 2)},
};

_Static_assert(sizeof(expected) / sizeof(expected[0]) == FPM_SCENARIOS,
               "one expected row per scenario");

static int failures;

static void check(bool ok, const char *scenario, const char *policy,
                  const char *what, long observed, long wanted) {
  if (ok)
    return;
  fprintf(stderr, "%s / %s: %s is %ld, expected %ld\n", scenario, policy, what,
          observed, wanted);
  failures++;
}

static const char *refusal_name(enum fpm_refusal refusal) {
  return refusal == FPM_REFUSED_PAIRING ? "pairing"
         : refusal == FPM_REFUSED_OTHER ? "other"
                                        : "none";
}

static void print_reasons(const char *kind, const char *const *reasons, size_t count) {
  for (size_t i = 0; i < count; i++)
    printf("{\"kind\":\"strict_reason\",\"refusal\":\"%s\",\"reason\":\"%s\"}\n", kind,
           reasons[i]);
}

int main(void) {
  static struct strict_state strict;
  static struct identity_state identity, degrade = {.degrade = true};
  static struct recovery_state recovery;
  static struct lenient_state lenient;
  const struct {
    const struct fpm_policy *policy;
    void *state;
  } runs[POLICIES] = {{&strict_policy, &strict},
                      {&identity_policy, &identity},
                      {&identity_degrade_policy, &degrade},
                      {&recovery_policy, &recovery},
                      {&lenient_policy, &lenient}};
  print_reasons("pairing", strict_pairing_reasons,
                sizeof(strict_pairing_reasons) / sizeof(char *));
  print_reasons("other", strict_other_reasons,
                sizeof(strict_other_reasons) / sizeof(char *));
  unsigned control_wrong = 0;
  for (size_t s = 0; s < FPM_SCENARIOS; s++) {
    for (int p = 0; p < POLICIES; p++) {
      const char *scenario = fpm_scenarios[s].name, *policy = runs[p].policy->name;
      struct fpm_result r = fpm_run(&fpm_scenarios[s], runs[p].policy, runs[p].state);
      const struct expected *e = &expected[s][p];
      printf("{\"kind\":\"run\",\"scenario\":\"%s\",\"covers\":\"%s\",\"policy\":\"%s\","
             "\"aus\":%zu,\"exact_pairs\":%u,\"wrong_pairs\":%u,\"base_only\":%u,"
             "\"dropped_el\":%u,\"stale_dropped\":%u,\"refusal\":\"%s\","
             "\"reason\":\"%s\",\"first_exact_pair_au\":%d,\"peak_live_frames\":%u}\n",
             scenario, fpm_scenarios[s].covers, policy, fpm_count(&fpm_scenarios[s]),
             r.exact, r.wrong, r.base_only, r.dropped_el, r.stale_dropped,
             refusal_name(r.refusal), r.reason ? r.reason : "", r.first_exact_au,
             r.peak_live);
      check(r.exact == e->exact, scenario, policy, "exact pairs", r.exact, e->exact);
      check(r.wrong == e->wrong, scenario, policy, "wrong pairs", r.wrong, e->wrong);
      check(r.base_only == e->base_only, scenario, policy, "base-only frames",
            r.base_only, e->base_only);
      check(r.refusal == e->refusal, scenario, policy, "refusal class", r.refusal,
            e->refusal);
      check((r.reason != NULL) == (e->reason != NULL), scenario, policy,
            "refusal reason present", r.reason != NULL, e->reason != NULL);
      if (r.reason && e->reason && strcmp(r.reason, e->reason)) {
        fprintf(stderr, "%s / %s: refused for \"%s\", expected \"%s\"\n", scenario,
                policy, r.reason, e->reason);
        failures++;
      }
      check(r.first_exact_au == e->first_exact_au, scenario, policy,
            "AUs to the first exact pair", r.first_exact_au, e->first_exact_au);
      check(r.peak_live == e->peak_live, scenario, policy, "peak live frames",
            r.peak_live, e->peak_live);
      // What the table could get wrong without anyone noticing: the shipped
      // rule and the candidate that keeps its contract never output a wrong
      // pair or a base picture alone, in any scenario.
      if (p == STRICT || p == IDENTITY) {
        check(r.wrong == 0, scenario, policy, "wrong pairs", r.wrong, 0);
        check(r.base_only == 0, scenario, policy, "base-only frames", r.base_only, 0);
      }
      if (p == IDENTITY_DEGRADE)
        check(r.wrong == 0, scenario, policy, "wrong pairs", r.wrong, 0);
      if (p == LENIENT)
        control_wrong += r.wrong;
    }
  }
  // A matrix in which the control never produces a wrong pair cannot tell a
  // sound method from an unsound one.
  check(control_wrong > 0, "all scenarios", lenient_policy.name, "wrong pairs",
        control_wrong, 1);
  return failures ? 1 : 0;
}

// SPDX-License-Identifier: Apache-2.0
// The scenarios of the FEL layer-pairing test matrix. Each AU is written as
// {base picture, type, enhancement picture, type, flags}; matrix.h explains
// the fields. P(n) is an ordinary AU holding picture n of both layers.
#ifndef PLURX_FEL_PAIR_SCENARIOS_H
#define PLURX_FEL_PAIR_SCENARIOS_H

#include "matrix.h"

#define P(display) {display, 'P', display, 'P', 0}

static const struct fpm_scenario fpm_scenarios[] = {
    // Two closed GOPs with the same B-picture reordering in both layers.
    {"aligned_closed_gops", "baseline; reordered decode shared by both layers; drain",
     {2, 2},
     {{0, 'I', 0, 'I', 0}, P(3), P(1), P(2), P(6), P(4), P(5),
      {7, 'I', 7, 'I', 0}, P(10), P(8), P(9), P(11)}},
    // The enhancement layer's decode order differs from the base layer's, so
    // three of its pictures sit in another picture's AU and inherit that AU's
    // timestamps. Same shape as the prototype's four-picture control.
    {"el_decode_order_differs", "reordered decode",
     {2, 2},
     {{0, 'I', 0, 'I', 0}, {3, 'P', 2, 'P', 0}, {1, 'P', 3, 'P', 0},
      {2, 'P', 1, 'P', 0}}},
    // The census handoff's reproducible timing case: BL [0,0,40] [1,40,30]
    // [2,70,50] beside EL [0,0,40] [2,40,30] [1,70,50].
    {"census_timing_permutation", "reordered decode; census evidence",
     {1, 1},
     {{0, 'I', 0, 'I', 0}, {1, 'P', 2, 'P', 0}, {2, 'P', 1, 'P', 0}}},
    // The enhancement decoder returns pictures six AUs after the base decoder.
    {"el_output_late", "late layer",
     {0, 6},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), P(4), P(5), P(6), P(7), P(8), P(9),
      P(10), P(11)}},
    // It returns them seventeen AUs later: more than the pair window holds.
    {"el_output_beyond_window", "late layer",
     {0, 17},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), P(4), P(5), P(6), P(7), P(8), P(9),
      P(10), P(11), P(12), P(13), P(14), P(15), P(16), P(17), P(18), P(19)}},
    {"au_without_time", "absent timestamps",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), {3, 'P', 3, 'P', FPM_NO_TIME}, P(4), P(5)}},
    {"el_without_time", "absent timestamps",
     {0, 0},
     {{0, 'I', 0, 'I', FPM_EL_NO_TIME}, {1, 'P', 1, 'P', FPM_EL_NO_TIME},
      {2, 'P', 2, 'P', FPM_EL_NO_TIME}, {3, 'P', 3, 'P', FPM_EL_NO_TIME},
      {4, 'P', 4, 'P', FPM_EL_NO_TIME}, {5, 'P', 5, 'P', FPM_EL_NO_TIME}}},
    // No enhancement timestamps, and the enhancement decoder loses picture 2:
    // every later enhancement picture is one place early.
    {"el_without_time_one_lost", "absent timestamps",
     {0, 0},
     {{0, 'I', 0, 'I', FPM_EL_NO_TIME}, {1, 'P', 1, 'P', FPM_EL_NO_TIME},
      {2, 'P', 2, 'P', FPM_EL_NO_TIME | FPM_EL_LOST}, {3, 'P', 3, 'P', FPM_EL_NO_TIME},
      {4, 'P', 4, 'P', FPM_EL_NO_TIME}, {5, 'P', 5, 'P', FPM_EL_NO_TIME}}},
    // The enhancement layer has a random-access picture the base layer lacks.
    // Its pictures stay in their partners' AUs, with their timestamps.
    {"el_extra_random_access", "independent random access",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), {4, 'P', 4, 'I', 0}, P(5), P(6), P(7)}},
    // The enhancement layer has no reordering and an extra random-access
    // picture, which lands in the AU of a different base picture.
    {"el_random_access_in_reordered_au",
     "independent random access; reordered decode",
     {1, 0},
     {{0, 'I', 0, 'I', 0}, {3, 'P', 1, 'P', 0}, {1, 'P', 2, 'P', 0},
      {2, 'P', 3, 'I', 0}, {6, 'P', 4, 'P', 0}, {4, 'P', 5, 'P', 0},
      {5, 'P', 6, 'P', 0}}},
    // Decoding starts where only the base layer can: the enhancement layer's
    // first random-access picture is three AUs later. Both restart at AU 8.
    {"start_at_base_only_random_access", "independent random access",
     {0, 0},
     {{0, 'I', 0, 'P', 0}, P(1), P(2), {3, 'P', 3, 'I', 0}, P(4), P(5), P(6), P(7),
      {8, 'I', 8, 'I', 0}, P(9), P(10), P(11)}},
    // Decoding starts at a CRA both layers share; both skip its two RASL
    // pictures.
    {"open_gop_start_shared", "leading pictures",
     {2, 2},
     {{2, 'C', 2, 'C', 0}, {0, 'L', 0, 'L', 0}, {1, 'L', 1, 'L', 0}, P(5), P(3),
      P(4)}},
    // The same start, but the enhancement layer's leading pictures are
    // decodable (an IDR with RADL): it outputs two pictures the base skips.
    {"leading_pictures_base_only_skips", "leading pictures",
     {2, 2},
     {{2, 'C', 2, 'I', 0}, {0, 'L', 0, 'D', 0}, {1, 'L', 1, 'D', 0}, P(5), P(3),
      P(4)}},
    // A CRA in the middle of continuous decoding: its leading pictures decode.
    {"open_gop_mid_stream", "leading pictures",
     {2, 2},
     {{0, 'I', 0, 'I', 0}, P(1), {4, 'C', 4, 'C', 0}, {2, 'L', 2, 'L', 0},
      {3, 'L', 3, 'L', 0}, P(5)}},
    // A seek while each decoder holds two pictures. The enhancement decoder
    // returns its two after the flush.
    {"seek_el_returns_old_frames", "old frames after a seek",
     {2, 2},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), P(4),
      {20, 'I', 20, 'I', FPM_SEEK | FPM_STALE_EL}, P(21), P(22), P(23), P(24)}},
    {"seek_el_returns_old_frames_without_time",
     "old frames after a seek; absent timestamps",
     {2, 2},
     {{0, 'I', 0, 'I', FPM_EL_NO_TIME}, {1, 'P', 1, 'P', FPM_EL_NO_TIME},
      {2, 'P', 2, 'P', FPM_EL_NO_TIME}, {3, 'P', 3, 'P', FPM_EL_NO_TIME},
      {4, 'P', 4, 'P', FPM_EL_NO_TIME},
      {20, 'I', 20, 'I', FPM_SEEK | FPM_STALE_EL | FPM_EL_NO_TIME},
      {21, 'P', 21, 'P', FPM_EL_NO_TIME}, {22, 'P', 22, 'P', FPM_EL_NO_TIME},
      {23, 'P', 23, 'P', FPM_EL_NO_TIME}, {24, 'P', 24, 'P', FPM_EL_NO_TIME}}},
    // The last two pictures of each layer come out only at drain.
    {"drain_reordered_tail", "drain",
     {2, 2},
     {{0, 'I', 0, 'I', 0}, P(3), P(1), P(2)}},
    {"final_au_without_el", "drain; missing picture",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), {4, 'P', 0, '-', 0}}},
    {"el_decoder_loses_last_picture", "drain; missing picture",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), P(2), P(3), {4, 'P', 4, 'P', FPM_EL_LOST}}},
    // The census handoff's missing-EL control: one AU has no EL picture.
    {"au_without_el", "missing picture; census evidence",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), {2, 'P', 0, '-', 0}, P(3), P(4), P(5)}},
    {"el_token_lost", "decoder does not carry identity",
     {0, 0},
     {{0, 'I', 0, 'I', 0}, P(1), {2, 'P', 2, 'P', FPM_EL_NO_TOKEN}, P(3)}},
};

#undef P
enum { FPM_SCENARIOS = sizeof(fpm_scenarios) / sizeof(fpm_scenarios[0]) };

#endif

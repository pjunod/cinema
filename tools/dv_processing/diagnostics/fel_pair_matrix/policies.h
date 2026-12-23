// SPDX-License-Identifier: Apache-2.0
// The pairing methods the matrix compares. Only `strict` describes shipped
// behaviour; the others are measurements. See README.md.
#ifndef PLURX_FEL_PAIR_POLICIES_H
#define PLURX_FEL_PAIR_POLICIES_H

#include "matrix.h"

// The helper's PAIR_WINDOW.
enum { FPM_WINDOW = 16 };

struct fpm_queue {
  struct fpm_frame frame[FPM_WINDOW];
  size_t count;
};

static inline void fpm_push(struct fpm_queue *queue, const struct fpm_frame *frame,
                            struct fpm_sink *sink) {
  queue->frame[queue->count++] = *frame;
  fpm_hold(sink, 1);
}

static inline void fpm_shift(struct fpm_queue *queue, size_t count,
                             struct fpm_sink *sink) {
  queue->count -= count;
  for (size_t i = 0; i < queue->count; i++)
    queue->frame[i] = queue->frame[i + count];
  fpm_hold(sink, -(int)count);
}

static inline void fpm_clear(struct fpm_queue queue[FPM_LAYERS],
                             struct fpm_sink *sink) {
  for (int layer = 0; layer < FPM_LAYERS; layer++)
    fpm_shift(&queue[layer], queue[layer].count, sink);
}

// --- strict: the rule tools/dv_processing/segment_decode_render.c ships. ---
//
// A composing window run (inspect_coded, send_layer, receive, render_pairs
// and the end-of-input checks), reduced to what decides a pair. Each reason
// is the helper's own text, and tests/operations/test_fel_pair_matrix.py
// fails if the helper stops containing one of them or its pairing condition.
// A pairing refusal is the helper's exit status 4; any other refusal is 1.
#define STRICT_AU_TIME "coded AU needs original PTS/positive duration"
#define STRICT_AU_BL "one required source picture and fresh RPU per coded AU"
#define STRICT_AU_EL "one enhancement-layer picture per coded AU"
#define STRICT_SPLIT_TIME FPM_DECODER_REFUSED
#define STRICT_CAPACITY "pair window capacity"
#define STRICT_FRAME "decoded geometry/representation/PTS or corrupt frame"
#define STRICT_DUPLICATE "duplicate decoded layer PTS"
#define STRICT_DURATION "positive decoded frame duration"
#define STRICT_MISMATCH "unmatched or ambiguous BL/EL PTS/duration"
#define STRICT_ORDER "duplicate/out-of-order paired frame"
#define STRICT_PREROLL                                                         \
  "independent BL/EL random-access preroll required before window"
#define STRICT_COVERAGE "nonempty complete pair coverage"

static const char *const strict_pairing_reasons[] = {STRICT_AU_EL, STRICT_CAPACITY,
                                                     STRICT_MISMATCH};
static const char *const strict_other_reasons[] = {
    STRICT_AU_TIME, STRICT_AU_BL,   STRICT_SPLIT_TIME, STRICT_FRAME,   STRICT_DUPLICATE,
    STRICT_DURATION, STRICT_ORDER, STRICT_PREROLL,    STRICT_COVERAGE};

struct strict_state {
  struct fpm_queue queue[FPM_LAYERS];
  bool first_pair, have_last;
  int64_t last_pts;
  unsigned emitted;
};

static void strict_start(void *opaque) {
  *(struct strict_state *)opaque = (struct strict_state){0};
}

// The helper renders one window per process and never seeks inside it, so a
// seek on the server is a new helper. The model starts over in the same way;
// a frame that arrives late from before the seek then meets a fresh queue.
static void strict_flush(void *opaque, struct fpm_sink *sink) {
  struct strict_state *state = opaque;
  fpm_clear(state->queue, sink);
  strict_start(state);
}

static void strict_submit(void *opaque, const struct fpm_au_view *au,
                          uint64_t token[FPM_LAYERS], struct fpm_sink *sink) {
  (void)opaque;
  (void)token;
  const struct fpm_coded_view *bl = &au->layer[FPM_BL], *el = &au->layer[FPM_EL];
  if (!bl->present)
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_AU_BL);
  else if (!bl->time.known || bl->time.duration <= 0)
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_AU_TIME);
  else if (!el->present)
    fpm_refuse(sink, FPM_REFUSED_PAIRING, STRICT_AU_EL);
  else if (!el->time.known)
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_SPLIT_TIME);
}

static void strict_output(void *opaque, const struct fpm_frame *frame,
                          struct fpm_sink *sink) {
  struct strict_state *state = opaque;
  struct fpm_queue *queue = &state->queue[frame->layer];
  if (queue->count == FPM_WINDOW) {
    fpm_refuse(sink, FPM_REFUSED_PAIRING, STRICT_CAPACITY);
    return;
  }
  if (!frame->time.known) {
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_FRAME);
    return;
  }
  for (size_t i = 0; i < queue->count; i++)
    if (queue->frame[i].time.pts == frame->time.pts) {
      fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_DUPLICATE);
      return;
    }
  fpm_push(queue, frame, sink);
  while (state->queue[FPM_BL].count && state->queue[FPM_EL].count) {
    const struct fpm_frame *bl = &state->queue[FPM_BL].frame[0],
                           *el = &state->queue[FPM_EL].frame[0];
    if (bl->time.duration <= 0) {
      fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_DURATION);
      return;
    }
    if (bl->time.pts != el->time.pts || bl->time.duration != el->time.duration) {
      fpm_refuse(sink, FPM_REFUSED_PAIRING, STRICT_MISMATCH);
      return;
    }
    if (state->have_last && bl->time.pts <= state->last_pts) {
      fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_ORDER);
      return;
    }
    if (!state->first_pair && !(bl->key && el->key)) {
      fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_PREROLL);
      return;
    }
    state->first_pair = state->have_last = true;
    state->last_pts = bl->time.pts;
    state->emitted++;
    fpm_emit(sink, bl, el);
    fpm_shift(&state->queue[FPM_BL], 1, sink);
    fpm_shift(&state->queue[FPM_EL], 1, sink);
  }
}

static void strict_drain(void *opaque, struct fpm_sink *sink) {
  struct strict_state *state = opaque;
  if (!state->emitted || state->queue[FPM_BL].count || state->queue[FPM_EL].count)
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_COVERAGE);
}

static const struct fpm_policy strict_policy = {
    "strict", true, strict_start, strict_flush, strict_submit, strict_output,
    strict_drain};

// --- identity: pair by picture order from a shared random-access start. ---
//
// A candidate, measured here and wired into nothing. A picture's identity is
// the AU where its layer last started decoding plus its picture order count
// from there. Identities of the two layers compare only while both layers
// started at the same AU. The identity rides through the decoder as a token,
// so a frame's timestamps play no part in choosing its partner; the pair
// takes the base picture's time.
//
// `identity` keeps the helper's contract: anything it cannot prove is a
// refusal and it never outputs a base picture alone. `identity_degrade` shows
// what a method that carried on would output instead: it releases a base
// picture alone after IDENTITY_WAIT queued base pictures or at drain, and
// drops enhancement pictures it cannot place.
#define IDENTITY_NO_BASE_TIME "base picture has no presentation time"
#define IDENTITY_NO_TOKEN "decoded picture lost its identity"
#define IDENTITY_NO_ANCHOR "layers share no random-access start"
#define IDENTITY_NO_PARTNER "picture has no partner in the other layer"
enum { IDENTITY_WAIT = 6 };

struct identity_picture {
  unsigned generation, epoch;
  int32_t poc;
  bool proven;
};

struct identity_state {
  bool degrade;
  unsigned generation;
  struct {
    bool open;
    unsigned epoch;
  } layer[FPM_LAYERS];
  struct identity_picture picture[FPM_LAYERS * FPM_MAX_AUS];
  size_t pictures;
  struct fpm_queue queue[FPM_LAYERS];
};

static void identity_start(void *opaque) {
  struct identity_state *state = opaque;
  *state = (struct identity_state){.degrade = state->degrade};
}

static void identity_flush(void *opaque, struct fpm_sink *sink) {
  struct identity_state *state = opaque;
  fpm_clear(state->queue, sink);
  state->generation++;
  state->layer[FPM_BL].open = state->layer[FPM_EL].open = false;
}

static void identity_submit(void *opaque, const struct fpm_au_view *au,
                            uint64_t token[FPM_LAYERS], struct fpm_sink *sink) {
  struct identity_state *state = opaque;
  for (int layer = 0; layer < FPM_LAYERS; layer++) {
    const struct fpm_coded_view *coded = &au->layer[layer];
    if (coded->present &&
        (coded->type == 'I' || (coded->type == 'C' && !state->layer[layer].open))) {
      state->layer[layer].open = true;
      state->layer[layer].epoch = au->ordinal;
    }
  }
  if (!au->layer[FPM_BL].present) {
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_AU_BL);
    return;
  }
  if (!au->layer[FPM_BL].time.known) {
    fpm_refuse(sink, FPM_REFUSED_OTHER, IDENTITY_NO_BASE_TIME);
    return;
  }
  if (!au->layer[FPM_EL].present && !state->degrade) {
    fpm_refuse(sink, FPM_REFUSED_PAIRING, STRICT_AU_EL);
    return;
  }
  bool shared = state->layer[FPM_BL].open && state->layer[FPM_EL].open &&
                state->layer[FPM_BL].epoch == state->layer[FPM_EL].epoch;
  for (int layer = 0; layer < FPM_LAYERS; layer++) {
    if (!au->layer[layer].present || !state->layer[layer].open)
      continue;
    state->picture[state->pictures] = (struct identity_picture){
        state->generation, state->layer[layer].epoch, au->layer[layer].poc, shared};
    token[layer] = ++state->pictures;
  }
}

static void identity_base_only(struct identity_state *state, struct fpm_sink *sink) {
  fpm_emit(sink, &state->queue[FPM_BL].frame[0], NULL);
  fpm_shift(&state->queue[FPM_BL], 1, sink);
}

static void identity_drop_el(struct identity_state *state, struct fpm_sink *sink) {
  sink->result.dropped_el++;
  fpm_shift(&state->queue[FPM_EL], 1, sink);
}

static void identity_output(void *opaque, const struct fpm_frame *frame,
                            struct fpm_sink *sink) {
  struct identity_state *state = opaque;
  if (!frame->token) {
    if (!state->degrade) {
      fpm_refuse(sink, FPM_REFUSED_PAIRING, IDENTITY_NO_TOKEN);
      return;
    }
    // Only an enhancement picture loses its token in the matrix.
    sink->result.dropped_el++;
    return;
  }
  if (state->picture[frame->token - 1].generation != state->generation) {
    sink->result.stale_dropped++;
    return;
  }
  struct fpm_queue *queue = &state->queue[frame->layer];
  if (queue->count == FPM_WINDOW) {
    if (!state->degrade) {
      fpm_refuse(sink, FPM_REFUSED_PAIRING, STRICT_CAPACITY);
      return;
    }
    identity_drop_el(state, sink);  // The base queue never fills: see below.
  }
  fpm_push(queue, frame, sink);
  while (state->queue[FPM_BL].count && state->queue[FPM_EL].count) {
    const struct fpm_frame *bl = &state->queue[FPM_BL].frame[0],
                           *el = &state->queue[FPM_EL].frame[0];
    struct identity_picture b = state->picture[bl->token - 1],
                            e = state->picture[el->token - 1];
    bool comparable = b.proven && e.proven && b.epoch == e.epoch;
    if (comparable && b.poc == e.poc) {
      fpm_emit(sink, bl, el);
      fpm_shift(&state->queue[FPM_BL], 1, sink);
      fpm_shift(&state->queue[FPM_EL], 1, sink);
    } else if (!state->degrade) {
      fpm_refuse(sink, FPM_REFUSED_PAIRING,
                 comparable ? IDENTITY_NO_PARTNER : IDENTITY_NO_ANCHOR);
      return;
    } else if (!e.proven ||
               (b.proven && (e.epoch < b.epoch || (comparable && e.poc < b.poc)))) {
      // Both decoders output in picture order, so an enhancement picture
      // that sorts before the base head can never get its partner.
      identity_drop_el(state, sink);
    } else {
      identity_base_only(state, sink);
    }
  }
  while (state->degrade && state->queue[FPM_BL].count > IDENTITY_WAIT)
    identity_base_only(state, sink);
}

static void identity_drain(void *opaque, struct fpm_sink *sink) {
  struct identity_state *state = opaque;
  if (!state->degrade) {
    if (state->queue[FPM_BL].count || state->queue[FPM_EL].count)
      fpm_refuse(sink, FPM_REFUSED_PAIRING, IDENTITY_NO_PARTNER);
    return;
  }
  while (state->queue[FPM_BL].count)
    identity_base_only(state, sink);
  while (state->queue[FPM_EL].count)
    identity_drop_el(state, sink);
}

static const struct fpm_policy identity_policy = {
    "identity", false, identity_start, identity_flush, identity_submit,
    identity_output, identity_drain};
static const struct fpm_policy identity_degrade_policy = {
    "identity_degrade", false, identity_start, identity_flush, identity_submit,
    identity_output, identity_drain};

// --- described_recovery: the recovery the Hades comparison describes. ---
//
// Section 5.5 of the Hades comparison proposal lists the mechanisms of Hades'
// pairing in one paragraph. This is that paragraph turned into a method, to
// see what such a method outputs on these scenarios beside the others. It is
// written from the paragraph alone, not from Hades' source, and proves
// nothing about Hades' code:
//
//  - identity is picture order, and the pair takes the base picture's time;
//  - a layer that starts at a random-access picture the other layer does not
//    share is placed by rank: its start is taken to be the base picture of
//    the same AU, and its n-th picture after that the n-th base picture on;
//  - a base picture goes out alone once RECOVERY_WAIT base pictures queue
//    behind it, and after RECOVERY_RESTART of those in a row the enhancement
//    layer is dropped until its next random-access picture.
//
// Left out: the bound of 256 base identities, the 16 waits before a picture
// that cannot be placed is refused (it is dropped at once here), the timed
// mode, and the metadata ring, which pairs nothing.
enum { RECOVERY_WAIT = 6, RECOVERY_RESTART = 3 };

struct recovery_picture {
  unsigned generation, epoch;
  int32_t poc;
};

struct recovery_state {
  unsigned generation, next_au, restart_from, timeouts;
  bool restarting;  // Dropping the enhancement layer until its next start.
  struct {
    bool open;
    unsigned epoch;
  } layer[FPM_LAYERS];
  struct recovery_picture picture[FPM_LAYERS * FPM_MAX_AUS];
  size_t pictures;
  // The base picture each AU carried, for rank placement.
  struct {
    bool known;
    struct recovery_picture picture;
  } base[FPM_MAX_AUS];
  struct fpm_queue queue[FPM_LAYERS];
};

static void recovery_start(void *opaque) {
  *(struct recovery_state *)opaque = (struct recovery_state){0};
}

static void recovery_flush(void *opaque, struct fpm_sink *sink) {
  struct recovery_state *state = opaque;
  fpm_clear(state->queue, sink);
  state->generation++;
  state->layer[FPM_BL].open = state->layer[FPM_EL].open = false;
  state->timeouts = 0;
  state->restarting = false;
  for (size_t i = 0; i < FPM_MAX_AUS; i++)
    state->base[i].known = false;
}

static void recovery_submit(void *opaque, const struct fpm_au_view *au,
                            uint64_t token[FPM_LAYERS], struct fpm_sink *sink) {
  struct recovery_state *state = opaque;
  state->next_au = au->ordinal + 1;
  if (!au->layer[FPM_BL].present) {
    fpm_refuse(sink, FPM_REFUSED_OTHER, STRICT_AU_BL);
    return;
  }
  if (!au->layer[FPM_BL].time.known) {
    fpm_refuse(sink, FPM_REFUSED_OTHER, IDENTITY_NO_BASE_TIME);
    return;
  }
  for (int layer = 0; layer < FPM_LAYERS; layer++) {
    const struct fpm_coded_view *coded = &au->layer[layer];
    if (!coded->present)
      continue;
    if (coded->type == 'I' || (coded->type == 'C' && !state->layer[layer].open)) {
      state->layer[layer].open = true;
      state->layer[layer].epoch = au->ordinal;
    }
    if (!state->layer[layer].open)
      continue;
    struct recovery_picture picture = {state->generation, state->layer[layer].epoch,
                                       coded->poc};
    state->picture[state->pictures] = picture;
    token[layer] = ++state->pictures;
    if (layer == FPM_BL) {
      state->base[au->ordinal].known = true;
      state->base[au->ordinal].picture = picture;
    }
  }
}

static bool recovery_before(struct recovery_picture a, struct recovery_picture b) {
  return a.epoch < b.epoch || (a.epoch == b.epoch && a.poc < b.poc);
}

enum recovery_place { RECOVERY_PLACED, RECOVERY_NOWHERE, RECOVERY_NOT_YET };

// How far the base picture is past the enhancement picture: 0 for the same
// picture, positive when the enhancement picture is the earlier one. Order
// counts step by one per picture here, as they do in the test streams.
static enum recovery_place recovery_gap(const struct recovery_state *state,
                                        struct recovery_picture b,
                                        struct recovery_picture e, int *gap) {
  if (b.epoch == e.epoch) {
    *gap = b.poc - e.poc;
    return RECOVERY_PLACED;
  }
  if (!state->base[e.epoch].known)
    return RECOVERY_NOWHERE;
  // Rank placement: the enhancement layer's start is the base picture of
  // the AU it started in.
  struct recovery_picture anchor = state->base[e.epoch].picture;
  if (anchor.epoch == b.epoch) {
    *gap = b.poc - anchor.poc - e.poc;
    return RECOVERY_PLACED;
  }
  if (anchor.epoch < b.epoch) {
    // Every base picture between the two has been submitted: the anchor's
    // own start has ended, and a decoder returns the pictures before `b`
    // before it returns `b`.
    int rank = 0;
    for (size_t i = 0; i < FPM_MAX_AUS; i++)
      if (state->base[i].known && recovery_before(anchor, state->base[i].picture) &&
          !recovery_before(b, state->base[i].picture))
        rank++;
    *gap = rank - e.poc;
    return RECOVERY_PLACED;
  }
  // The base picture is from before the start the anchor belongs to: it is
  // earlier than any picture at or after the anchor. How far it is from a
  // leading picture is not known until that start's leading pictures are.
  if (e.poc >= 0) {
    *gap = -1;
    return RECOVERY_PLACED;
  }
  return RECOVERY_NOT_YET;
}

static void recovery_drop_el(struct recovery_state *state, size_t count,
                             struct fpm_sink *sink) {
  sink->result.dropped_el += (unsigned)count;
  fpm_shift(&state->queue[FPM_EL], count, sink);
}

static void recovery_base_only(struct recovery_state *state, bool timeout,
                               struct fpm_sink *sink) {
  fpm_emit(sink, &state->queue[FPM_BL].frame[0], NULL);
  fpm_shift(&state->queue[FPM_BL], 1, sink);
  if (!timeout || state->restarting || ++state->timeouts < RECOVERY_RESTART)
    return;
  state->timeouts = 0;
  state->restarting = true;
  // A base picture times out while the base layer of an AU is returned, so
  // that AU's enhancement picture has not been sent yet and may be the start.
  state->restart_from = state->next_au - 1;
  recovery_drop_el(state, state->queue[FPM_EL].count, sink);
}

static void recovery_output(void *opaque, const struct fpm_frame *frame,
                            struct fpm_sink *sink) {
  struct recovery_state *state = opaque;
  if (!frame->token) {  // Only an enhancement picture loses its token.
    sink->result.dropped_el++;
    return;
  }
  struct recovery_picture picture = state->picture[frame->token - 1];
  if (picture.generation != state->generation) {
    sink->result.stale_dropped++;
    return;
  }
  if (frame->layer == FPM_EL) {
    if (picture.epoch < state->restart_from) {
      sink->result.dropped_el++;
      return;
    }
    state->restarting = false;
  }
  if (state->queue[frame->layer].count == FPM_WINDOW)
    recovery_drop_el(state, 1, sink);  // The base queue never fills: see below.
  fpm_push(&state->queue[frame->layer], frame, sink);
  while (state->queue[FPM_BL].count && state->queue[FPM_EL].count) {
    const struct fpm_frame *bl = &state->queue[FPM_BL].frame[0],
                           *el = &state->queue[FPM_EL].frame[0];
    int gap = 0;
    enum recovery_place place = recovery_gap(state, state->picture[bl->token - 1],
                                             state->picture[el->token - 1], &gap);
    if (place == RECOVERY_NOT_YET)
      break;  // The wait below releases the base picture if nothing settles it.
    if (place == RECOVERY_NOWHERE || gap > 0) {
      recovery_drop_el(state, 1, sink);
    } else if (gap < 0) {
      // Both decoders output in picture order: this base picture's partner
      // can no longer arrive.
      recovery_base_only(state, false, sink);
    } else {
      fpm_emit(sink, bl, el);
      fpm_shift(&state->queue[FPM_BL], 1, sink);
      fpm_shift(&state->queue[FPM_EL], 1, sink);
      state->timeouts = 0;
    }
  }
  while (state->queue[FPM_BL].count > RECOVERY_WAIT)
    recovery_base_only(state, true, sink);
}

static void recovery_drain(void *opaque, struct fpm_sink *sink) {
  struct recovery_state *state = opaque;
  while (state->queue[FPM_BL].count)
    recovery_base_only(state, false, sink);
  recovery_drop_el(state, state->queue[FPM_EL].count, sink);
}

static const struct fpm_policy recovery_policy = {
    "described_recovery", false, recovery_start, recovery_flush, recovery_submit,
    recovery_output, recovery_drain};

// --- lenient: a negative control, the kind of rule the matrix must catch. ---
//
// It matches the oldest base picture to the first queued enhancement picture
// whose timestamp is within one tick, counts an absent timestamp as a match,
// ignores durations, and releases the base picture alone when its queue of
// eight is full or at drain. The Hades comparison proposal (section 5.5)
// describes the Linux player's pairing filter in those words; this model is
// written from that description, not from the filter's source, and proves
// nothing about it.
enum { LENIENT_QUEUE = 8 };

struct lenient_state {
  struct fpm_queue queue[FPM_LAYERS];
};

static void lenient_start(void *opaque) {
  *(struct lenient_state *)opaque = (struct lenient_state){0};
}

static void lenient_flush(void *opaque, struct fpm_sink *sink) {
  fpm_clear(((struct lenient_state *)opaque)->queue, sink);
}

static void lenient_submit(void *opaque, const struct fpm_au_view *au,
                           uint64_t token[FPM_LAYERS], struct fpm_sink *sink) {
  (void)opaque;
  (void)au;
  (void)token;
  (void)sink;
}

static void lenient_match(struct lenient_state *state, bool release,
                          struct fpm_sink *sink) {
  struct fpm_queue *bl = &state->queue[FPM_BL], *el = &state->queue[FPM_EL];
  while (bl->count) {
    size_t match = 0;
    for (; match < el->count; match++) {
      struct fpm_time b = bl->frame[0].time, e = el->frame[match].time;
      if (!b.known || !e.known || (b.pts - e.pts <= 1 && e.pts - b.pts <= 1))
        break;
    }
    if (match < el->count) {
      fpm_emit(sink, &bl->frame[0], &el->frame[match]);
      sink->result.dropped_el += (unsigned)match;
      fpm_shift(el, match + 1, sink);
    } else if (release || bl->count == LENIENT_QUEUE) {
      fpm_emit(sink, &bl->frame[0], NULL);
    } else {
      return;
    }
    fpm_shift(bl, 1, sink);
  }
}

static void lenient_output(void *opaque, const struct fpm_frame *frame,
                           struct fpm_sink *sink) {
  struct lenient_state *state = opaque;
  struct fpm_queue *queue = &state->queue[frame->layer];
  if (queue->count == LENIENT_QUEUE) {  // Only the enhancement queue can be full.
    sink->result.dropped_el++;
    fpm_shift(queue, 1, sink);
  }
  fpm_push(queue, frame, sink);
  lenient_match(state, false, sink);
}

static void lenient_drain(void *opaque, struct fpm_sink *sink) {
  struct lenient_state *state = opaque;
  lenient_match(state, true, sink);
  sink->result.dropped_el += (unsigned)state->queue[FPM_EL].count;
  fpm_clear(state->queue, sink);
}

static const struct fpm_policy lenient_policy = {
    "lenient_control", false, lenient_start, lenient_flush, lenient_submit,
    lenient_output, lenient_drain};

#endif

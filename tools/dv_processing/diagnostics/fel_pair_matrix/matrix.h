// SPDX-License-Identifier: Apache-2.0
// Offline FEL layer-pairing test matrix: synthetic dual-layer streams, a
// decoder-order model and a scorer that knows which picture every decoded
// frame really is. Nothing here is linked into the helper or changes what it
// pairs; see README.md.
#ifndef PLURX_FEL_PAIR_MATRIX_H
#define PLURX_FEL_PAIR_MATRIX_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum { FPM_BL, FPM_EL, FPM_LAYERS };
enum { FPM_MAX_AUS = 32 };

// What goes wrong at one access unit (AU).
enum {
  FPM_NO_TIME = 1 << 0,      // The container gives this AU no PTS or duration.
  FPM_EL_NO_TIME = 1 << 1,   // The split EL packet loses the AU's PTS and duration.
  FPM_SEEK = 1 << 2,         // A seek lands here: both decoders are flushed first.
  FPM_STALE_EL = 1 << 3,     // With FPM_SEEK: the EL decoder still returns the
                             // pictures it held before the flush.
  FPM_EL_LOST = 1 << 4,      // The EL decoder never outputs this picture.
  FPM_EL_NO_TOKEN = 1 << 5,  // The EL decoder does not carry the submit token.
};

// One AU in decode order. `bl` and `el` are the presentation indices of the
// two pictures it carries: the ground truth. Two pictures belong together
// when their indices are equal. Types follow HEVC: 'I' closed IDR, 'C' CRA,
// 'L' RASL (skipped when decoding starts at its CRA), 'D' RADL (always
// decodable), 'P' any other picture, '-' no picture for this layer.
struct fpm_coded {
  int bl;
  char bl_type;
  int el;
  char el_type;
  unsigned flags;
};

struct fpm_scenario {
  const char *name, *covers;
  int reorder[FPM_LAYERS];  // Pictures each decoder holds back before output.
  struct fpm_coded au[FPM_MAX_AUS + 1];  // Ends at the first bl_type of 0.
};

struct fpm_time {
  bool known;
  int64_t pts, duration;
};

// Presentation slots have unequal durations (40, 30, 50, repeating) so that
// a duration check has something to catch. Slot 0 starts at 0.
static inline struct fpm_time fpm_time_of(int display) {
  static const int64_t durations[] = {40, 30, 50};
  struct fpm_time time = {true, 0, durations[display % 3]};
  for (int i = 0; i < display; i++)
    time.pts += durations[i % 3];
  return time;
}

// What a bitstream parser and the container tell a pairing method about one
// layer's picture before it is decoded. `poc` is the picture order count
// relative to the layer's last random-access start; it is unknown until the
// layer has seen one since the start or the last flush.
struct fpm_coded_view {
  bool present;
  char type;
  bool poc_known;
  int32_t poc;
  struct fpm_time time;
};

struct fpm_au_view {
  unsigned ordinal;
  struct fpm_coded_view layer[FPM_LAYERS];
};

// A decoded picture as a decoder hands it back. `truth` and `generation` are
// for the scorer only: a pairing method must not read them.
struct fpm_frame {
  int layer;
  bool key;
  struct fpm_time time;  // The timestamps of the packet this picture came in.
  uint64_t token;        // What the method attached at submit; 0 if none or lost.
  int truth;
  unsigned generation;
};

enum fpm_refusal { FPM_NOT_REFUSED, FPM_REFUSED_PAIRING, FPM_REFUSED_OTHER };

struct fpm_result {
  unsigned exact;      // Both frames are the same picture of the current decode.
  unsigned wrong;      // Composed from two different pictures, or a stale one.
  unsigned base_only;  // A base picture released without its enhancement.
  unsigned dropped_el, stale_dropped;
  enum fpm_refusal refusal;
  const char *reason;
  // AUs submitted since the start or the last seek when the first exact pair
  // came out; -1 if none did.
  int first_exact_au;
  unsigned peak_live;  // Most decoded frames the method held at once.
};

struct fpm_sink {
  struct fpm_result result;
  unsigned generation, aus, live;
};

static inline bool fpm_refused(const struct fpm_sink *sink) {
  return sink->result.refusal != FPM_NOT_REFUSED;
}

// The first refusal is kept. A refused method emits nothing further.
static inline void fpm_refuse(struct fpm_sink *sink, enum fpm_refusal refusal,
                              const char *reason) {
  if (fpm_refused(sink))
    return;
  sink->result.refusal = refusal;
  sink->result.reason = reason;
}

static inline void fpm_hold(struct fpm_sink *sink, int delta) {
  sink->live = (unsigned)((int)sink->live + delta);
  if (sink->live > sink->result.peak_live)
    sink->result.peak_live = sink->live;
}

// A method outputs a base frame with its enhancement frame, or with NULL.
static inline void fpm_emit(struct fpm_sink *sink, const struct fpm_frame *bl,
                            const struct fpm_frame *el) {
  if (fpm_refused(sink))
    return;
  if (!el) {
    sink->result.base_only++;
  } else if (bl->truth == el->truth && bl->generation == sink->generation &&
             el->generation == sink->generation) {
    sink->result.exact++;
    if (sink->result.first_exact_au < 0)
      sink->result.first_exact_au = (int)sink->aus;
  } else {
    sink->result.wrong++;
  }
}

// What the helper reports when a decoder rejects a packet (its text; it also
// covers a split packet without a PTS).
#define FPM_DECODER_REFUSED "actual split PTS and decoder send"

struct fpm_policy {
  const char *name;
  // How the method configures its decoders. The helper sets AV_EF_EXPLODE: a
  // picture sent before the layer's first random-access picture is an error.
  // With libavcodec's default the decoder drops such pictures without one.
  // test_real_decoders.c checks both behaviours against libavcodec.
  bool explode;
  void (*start)(void *state);
  // A seek: forget everything queued. Frames submitted before it may still
  // arrive afterwards.
  void (*flush)(void *state, struct fpm_sink *sink);
  // One AU is about to be sent to the decoders, base layer first. A method
  // may set a token per layer for the decoder to carry.
  void (*submit)(void *state, const struct fpm_au_view *au,
                 uint64_t token[FPM_LAYERS], struct fpm_sink *sink);
  void (*output)(void *state, const struct fpm_frame *frame,
                 struct fpm_sink *sink);
  // Both decoders have returned everything.
  void (*drain)(void *state, struct fpm_sink *sink);
};

// A decoder outputs in presentation order and holds back `reorder` pictures.
// An IDR first releases everything before it. A decoder that has not seen a
// random-access picture since its start or last flush drops what it is given
// (fpm_run turns that into a refusal for a method whose decoders explode).
// Frame workers then return what a packet released `delay` packets later, so
// an IDR does not bring the pictures before it out any sooner.
struct fpm_decoder {
  struct fpm_frame pending[FPM_MAX_AUS];
  size_t count;
  int reorder;
  bool fresh, skip_leading;
  int delay;
  unsigned packets;
  bool failed;  // It was given a picture it cannot decode and will say so.
  unsigned failed_packet;
  struct fpm_frame late[FPM_MAX_AUS];
  unsigned late_packet[FPM_MAX_AUS];
  size_t late_count;
};

static inline bool fpm_pop(struct fpm_decoder *decoder, struct fpm_frame *out) {
  if (!decoder->count)
    return false;
  size_t first = 0;
  for (size_t i = 1; i < decoder->count; i++)
    if (decoder->pending[i].truth < decoder->pending[first].truth)
      first = i;
  *out = decoder->pending[first];
  decoder->pending[first] = decoder->pending[--decoder->count];
  return true;
}

static inline void fpm_release(struct fpm_decoder *decoder) {
  decoder->late_packet[decoder->late_count] = decoder->packets;
  fpm_pop(decoder, &decoder->late[decoder->late_count++]);
}

// Everything the frame workers have had for `delay` packets, or everything.
static inline size_t fpm_return(struct fpm_decoder *decoder, bool all,
                                struct fpm_frame out[FPM_MAX_AUS]) {
  size_t count = 0;
  while (count < decoder->late_count &&
         (all || decoder->late_packet[count] + (unsigned)decoder->delay <=
                     decoder->packets)) {
    out[count] = decoder->late[count];
    count++;
  }
  decoder->late_count -= count;
  for (size_t i = 0; i < decoder->late_count; i++) {
    decoder->late[i] = decoder->late[i + count];
    decoder->late_packet[i] = decoder->late_packet[i + count];
  }
  return count;
}

static inline size_t fpm_decode(struct fpm_decoder *decoder, char type, bool lost,
                                struct fpm_frame frame,
                                struct fpm_frame out[FPM_MAX_AUS]) {
  decoder->packets++;
  if (type == 'I') {
    while (decoder->count)
      fpm_release(decoder);
    decoder->fresh = decoder->skip_leading = false;
  } else if (type == 'C') {
    decoder->skip_leading = decoder->fresh;
    decoder->fresh = false;
  }
  if (!(decoder->fresh || (type == 'L' && decoder->skip_leading) || lost)) {
    decoder->pending[decoder->count++] = frame;
    while (decoder->count > (size_t)decoder->reorder)
      fpm_release(decoder);
  }
  return fpm_return(decoder, false, out);
}

// The end of the stream, or what a decoder still held when it was flushed.
static inline size_t fpm_drain(struct fpm_decoder *decoder,
                               struct fpm_frame out[FPM_MAX_AUS]) {
  while (decoder->count)
    fpm_release(decoder);
  return fpm_return(decoder, true, out);
}

struct fpm_parser {
  bool fresh;
  int anchor;
};

static inline struct fpm_coded_view fpm_parse(struct fpm_parser *parser, char type,
                                              int display, struct fpm_time time) {
  if (type == '-')
    return (struct fpm_coded_view){0};
  if (type == 'I' || (type == 'C' && parser->fresh)) {
    parser->fresh = false;
    parser->anchor = display;
  }
  return (struct fpm_coded_view){true, type, !parser->fresh,
                                 parser->fresh ? 0 : display - parser->anchor, time};
}

static inline size_t fpm_count(const struct fpm_scenario *scenario) {
  size_t count = 0;
  while (count < FPM_MAX_AUS && scenario->au[count].bl_type)
    count++;
  return count;
}

static inline void fpm_deliver(const struct fpm_policy *policy, void *state,
                               const struct fpm_frame *frames, size_t count,
                               struct fpm_sink *sink) {
  for (size_t i = 0; i < count && !fpm_refused(sink); i++)
    policy->output(state, &frames[i], sink);
}

// Feed one scenario to one method the way the helper feeds its decoders: per
// AU, the base layer is sent and its output collected, then the enhancement
// layer; at the end the base decoder is drained first. `delay` is the number
// of packets by which each decoder's frame workers delay what it returns: one
// less than their number.
static inline struct fpm_result fpm_run_delayed(const struct fpm_scenario *scenario,
                                                const int delay[FPM_LAYERS],
                                                const struct fpm_policy *policy,
                                                void *state) {
  struct fpm_sink sink = {.result = {.first_exact_au = -1}};
  struct fpm_decoder decoder[FPM_LAYERS] = {
      {.reorder = scenario->reorder[FPM_BL], .fresh = true, .delay = delay[FPM_BL]},
      {.reorder = scenario->reorder[FPM_EL], .fresh = true, .delay = delay[FPM_EL]}};
  struct fpm_parser parser[FPM_LAYERS] = {{.fresh = true}, {.fresh = true}};
  struct fpm_frame out[FPM_MAX_AUS];
  size_t count = fpm_count(scenario);
  policy->start(state);
  for (size_t i = 0; i < count && !fpm_refused(&sink); i++) {
    const struct fpm_coded *au = &scenario->au[i];
    if (au->flags & FPM_SEEK) {
      size_t stale = 0;
      if (au->flags & FPM_STALE_EL)
        stale = fpm_drain(&decoder[FPM_EL], out);
      for (int layer = 0; layer < FPM_LAYERS; layer++) {
        decoder[layer].count = decoder[layer].late_count = 0;
        decoder[layer].failed = false;
        decoder[layer].fresh = parser[layer].fresh = true;
        decoder[layer].skip_leading = false;
      }
      policy->flush(state, &sink);
      sink.generation++;
      sink.aus = 0;
      sink.result.first_exact_au = -1;
      fpm_deliver(policy, state, out, stale, &sink);
      if (fpm_refused(&sink))
        break;
    }
    struct fpm_time time = fpm_time_of(au->bl);
    if (au->flags & FPM_NO_TIME)
      time = (struct fpm_time){0};
    const char type[FPM_LAYERS] = {au->bl_type, au->el_type};
    const int display[FPM_LAYERS] = {au->bl, au->el};
    struct fpm_au_view view = {.ordinal = (unsigned)i};
    for (int layer = 0; layer < FPM_LAYERS; layer++)
      view.layer[layer] = fpm_parse(
          &parser[layer], type[layer], display[layer],
          layer == FPM_EL && (au->flags & FPM_EL_NO_TIME) ? (struct fpm_time){0}
                                                          : time);
    uint64_t token[FPM_LAYERS] = {0, 0};
    policy->submit(state, &view, token, &sink);
    sink.aus++;
    for (int layer = 0; layer < FPM_LAYERS && !fpm_refused(&sink); layer++) {
      if (!view.layer[layer].present)
        continue;
      bool el = layer == FPM_EL;
      // A decoder that explodes rejects a picture it has no random-access
      // start for; its frame workers report that `delay` packets later.
      struct fpm_decoder *d = &decoder[layer];
      if (policy->explode && d->fresh && !d->failed && type[layer] != 'I' &&
          type[layer] != 'C') {
        d->failed = true;
        d->failed_packet = d->packets + 1;
      }
      if (d->failed) {
        if (++d->packets >= d->failed_packet + (unsigned)d->delay)
          fpm_refuse(&sink, FPM_REFUSED_OTHER, FPM_DECODER_REFUSED);
        continue;
      }
      struct fpm_frame frame = {
          .layer = layer,
          .key = type[layer] == 'I' || type[layer] == 'C',
          .time = view.layer[layer].time,
          .token = el && (au->flags & FPM_EL_NO_TOKEN) ? 0 : token[layer],
          .truth = display[layer],
          .generation = sink.generation};
      size_t decoded = fpm_decode(&decoder[layer], type[layer],
                                  el && (au->flags & FPM_EL_LOST), frame, out);
      fpm_deliver(policy, state, out, decoded, &sink);
    }
  }
  for (int layer = 0; layer < FPM_LAYERS && !fpm_refused(&sink); layer++) {
    if (decoder[layer].failed) {
      fpm_refuse(&sink, FPM_REFUSED_OTHER, FPM_DECODER_REFUSED);
      break;
    }
    size_t decoded = fpm_drain(&decoder[layer], out);
    fpm_deliver(policy, state, out, decoded, &sink);
  }
  if (!fpm_refused(&sink))
    policy->drain(state, &sink);
  return sink.result;
}

// The same with one worker per decoder.
static inline struct fpm_result fpm_run(const struct fpm_scenario *scenario,
                                        const struct fpm_policy *policy,
                                        void *state) {
  return fpm_run_delayed(scenario, (const int[FPM_LAYERS]){0, 0}, policy, state);
}

#endif

// SPDX-License-Identifier: Apache-2.0
// Runs the pairing methods of policies.h against libavcodec's HEVC decoder
// and checks that the decoder model of matrix.h predicts the same outcome.
//
// Each layer is a small real HEVC stream (make_real_streams.py) whose
// pictures say which picture they are in their pixels. A case pairs two
// streams access unit by access unit, as one Profile 7 track carries them,
// and feeds two decoders the way the helper does. See README.md.
//
// Usage: test_real_decoders STREAM_DIR
#include "policies.h"
#include <libavcodec/avcodec.h>
#include <libavutil/buffer.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/mem.h>
#include <libavutil/pixfmt.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// Keep in step with make_real_streams.py.
enum { LUMA_BASE = 100, LUMA_STEP = 16, PICTURE_SIZE = 64, STREAM_AUS = 32 };

// The helper's text when a decoder fails while returning frames.
#define REAL_DECODER_RECEIVE "decoder receive"

static void die(const char *why, const char *what) {
  fprintf(stderr, "test_real_decoders: %s: %s\n", why, what);
  exit(2);
}

// --- streams ---------------------------------------------------------------

struct coded_au {
  uint8_t *data;
  int size;
  char type;
  int poc, display;
};

struct stream {
  const char *name;
  struct coded_au au[STREAM_AUS];
  int count;
  uint8_t *extradata;  // The parameter sets, as a container would carry them.
  int extradata_size;
};

// The offset and type of the first slice NAL unit of an Annex B access unit.
static int first_slice(const uint8_t *data, int size, int *offset) {
  for (int i = 0; i + 3 < size; i++) {
    if (data[i] || data[i + 1] || data[i + 2] != 1)
      continue;
    int type = (data[i + 3] >> 1) & 63;
    if (type < 32) {
      *offset = i;
      return type;
    }
  }
  return -1;
}

static char picture_class(int nal_type) {
  switch (nal_type) {
  case 19:
  case 20:
    return 'I';
  case 21:
    return 'C';
  case 8:
  case 9:
    return 'L';
  case 6:
  case 7:
    return 'D';
  case 16:
  case 17:
  case 18:
    return 0;  // A broken link: none of the streams has one.
  default:
    return nal_type >= 0 ? 'P' : 0;
  }
}

static void add_au(struct stream *stream, const uint8_t *data, int size, int poc) {
  if (stream->count == STREAM_AUS)
    die("more access units than expected", stream->name);
  struct coded_au *au = &stream->au[stream->count];
  int offset = 0;
  au->type = picture_class(first_slice(data, size, &offset));
  if (!au->type)
    die("unsupported picture type", stream->name);
  au->poc = poc;
  au->size = size;
  au->data = av_mallocz((size_t)size + AV_INPUT_BUFFER_PADDING_SIZE);
  if (!au->data)
    die("allocation", stream->name);
  memcpy(au->data, data, (size_t)size);
  if (!stream->count++) {
    stream->extradata = av_mallocz((size_t)offset + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!stream->extradata)
      die("allocation", stream->name);
    memcpy(stream->extradata, data, (size_t)offset);
    stream->extradata_size = offset;
  }
}

// Split an Annex B stream into access units with FFmpeg's own parser, which
// also reads each picture's order count from the slice header. A picture's
// presentation position follows from that: order counts restart at an IDR,
// whose own position is one past everything before it, plus the leading
// pictures that precede it in presentation order.
static struct stream load(const char *directory, const char *name) {
  struct stream stream = {.name = name};
  char path[1024];
  if (snprintf(path, sizeof(path), "%s/%s.hevc", directory, name) >= (int)sizeof(path))
    die("path too long", name);
  FILE *file = fopen(path, "rb");
  if (!file)
    die("cannot open stream", path);
  static uint8_t bytes[1 << 16];
  size_t size = fread(bytes, 1, sizeof(bytes) - AV_INPUT_BUFFER_PADDING_SIZE, file);
  if (!size || !feof(file))
    die("unexpected stream size", path);
  fclose(file);
  memset(bytes + size, 0, AV_INPUT_BUFFER_PADDING_SIZE);
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  AVCodecParserContext *parser = av_parser_init(AV_CODEC_ID_HEVC);
  AVCodecContext *context = codec ? avcodec_alloc_context3(codec) : NULL;
  if (!parser || !context)
    die("no HEVC parser or decoder in this libavcodec", name);
  const uint8_t *in = bytes;
  int left = (int)size;
  while (left > 0) {
    uint8_t *out;
    int out_size;
    int used = av_parser_parse2(parser, context, &out, &out_size, in, left,
                                AV_NOPTS_VALUE, AV_NOPTS_VALUE, 0);
    if (used < 0)
      die("parser error", name);
    in += used;
    left -= used;
    if (out_size)
      add_au(&stream, out, out_size, parser->output_picture_number);
    if (!left) {
      av_parser_parse2(parser, context, &out, &out_size, NULL, 0, AV_NOPTS_VALUE,
                       AV_NOPTS_VALUE, 0);
      if (out_size)
        add_au(&stream, out, out_size, parser->output_picture_number);
    }
  }
  av_parser_close(parser);
  avcodec_free_context(&context);
  if (!stream.count || stream.au[0].type != 'I')
    die("stream does not start with an IDR", name);
  int last = -1;
  for (int start = 0; start < stream.count;) {
    int end = start + 1, lowest = 0;
    while (end < stream.count && stream.au[end].type != 'I')
      end++;
    for (int i = start; i < end; i++)
      if (stream.au[i].poc < lowest)
        lowest = stream.au[i].poc;
    int idr = last + 1 - lowest;
    for (int i = start; i < end; i++) {
      stream.au[i].display = idr + stream.au[i].poc;
      if (stream.au[i].display > last)
        last = stream.au[i].display;
    }
    start = end;
  }
  return stream;
}

// --- cases -----------------------------------------------------------------

struct real_case {
  const char *name, *covers;
  const char *stream[FPM_LAYERS];
  // The source AUs first .. first+count-1; or, after `seek_after` of them, a
  // seek that continues at source AU `seek_to`.
  int first, count, seek_after, seek_to;
  unsigned flags;  // FPM_NO_TIME or FPM_EL_NO_TIME, on every AU.
  int el_threads;  // Frame workers of the enhancement decoder; 0: as the run's.
  // What the case's name relies on, checked against the bitstreams: the
  // picture types from the first AU, and whether every AU holds the same
  // picture in both layers.
  const char *shape[FPM_LAYERS];
  bool same_pictures;
};

static const struct real_case cases[] = {
    {"aligned_reordered", "baseline; reordered decode shared by both layers; drain",
     {"closed_b3_k8", "closed_b3_k8"}, 0, 22, 0, 0, 0, 0,
     {"IPPPPPPPIP", "IPPPPPPPIP"}, true},
    // The enhancement layer has no B pictures: its coded order is the
    // presentation order, the base layer's is not.
    {"el_coded_order_differs", "reordered decode",
     {"closed_b3_k8", "closed_b0_k8"}, 0, 16, 0, 0, 0, 0,
     {"IPPPPPPPI", "IPPPPPPPI"}, false},
    {"el_coded_order_differs_without_el_time", "reordered decode; absent timestamps",
     {"closed_b3_k8", "closed_b0_k8"}, 0, 16, 0, 0, FPM_EL_NO_TIME, 0,
     {"IPPPPPPPI", "IPPPPPPPI"}, false},
    {"el_without_time", "absent timestamps",
     {"closed_b0_k8", "closed_b0_k8"}, 0, 12, 0, 0, FPM_EL_NO_TIME, 0,
     {"IPPPPPPPI", "IPPPPPPPI"}, true},
    {"au_without_time", "absent timestamps",
     {"closed_b0_k8", "closed_b0_k8"}, 0, 12, 0, 0, FPM_NO_TIME, 0,
     {"IPPPPPPPI", "IPPPPPPPI"}, true},
    // The enhancement layer has an IDR at AU 8, the base layer has none
    // before AU 16. Every picture stays in its partner's AU.
    {"el_extra_random_access", "independent random access",
     {"closed_b0_k16", "closed_b0_k8"}, 0, 24, 0, 0, 0, 0,
     {"IPPPPPPPP", "IPPPPPPPI"}, true},
    // The same with B pictures: the extra IDR also moves the enhancement
    // layer's pictures into other AUs.
    {"el_extra_random_access_reordered", "independent random access; reordered decode",
     {"closed_b3_k16", "closed_b3_k8"}, 0, 24, 0, 0, 0, 0,
     {"IPPPPPPPP", "IPPPPPPPI"}, false},
    // Decoding starts at source AU 8, where only the base layer has a
    // random-access picture. The enhancement layer's next one is at AU 16.
    {"start_at_base_only_random_access", "independent random access",
     {"closed_b0_k8", "closed_b0_k16"}, 8, 16, 0, 0, 0, 0,
     {"IPPPPPPPI", "PPPPPPPPI"}, true},
    // CRAs in the middle of continuous decoding: their leading pictures decode.
    {"open_gop_continuous", "leading pictures",
     {"open_b3_k8", "open_b3_k8"}, 0, 24, 0, 0, 0, 0,
     {"IPPPPCLLLP", "IPPPPCLLLP"}, true},
    // Decoding starts at a CRA both layers share: both skip its three RASL
    // pictures.
    {"open_gop_random_access", "leading pictures; independent random access",
     {"open_b3_k8", "open_b3_k8"}, 5, 20, 0, 0, 0, 0,
     {"CLLLP", "CLLLP"}, true},
    // The same start, but the enhancement layer's leading pictures are
    // decodable (an IDR with RADL): it outputs three pictures the base skips.
    {"leading_pictures_base_only_skips", "leading pictures",
     {"open_b3_k8", "radl_b3_k8"}, 5, 20, 0, 0, 0, 0,
     {"CLLLP", "IDDDP"}, true},
    // Ten AUs, then a seek to the IDR at source AU 16 while both decoders
    // still hold pictures.
    {"seek_mid_stream", "old frames after a seek",
     {"closed_b3_k8", "closed_b3_k8"}, 0, 18, 10, 16, 0, 0,
     {"IPPPPPPPIP", "IPPPPPPPIP"}, true},
    // The enhancement decoder runs eight frame workers and so returns its
    // pictures seven AUs after it is given them.
    {"el_decoder_late", "late layer",
     {"closed_b0_k8", "closed_b0_k8"}, 0, 24, 0, 0, 0, 8,
     {"IPPPPPPPI", "IPPPPPPPI"}, true},
    // Twenty workers: more than the pair window holds.
    {"el_decoder_beyond_window", "late layer",
     {"closed_b0_k8", "closed_b0_k8"}, 0, 32, 0, 0, 0, 20,
     {"IPPPPPPPI", "IPPPPPPPI"}, true},
    // Lose the last BL picture before an IDR, then the last EL picture
    // before the next IDR. No references are broken. Every AU still has
    // both layers, and the EL inherits the surviving BL picture's time.
    {"layer_drift", "picture loss with inherited timestamps",
     {"base_without_7", "enhancement_without_15"}, 0, 23, 0, 0, 0, 0,
     {"IPPPPPPIPPPPPPPI", "IPPPPPPPIPPPPPPI"}, false},
};
enum { CASES = sizeof(cases) / sizeof(cases[0]) };

static int source_au(const struct real_case *c, int k) {
  return c->seek_after && k >= c->seek_after ? c->seek_to + k - c->seek_after
                                             : c->first + k;
}

static struct fpm_scenario scenario_of(const struct real_case *c,
                                       const struct stream *const stream[FPM_LAYERS]) {
  struct fpm_scenario scenario = {.name = c->name, .covers = c->covers};
  bool same = true;
  if (c->count > FPM_MAX_AUS)
    die("case is longer than the matrix allows", c->name);
  for (int k = 0; k < c->count; k++) {
    int source = source_au(c, k);
    if (source >= stream[FPM_BL]->count || source >= stream[FPM_EL]->count)
      die("case reads past the end of a stream", c->name);
    const struct coded_au *bl = &stream[FPM_BL]->au[source],
                          *el = &stream[FPM_EL]->au[source];
    scenario.au[k] = (struct fpm_coded){
        bl->display, bl->type, el->display, el->type,
        c->flags | (c->seek_after && k == c->seek_after ? FPM_SEEK : 0)};
    same = same && bl->display == el->display;
  }
  for (int layer = 0; layer < FPM_LAYERS; layer++)
    for (int k = 0; c->shape[layer][k]; k++) {
      char type = layer ? scenario.au[k].el_type : scenario.au[k].bl_type;
      if (k >= c->count || type != c->shape[layer][k])
        die("the encoder did not produce the picture structure the case needs",
            c->name);
    }
  if (same != c->same_pictures)
    die("the layers' coded orders do not relate as the case needs", c->name);
  return scenario;
}

// --- one run against real decoders -----------------------------------------

// What rides through a decoder with each packet.
struct tag {
  uint64_t token;
  unsigned generation;
  int display;
  struct fpm_time time;
};

struct real_stats {
  unsigned frames[FPM_LAYERS];
  unsigned mislabelled;  // A picture came back with another packet's tag or time.
  unsigned stale;        // A picture from before a flush came back after it.
};

struct real_run {
  const struct fpm_policy *policy;
  void *state;
  struct fpm_sink sink;
  AVCodecContext *decoder[FPM_LAYERS];
  AVFrame *frame;
  struct real_stats stats;
};

static AVCodecContext *open_decoder(const struct stream *stream, int threads,
                                    bool explode) {
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  AVCodecContext *decoder = avcodec_alloc_context3(codec);
  if (!decoder)
    die("allocation", stream->name);
  decoder->extradata =
      av_mallocz((size_t)stream->extradata_size + AV_INPUT_BUFFER_PADDING_SIZE);
  if (!decoder->extradata)
    die("allocation", stream->name);
  memcpy(decoder->extradata, stream->extradata, (size_t)stream->extradata_size);
  decoder->extradata_size = stream->extradata_size;
  decoder->pkt_timebase = (AVRational){1, 1000};
  // As open_layer() in segment_decode_render.c: frame workers only.
  decoder->thread_count = threads;
  decoder->thread_type = FF_THREAD_FRAME;
  if (explode)
    decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
  decoder->flags |= AV_CODEC_FLAG_COPY_OPAQUE;
  if (avcodec_open2(decoder, codec, NULL) < 0)
    die("decoder open", stream->name);
  return decoder;
}

// How many packets a decoder takes before it returns its first picture when
// it decodes a stream from the start.
static unsigned packets_before_output(const struct stream *stream, int threads) {
  AVCodecContext *decoder = open_decoder(stream, threads, true);
  AVPacket *packet = av_packet_alloc();
  AVFrame *frame = av_frame_alloc();
  if (!packet || !frame)
    die("allocation", stream->name);
  unsigned sent = 0;
  while (sent < (unsigned)stream->count) {
    const struct coded_au *coded = &stream->au[sent++];
    if (av_new_packet(packet, coded->size) < 0)
      die("allocation", stream->name);
    memcpy(packet->data, coded->data, (size_t)coded->size);
    if (avcodec_send_packet(decoder, packet) < 0)
      die("a stream does not decode from its start", stream->name);
    av_packet_unref(packet);
    if (avcodec_receive_frame(decoder, frame) >= 0)
      break;
  }
  av_frame_free(&frame);
  av_packet_free(&packet);
  avcodec_free_context(&decoder);
  return sent;
}

// Which picture a decoded frame is, from its pixels alone.
static int picture_of(const AVFrame *frame) {
  if (frame->format != AV_PIX_FMT_YUV420P10LE || frame->width != PICTURE_SIZE ||
      frame->height != PICTURE_SIZE)
    die("decoded picture", "unexpected format or size");
  long sum = 0;
  for (int y = 0; y < PICTURE_SIZE; y++) {
    const uint8_t *row = frame->data[0] + (ptrdiff_t)y * frame->linesize[0];
    for (int x = 0; x < PICTURE_SIZE; x++)
      sum += row[2 * x] | row[2 * x + 1] << 8;
  }
  long mean = sum / (PICTURE_SIZE * PICTURE_SIZE);
  long picture = (mean - LUMA_BASE + LUMA_STEP / 2) / LUMA_STEP;
  long error = mean - (LUMA_BASE + LUMA_STEP * picture);
  if (picture < 0 || error > 3 || error < -3)
    die("decoded picture", "its pixels do not name a picture");
  return (int)picture;
}

static void receive(struct real_run *run, int layer) {
  for (;;) {
    int result = avcodec_receive_frame(run->decoder[layer], run->frame);
    if (result == AVERROR(EAGAIN) || result == AVERROR_EOF)
      return;
    if (result < 0) {
      fpm_refuse(&run->sink, FPM_REFUSED_OTHER, REAL_DECODER_RECEIVE);
      return;
    }
    AVFrame *decoded = run->frame;
    run->stats.frames[layer]++;
    struct fpm_frame frame = {
        .layer = layer,
        .key = (decoded->flags & AV_FRAME_FLAG_KEY) != 0,
        .time = {decoded->pts != AV_NOPTS_VALUE, 0, decoded->duration},
        .truth = picture_of(decoded),
        .generation = run->sink.generation};
    if (frame.time.known)
      frame.time.pts = decoded->pts;
    else
      frame.time.duration = 0;
    const struct tag *tag =
        decoded->opaque_ref ? (const void *)decoded->opaque_ref->data : NULL;
    if (!tag || tag->display != frame.truth || tag->time.known != frame.time.known ||
        (tag->time.known && (tag->time.pts != frame.time.pts ||
                             tag->time.duration != frame.time.duration))) {
      run->stats.mislabelled++;
    } else {
      frame.token = tag->token;
      frame.generation = tag->generation;
      if (tag->generation != run->sink.generation)
        run->stats.stale++;
    }
    bool corrupt = (decoded->flags & AV_FRAME_FLAG_CORRUPT) != 0;
    av_frame_unref(decoded);
    if (corrupt)
      fpm_refuse(&run->sink, FPM_REFUSED_OTHER, STRICT_FRAME);
    if (fpm_refused(&run->sink))
      return;
    run->policy->output(run->state, &frame, &run->sink);
  }
}

// fpm_run() of matrix.h with libavcodec in place of the decoder model.
static struct fpm_result real_run(const struct fpm_scenario *scenario,
                                  const struct real_case *c,
                                  const struct stream *const stream[FPM_LAYERS],
                                  const struct fpm_policy *policy, void *state,
                                  int threads, struct real_stats *stats) {
  struct real_run run = {.policy = policy,
                         .state = state,
                         .sink = {.result = {.first_exact_au = -1}},
                         .frame = av_frame_alloc()};
  AVPacket *packet = av_packet_alloc();
  if (!run.frame || !packet)
    die("allocation", c->name);
  for (int layer = 0; layer < FPM_LAYERS; layer++)
    run.decoder[layer] =
        open_decoder(stream[layer], layer && c->el_threads ? c->el_threads : threads,
                     policy->explode);
  struct fpm_parser parser[FPM_LAYERS] = {{.fresh = true}, {.fresh = true}};
  int anchor_poc[FPM_LAYERS] = {0, 0};
  policy->start(state);
  for (int k = 0; k < c->count && !fpm_refused(&run.sink); k++) {
    const struct fpm_coded *au = &scenario->au[k];
    int source = source_au(c, k);
    if (au->flags & FPM_SEEK) {
      for (int layer = 0; layer < FPM_LAYERS; layer++) {
        avcodec_flush_buffers(run.decoder[layer]);
        parser[layer].fresh = true;
      }
      policy->flush(state, &run.sink);
      run.sink.generation++;
      run.sink.aus = 0;
      run.sink.result.first_exact_au = -1;
    }
    struct fpm_time time = fpm_time_of(au->bl);
    if (au->flags & FPM_NO_TIME)
      time = (struct fpm_time){0};
    const char type[FPM_LAYERS] = {au->bl_type, au->el_type};
    const int display[FPM_LAYERS] = {au->bl, au->el};
    struct fpm_au_view view = {.ordinal = (unsigned)k};
    for (int layer = 0; layer < FPM_LAYERS; layer++) {
      bool fresh = parser[layer].fresh;
      view.layer[layer] = fpm_parse(
          &parser[layer], type[layer], display[layer],
          layer == FPM_EL && (au->flags & FPM_EL_NO_TIME) ? (struct fpm_time){0}
                                                          : time);
      // The order count the view reports is the bitstream's own, counted from
      // the layer's random-access start.
      const struct coded_au *coded = &stream[layer]->au[source];
      if (type[layer] == 'I' || (fresh && !parser[layer].fresh))
        anchor_poc[layer] = coded->poc;
      if (view.layer[layer].poc_known &&
          view.layer[layer].poc != coded->poc - anchor_poc[layer])
        die("picture order count disagrees with the bitstream", c->name);
    }
    uint64_t token[FPM_LAYERS] = {0, 0};
    policy->submit(state, &view, token, &run.sink);
    run.sink.aus++;
    for (int layer = 0; layer < FPM_LAYERS && !fpm_refused(&run.sink); layer++) {
      const struct coded_au *coded = &stream[layer]->au[source];
      struct fpm_time sent = view.layer[layer].time;
      if (av_new_packet(packet, coded->size) < 0)
        die("allocation", c->name);
      memcpy(packet->data, coded->data, (size_t)coded->size);
      packet->pts = sent.known ? sent.pts : AV_NOPTS_VALUE;
      packet->duration = sent.known ? sent.duration : 0;
      packet->opaque_ref = av_buffer_alloc(sizeof(struct tag));
      if (!packet->opaque_ref)
        die("allocation", c->name);
      if (!sent.known)
        sent = (struct fpm_time){0};
      *(struct tag *)packet->opaque_ref->data =
          (struct tag){token[layer], run.sink.generation, display[layer], sent};
      int result = avcodec_send_packet(run.decoder[layer], packet);
      av_packet_unref(packet);
      if (result < 0)
        fpm_refuse(&run.sink, FPM_REFUSED_OTHER, FPM_DECODER_REFUSED);
      else
        receive(&run, layer);
    }
  }
  for (int layer = 0; layer < FPM_LAYERS && !fpm_refused(&run.sink); layer++) {
    if (avcodec_send_packet(run.decoder[layer], NULL) < 0)
      fpm_refuse(&run.sink, FPM_REFUSED_OTHER, FPM_DECODER_REFUSED);
    else
      receive(&run, layer);
  }
  if (!fpm_refused(&run.sink))
    policy->drain(state, &run.sink);
  for (int layer = 0; layer < FPM_LAYERS; layer++)
    avcodec_free_context(&run.decoder[layer]);
  av_frame_free(&run.frame);
  av_packet_free(&packet);
  *stats = run.stats;
  return run.sink.result;
}

// --- expectations ----------------------------------------------------------

struct expected {
  unsigned exact, wrong, base_only;
  enum fpm_refusal refusal;
  const char *reason;
};

enum { STRICT, IDENTITY, IDENTITY_DEGRADE, RECOVERY, LENIENT, POLICIES };
#define OK(exact, wrong, base_only) {exact, wrong, base_only, FPM_NOT_REFUSED, NULL}
#define PAIRING(exact, reason) {exact, 0, 0, FPM_REFUSED_PAIRING, reason}
#define OTHER(exact, reason) {exact, 0, 0, FPM_REFUSED_OTHER, reason}

#define SAME(...) {{__VA_ARGS__}, {__VA_ARGS__}}

// Per case, in the order above: strict, identity, identity_degrade,
// described_recovery, lenient_control; for one frame worker per decoder, then
// for four. `exact`
// in a refused run counts the pairs made before the refusal.
static const struct expected expected[CASES][2][POLICIES] = {
    // aligned_reordered
    SAME(OK(22, 0, 0), OK(22, 0, 0), OK(22, 0, 0), OK(22, 0, 0), OK(22, 0, 0)),
    // el_coded_order_differs: the control pairs by the timestamps that ten
    // enhancement pictures inherited from another picture's AU.
    SAME(PAIRING(1, STRICT_MISMATCH), OK(16, 0, 0), OK(16, 0, 0), OK(16, 0, 0),
         OK(2, 10, 4)),
    // el_coded_order_differs_without_el_time
    SAME(OTHER(0, STRICT_SPLIT_TIME), OK(16, 0, 0), OK(16, 0, 0), OK(16, 0, 0),
         OK(16, 0, 0)),
    // el_without_time
    SAME(OTHER(0, STRICT_SPLIT_TIME), OK(12, 0, 0), OK(12, 0, 0), OK(12, 0, 0),
         OK(12, 0, 0)),
    // au_without_time
    SAME(OTHER(0, STRICT_AU_TIME), OTHER(0, IDENTITY_NO_BASE_TIME),
         OTHER(0, IDENTITY_NO_BASE_TIME), OTHER(0, IDENTITY_NO_BASE_TIME),
         OK(12, 0, 0)),
    // el_extra_random_access: timestamps prove what picture order cannot.
    SAME(OK(24, 0, 0), PAIRING(8, IDENTITY_NO_ANCHOR), OK(16, 0, 8), OK(24, 0, 0),
         OK(24, 0, 0)),
    // el_extra_random_access_reordered
    SAME(PAIRING(7, STRICT_MISMATCH), PAIRING(7, IDENTITY_NO_ANCHOR), OK(14, 0, 10),
         OK(15, 7, 2), OK(21, 2, 1)),
    // start_at_base_only_random_access: the helper's enhancement decoder
    // rejects the first packet it is given, which is not a pairing refusal.
    {{OTHER(0, FPM_DECODER_REFUSED), PAIRING(0, IDENTITY_NO_ANCHOR), OK(8, 0, 8),
      OK(8, 0, 8), OK(8, 0, 8)},
     {OTHER(0, FPM_DECODER_REFUSED), PAIRING(0, IDENTITY_NO_ANCHOR), OK(8, 0, 8),
      OK(0, 0, 16), OK(8, 0, 8)}},
    // open_gop_continuous
    SAME(OK(24, 0, 0), OK(24, 0, 0), OK(24, 0, 0), OK(24, 0, 0), OK(24, 0, 0)),
    // open_gop_random_access: three AUs of each layer are skipped.
    SAME(OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0)),
    // leading_pictures_base_only_skips
    SAME(PAIRING(0, STRICT_MISMATCH), PAIRING(0, IDENTITY_NO_PARTNER), OK(5, 0, 12),
         OK(17, 0, 0), OK(17, 0, 0)),
    // seek_mid_stream: the flush discards one held picture per layer, or
    // four with four workers.
    {{OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0), OK(17, 0, 0)},
     {OK(14, 0, 0), OK(14, 0, 0), OK(14, 0, 0), OK(14, 0, 0), OK(14, 0, 0)}},
    // el_decoder_late: a method that waits six base pictures gives up on an
    // enhancement decoder that is seven behind.
    {{OK(24, 0, 0), OK(24, 0, 0), OK(6, 0, 18), OK(0, 0, 24), OK(7, 0, 17)},
     {OK(24, 0, 0), OK(24, 0, 0), OK(23, 0, 1), OK(23, 0, 1), OK(24, 0, 0)}},
    // el_decoder_beyond_window
    {{PAIRING(0, STRICT_CAPACITY), PAIRING(0, STRICT_CAPACITY), OK(6, 0, 26),
      OK(0, 0, 32), OK(7, 0, 25)},
     {PAIRING(0, STRICT_CAPACITY), PAIRING(0, STRICT_CAPACITY), OK(6, 0, 26),
      OK(6, 0, 26), OK(7, 0, 25)}},
    // layer_drift: the shipped rule accepts eight wrong pictures between
    // the two losses. Keep this counterexample visible until the rule changes.
    SAME(OK(15, 8, 0), PAIRING(7, IDENTITY_NO_ANCHOR), OK(15, 0, 8),
         OK(15, 8, 0), OK(15, 8, 0)),
};

static int failures;

static void check(bool ok, const char *name, int threads, const char *policy,
                  const char *what, long observed, long wanted) {
  if (ok)
    return;
  fprintf(stderr, "%s / %d workers / %s: %s is %ld, expected %ld\n", name, threads,
          policy, what, observed, wanted);
  failures++;
}

static const char *refusal_name(enum fpm_refusal refusal) {
  return refusal == FPM_REFUSED_PAIRING ? "pairing"
         : refusal == FPM_REFUSED_OTHER ? "other"
                                        : "none";
}

static bool same_reason(const char *a, const char *b) {
  return (!a && !b) || (a && b && !strcmp(a, b));
}

// Keep the original POC and encoded luma of every survivor. Drop only
// the last picture of a closed group so both decoders still run cleanly.
static struct stream omit_before_idr(struct stream stream, int index) {
  if (index < 1 || index + 1 >= stream.count || stream.au[index + 1].type != 'I')
    die("expected a picture just before an IDR", stream.name);
  stream.count--;
  for (int k = index; k < stream.count; k++)
    stream.au[k] = stream.au[k + 1];
  return stream;
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: test_real_decoders STREAM_DIR\n");
    return 2;
  }
  // The decoders report every packet they refuse; the outcome is checked here.
  av_log_set_level(AV_LOG_FATAL);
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
  static const char *const names[] = {"closed_b3_k8",  "closed_b0_k8", "closed_b0_k16",
                                      "closed_b3_k16", "radl_b3_k8",   "open_b3_k8"};
  enum { CLOSED_B0_K8 = 1, STREAMS = sizeof(names) / sizeof(names[0]) };
  enum { BASE_GAP = STREAMS, ENHANCEMENT_GAP, ALL_STREAMS };
  static struct stream streams[ALL_STREAMS];
  for (int i = 0; i < STREAMS; i++)
    streams[i] = load(argv[1], names[i]);
  streams[BASE_GAP] = omit_before_idr(streams[CLOSED_B0_K8], 7);
  streams[BASE_GAP].name = "base_without_7";
  streams[ENHANCEMENT_GAP] = omit_before_idr(streams[CLOSED_B0_K8], 15);
  streams[ENHANCEMENT_GAP].name = "enhancement_without_15";
  // The helper's own counts: one with a GPU decoder, four in software.
  static const int worker_counts[2] = {1, 4};
  unsigned control_wrong = 0;
  for (int i = 0; i < CASES; i++) {
    const struct real_case *c = &cases[i];
    const struct stream *stream[FPM_LAYERS] = {NULL, NULL};
    for (int layer = 0; layer < FPM_LAYERS; layer++)
      for (int s = 0; s < ALL_STREAMS; s++)
        if (!strcmp(c->stream[layer], streams[s].name))
          stream[layer] = &streams[s];
    if (!stream[FPM_BL] || !stream[FPM_EL])
      die("unknown stream", c->name);
    struct fpm_scenario scenario = scenario_of(c, stream);
    for (size_t w = 0; w < sizeof(worker_counts) / sizeof(worker_counts[0]); w++) {
      int threads = worker_counts[w];
      for (int p = 0; p < POLICIES; p++) {
        const char *policy = runs[p].policy->name;
        struct real_stats stats;
        struct fpm_result real = real_run(&scenario, c, stream, runs[p].policy,
                                          runs[p].state, threads, &stats);
        // The model's decoder holds back as many pictures as libavcodec does
        // with one worker, and returns them one packet later per extra worker.
        int delay[FPM_LAYERS];
        for (int layer = 0; layer < FPM_LAYERS; layer++) {
          int workers = layer && c->el_threads ? c->el_threads : threads;
          unsigned alone = packets_before_output(stream[layer], 1);
          scenario.reorder[layer] = (int)alone - 1;
          delay[layer] = workers - 1;
          check(packets_before_output(stream[layer], workers) ==
                    alone + (unsigned)workers - 1,
                c->name, workers, policy, "packets before the first picture",
                packets_before_output(stream[layer], workers),
                alone + (unsigned)workers - 1);
        }
        struct fpm_result model =
            fpm_run_delayed(&scenario, delay, runs[p].policy, runs[p].state);
        bool agrees = model.exact == real.exact && model.wrong == real.wrong &&
                      model.base_only == real.base_only &&
                      model.refusal == real.refusal &&
                      same_reason(model.reason, real.reason) &&
                      model.first_exact_au == real.first_exact_au &&
                      model.peak_live == real.peak_live;
        printf("{\"kind\":\"real_run\",\"case\":\"%s\",\"covers\":\"%s\",\"bl\":\"%s\","
               "\"el\":\"%s\",\"workers\":%d,\"el_workers\":%d,\"policy\":\"%s\","
               "\"aus\":%d,\"exact_pairs\":%u,\"wrong_pairs\":%u,\"base_only\":%u,"
               "\"dropped_el\":%u,\"stale_dropped\":%u,\"refusal\":\"%s\","
               "\"reason\":\"%s\",\"first_exact_pair_au\":%d,\"peak_live_frames\":%u,"
               "\"bl_frames\":%u,\"el_frames\":%u,\"mislabelled_frames\":%u,"
               "\"frames_from_before_a_flush\":%u,\"model_agrees\":%s,"
               "\"model_first_exact_pair_au\":%d,\"model_peak_live_frames\":%u}\n",
               c->name, c->covers, c->stream[FPM_BL], c->stream[FPM_EL], threads,
               c->el_threads ? c->el_threads : threads, policy, c->count, real.exact,
               real.wrong, real.base_only, real.dropped_el, real.stale_dropped,
               refusal_name(real.refusal), real.reason ? real.reason : "",
               real.first_exact_au, real.peak_live, stats.frames[FPM_BL],
               stats.frames[FPM_EL], stats.mislabelled, stats.stale,
               agrees ? "true" : "false", model.first_exact_au, model.peak_live);
        // The decoder returned every picture with the tag and the timestamps
        // of the packet that held it, and nothing from before a flush.
        check(stats.mislabelled == 0, c->name, threads, policy, "mislabelled frames",
              stats.mislabelled, 0);
        check(stats.stale == 0, c->name, threads, policy,
              "frames from before a flush", stats.stale, 0);
        check(agrees, c->name, threads, policy, "agreement with the model", agrees, 1);
        const struct expected *e = &expected[i][w][p];
        check(real.exact == e->exact, c->name, threads, policy, "exact pairs",
              real.exact, e->exact);
        check(real.wrong == e->wrong, c->name, threads, policy, "wrong pairs",
              real.wrong, e->wrong);
        check(real.base_only == e->base_only, c->name, threads, policy,
              "base-only frames", real.base_only, e->base_only);
        check(real.refusal == e->refusal, c->name, threads, policy, "refusal class",
              real.refusal, e->refusal);
        if (!same_reason(real.reason, e->reason)) {
          fprintf(stderr, "%s / %d workers / %s: refused for \"%s\", expected \"%s\"\n",
                  c->name, threads, policy, real.reason ? real.reason : "",
                  e->reason ? e->reason : "");
          failures++;
        }
        if (p == IDENTITY || p == STRICT) {
          if (p == IDENTITY || strcmp(c->name, "layer_drift"))
            check(real.wrong == 0, c->name, threads, policy, "wrong pairs", real.wrong, 0);
          check(real.base_only == 0, c->name, threads, policy, "base-only frames",
                real.base_only, 0);
        }
        if (p == IDENTITY_DEGRADE)
          check(real.wrong == 0, c->name, threads, policy, "wrong pairs", real.wrong, 0);
        if (p == LENIENT)
          control_wrong += real.wrong;
      }
    }
  }
  check(control_wrong > 0, "all cases", 0, lenient_policy.name, "wrong pairs",
        control_wrong, 1);
  return failures ? 1 : 0;
}

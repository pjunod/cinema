// SPDX-License-Identifier: Apache-2.0
// Reads a Dolby Vision source whose base layer (BL) and enhancement layer
// (EL) are separate streams, and returns decoded pairs in presentation order.
//
// One demuxer, two decoders. See README.md for the rules and what is not
// covered. Nothing ships this: the helper still reads one stream.
#ifndef PLURX_TWO_TRACK_READER_H
#define PLURX_TWO_TRACK_READER_H
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/buffer.h>
#include <libavutil/dovi_meta.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum { TTR_BL, TTR_EL, TTR_LAYERS };
enum {
  TTR_WINDOW = 16,          // decoded pictures one layer may hold for its partner
  TTR_LOOK_BACK_SECONDS = 30,
  TTR_SCAN_PACKETS = 65536,  // packets one seek may read, over all its attempts
  TTR_THREADS = 8,          // more would hold back more pictures than the window
  TTR_PACKET_BYTES = 16 * 1024 * 1024,
};

enum ttr_status {
  TTR_OK = 0,
  TTR_END = 1,            // every picture was paired and returned
  TTR_ASSOCIATION = 3,    // which streams are the layers is not established
  TTR_PAIRING = 4,        // the layers' pictures do not correspond
  TTR_SEEK = 5,           // no decodable start for both layers
  TTR_FAILED = 6,         // I/O, decoder or allocation failure
};

// Travels with each packet through the decoder's reordering.
struct ttr_tag {
  uint64_t generation;
  int64_t sequence;  // coded video sequence: changes where picture order resets
  int poc;
  bool rpu;  // the access unit carries one, whatever the decoder made of it
};

struct ttr_queue {
  AVFrame *frame[TTR_WINDOW];
  int count;
};

struct ttr_start {
  bool found;
  int64_t pts, pos;
};

struct ttr_reader {
  AVFormatContext *input;
  AVPacket *packet;
  AVFrame *frame;
  AVStream *stream[TTR_LAYERS];
  AVCodecContext *decoder[TTR_LAYERS], *parse[TTR_LAYERS];
  AVCodecParserContext *parser[TTR_LAYERS];
  struct ttr_queue queue[TTR_LAYERS];
  struct ttr_start start[TTR_LAYERS];
  bool started[TTR_LAYERS], draining, drained, positioned, targeted;
  uint64_t generation;
  int64_t sequence[TTR_LAYERS], last_output[TTR_LAYERS];
  int64_t target;  // in the BL stream's time base
  AVRational look_back;  // seconds a seek may start before its target
  AVFrame *held[TTR_LAYERS];
  bool have_last;
  struct ttr_tag last_pair[TTR_LAYERS];
  const char *reason;
  enum ttr_status refused;  // holds until the next seek
  // Measurements since the last seek.
  int seek_attempts, scanned, packets, first_pair_packets, peak_frames;
};

static enum ttr_status ttr_refuse(struct ttr_reader *r, enum ttr_status status,
                                  const char *reason) {
  r->reason = reason;
  r->refused = status;
  return status;
}

// --- association -----------------------------------------------------------

static const AVDOVIDecoderConfigurationRecord *ttr_config(const AVStream *stream) {
  const AVPacketSideData *side = av_packet_side_data_get(
      stream->codecpar->coded_side_data, stream->codecpar->nb_coded_side_data,
      AV_PKT_DATA_DOVI_CONF);
  return side && side->size >= sizeof(AVDOVIDecoderConfigurationRecord)
             ? (const void *)side->data : NULL;
}

static bool ttr_picture_stream(const AVStream *stream) {
  return stream->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
         !(stream->disposition & AV_DISPOSITION_ATTACHED_PIC);
}

// The streams of a two-stream Dolby Vision group. libavformat 63.16 moved
// them from streams[] to entries[]; the helper's pinned revision predates it.
static bool ttr_group(const AVStreamGroup *group, AVStream *pair[2]) {
  if (group->type != AV_STREAM_GROUP_PARAMS_DOLBY_VISION)
    return false;
#ifdef FF_API_STREAM_GROUP_ENTRIES
  if (group->nb_entries != 2)
    return false;
  for (int k = 0; k < 2; k++) {
    if (group->entries[k]->type != AV_STREAM_GROUP_ENTRY_STREAM)
      return false;
    pair[k] = group->entries[k]->stream;
  }
#else
  if (group->nb_streams != 2)
    return false;
  pair[0] = group->streams[0];
  pair[1] = group->streams[1];
#endif
  return true;
}

// The enhancement stream names itself in its own configuration record. Real
// Matroska files often declare a base layer in that record too, so the record
// cannot tell the track from an ordinary single-track source. The access units
// can: ttr_send refuses a layer that carries another one inside. The
// base is the stream the container ties to it (an MP4 track reference or a
// transport-stream dependency). Matroska records no such tie, so there the
// demuxer's group is only its guess: the base must be the only other video.
static enum ttr_status ttr_associate(struct ttr_reader *r) {
  AVStream *base = NULL, *enhancement = NULL;
  int bases = 0, enhancements = 0;
  for (unsigned i = 0; i < r->input->nb_streams; i++) {
    AVStream *stream = r->input->streams[i];
    if (!ttr_picture_stream(stream))
      continue;
    const AVDOVIDecoderConfigurationRecord *config = ttr_config(stream);
    if (config && config->dv_profile == 7 && config->el_present_flag) {
      enhancement = stream;
      enhancements++;
    } else {
      base = stream;
      bases++;
    }
  }
  if (enhancements != 1)
    return ttr_refuse(r, TTR_ASSOCIATION, enhancements
                          ? "more than one enhancement stream"
                          : "no stream declares a separate enhancement layer");
  bool signalled = !strstr(r->input->iformat->name, "matroska");
  if (signalled) {
    AVStream *tied = NULL;
    int groups = 0;
    for (unsigned i = 0; i < r->input->nb_stream_groups; i++) {
      AVStream *pair[2];
      if (!ttr_group(r->input->stream_groups[i], pair))
        continue;
      for (int k = 0; k < 2; k++)
        if (pair[k] == enhancement) {
          tied = pair[1 - k];
          groups++;
        }
    }
    if (groups != 1)
      return ttr_refuse(r, TTR_ASSOCIATION, "container ties no single base to the enhancement stream");
    base = tied;
  } else if (bases != 1) {
    return ttr_refuse(r, TTR_ASSOCIATION, bases ? "more than one candidate base stream"
                                                : "no base stream beside the enhancement stream");
  }
  const AVDOVIDecoderConfigurationRecord *bl = ttr_config(base);
  const AVCodecParameters *b = base->codecpar, *e = enhancement->codecpar;
  if (bl && (bl->dv_profile != 7 || !bl->bl_present_flag))
    return ttr_refuse(r, TTR_ASSOCIATION, "base stream declares another Dolby Vision profile");
  if (b->codec_id != AV_CODEC_ID_HEVC || e->codec_id != AV_CODEC_ID_HEVC ||
      !((b->width == e->width && b->height == e->height) ||
        (b->width == 2 * e->width && b->height == 2 * e->height)))
    return ttr_refuse(r, TTR_ASSOCIATION, "layer codecs or rasters do not match");
  r->stream[TTR_BL] = base;
  r->stream[TTR_EL] = enhancement;
  return TTR_OK;
}

static bool ttr_transport(const struct ttr_reader *r) {
  return !strcmp(r->input->iformat->name, "mpegts");
}

// A transport stream's descriptor may set the bits behind the compatibility ID
// to ones, as reserved bits are. libavformat reads two of them as extended
// metadata compression, which Profile 7 does not have, and the strict decoder
// then drops every RPU. The RPU's own checks stay in force.
static void ttr_reserved_bits(const struct ttr_reader *r, AVCodecContext *decoder) {
  const AVPacketSideData *side = av_packet_side_data_get(
      decoder->coded_side_data, decoder->nb_coded_side_data, AV_PKT_DATA_DOVI_CONF);
  if (!ttr_transport(r) || !side || side->size < sizeof(AVDOVIDecoderConfigurationRecord))
    return;
  AVDOVIDecoderConfigurationRecord *config = (void *)side->data;
  if (config->dv_profile == 7 && config->dv_md_compression == AV_DOVI_COMPRESSION_EXTENDED)
    config->dv_md_compression = AV_DOVI_COMPRESSION_NONE;
}

// --- open and close --------------------------------------------------------

static void ttr_clear(struct ttr_reader *r) {
  for (int k = 0; k < TTR_LAYERS; k++) {
    for (int i = 0; i < r->queue[k].count; i++)
      av_frame_free(&r->queue[k].frame[i]);
    r->queue[k].count = 0;
    av_frame_free(&r->held[k]);
  }
}

static void ttr_close(struct ttr_reader *r) {
  ttr_clear(r);
  for (int k = 0; k < TTR_LAYERS; k++) {
    av_parser_close(r->parser[k]);
    avcodec_free_context(&r->parse[k]);
    avcodec_free_context(&r->decoder[k]);
  }
  av_packet_free(&r->packet);
  av_frame_free(&r->frame);
  avformat_close_input(&r->input);
}

static enum ttr_status ttr_open(struct ttr_reader *r, const char *path, int threads) {
  memset(r, 0, sizeof(*r));
  r->look_back = (AVRational){TTR_LOOK_BACK_SECONDS, 1};
  // The helper's discovery bounds.
  if (!(r->input = avformat_alloc_context()))
    return ttr_refuse(r, TTR_FAILED, "source allocation");
  r->input->probesize = 1024 * 1024;
  r->input->max_analyze_duration = AV_TIME_BASE;
  if (avformat_open_input(&r->input, path, NULL, NULL) < 0 ||
      avformat_find_stream_info(r->input, NULL) < 0)
    return ttr_refuse(r, TTR_FAILED, "source open");
  enum ttr_status status = ttr_associate(r);
  if (status)
    return status;
  for (unsigned i = 0; i < r->input->nb_streams; i++)
    if (r->input->streams[i] != r->stream[TTR_BL] && r->input->streams[i] != r->stream[TTR_EL])
      r->input->streams[i]->discard = AVDISCARD_ALL;
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  r->packet = av_packet_alloc();
  r->frame = av_frame_alloc();
  if (!codec || !r->packet || !r->frame)
    return ttr_refuse(r, TTR_FAILED, "decoder allocation");
  for (int k = 0; k < TTR_LAYERS; k++) {
    AVCodecContext *decoder = r->decoder[k] = avcodec_alloc_context3(codec);
    r->parse[k] = avcodec_alloc_context3(codec);
    if (!decoder || !r->parse[k] ||
        avcodec_parameters_to_context(decoder, r->stream[k]->codecpar) < 0 ||
        avcodec_parameters_to_context(r->parse[k], r->stream[k]->codecpar) < 0)
      return ttr_refuse(r, TTR_FAILED, "decoder parameters");
    ttr_reserved_bits(r, decoder);
    decoder->pkt_timebase = r->stream[k]->time_base;
    decoder->thread_count = threads > TTR_THREADS ? TTR_THREADS : threads;
    decoder->thread_type = FF_THREAD_FRAME;
    decoder->flags |= AV_CODEC_FLAG_COPY_OPAQUE;
    decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
    if (avcodec_open2(decoder, codec, NULL) < 0)
      return ttr_refuse(r, TTR_FAILED, "decoder open");
  }
  return TTR_OK;
}

// --- seek ------------------------------------------------------------------

static int ttr_layer(const struct ttr_reader *r, const AVPacket *packet) {
  return packet->stream_index == r->stream[TTR_BL]->index   ? TTR_BL
         : packet->stream_index == r->stream[TTR_EL]->index ? TTR_EL : -1;
}

// Reads forward from the demuxer's position and records each layer's last
// random-access picture at or before the target. No picture that follows a
// random-access picture in decode order may precede an earlier one in
// output, so a layer is settled once one of its pictures lies past the target.
//
// Only a picture inside the look-back is a start. Reading may begin up to one
// more look-back before it, because a demuxer lands where it can. A track the
// cues leave out can send its seek to the start of the file, and a position
// that early is no candidate: the scan ends there with nothing found.
static enum ttr_status ttr_scan(struct ttr_reader *r, int64_t limit, int64_t *earliest) {
  bool past[TTR_LAYERS] = {false, false};
  memset(r->start, 0, sizeof(r->start));
  *earliest = INT64_MAX;
  int result = 0;
  int64_t floor = limit - (r->target - limit);
  while (!(past[TTR_BL] && past[TTR_EL])) {
    if (r->scanned++ == TTR_SCAN_PACKETS)
      return ttr_refuse(r, TTR_SEEK, "packet budget spent before both layers showed a start");
    result = av_read_frame(r->input, r->packet);
    if (result < 0)
      break;
    int layer = ttr_layer(r, r->packet);
    if (layer >= 0) {
      const AVPacket *p = r->packet;
      if (p->pts == AV_NOPTS_VALUE) {
        av_packet_unref(r->packet);
        return ttr_refuse(r, TTR_SEEK, "packet without a presentation time");
      }
      int64_t at = av_rescale_q_rnd(p->pts, r->stream[layer]->time_base,
                                    r->stream[TTR_BL]->time_base, AV_ROUND_DOWN);
      if (at < floor) {
        memset(r->start, 0, sizeof(r->start));
        *earliest = INT64_MAX;
        av_packet_unref(r->packet);
        return TTR_OK;
      }
      int order = av_compare_ts(p->pts, r->stream[layer]->time_base, r->target,
                                r->stream[TTR_BL]->time_base);
      if (order > 0)
        past[layer] = true;
      else if (at >= limit && p->flags & AV_PKT_FLAG_KEY)
        r->start[layer] = (struct ttr_start){true, p->pts, p->pos};
      if (at < *earliest)
        *earliest = at;
    }
    av_packet_unref(r->packet);
  }
  if (result < 0 && result != AVERROR_EOF)
    return ttr_refuse(r, TTR_FAILED, "seek read");
  return TTR_OK;
}

static int ttr_demux_seek(struct ttr_reader *r, int layer, int64_t at) {
  AVStream *stream = r->stream[layer];
  int64_t ts = av_rescale_q_rnd(at, r->stream[TTR_BL]->time_base, stream->time_base,
                                AV_ROUND_DOWN);
  return avformat_seek_file(r->input, stream->index, INT64_MIN, ts, ts, AVSEEK_FLAG_BACKWARD);
}

static enum ttr_status ttr_reset(struct ttr_reader *r) {
  ttr_clear(r);
  r->generation++;
  for (int k = 0; k < TTR_LAYERS; k++) {
    avcodec_flush_buffers(r->decoder[k]);
    av_parser_close(r->parser[k]);
    r->parser[k] = av_parser_init(AV_CODEC_ID_HEVC);
    if (!r->parser[k])
      return ttr_refuse(r, TTR_FAILED, "HEVC parser");
    r->parser[k]->flags |= PARSER_FLAG_COMPLETE_FRAMES;
    r->started[k] = false;
    r->sequence[k] = 0;
    r->last_output[k] = AV_NOPTS_VALUE;
  }
  r->refused = TTR_OK;
  r->draining = r->drained = r->have_last = false;
  r->packets = r->first_pair_packets = r->peak_frames = 0;
  return TTR_OK;
}

static enum ttr_status ttr_try(struct ttr_reader *r, int layer, int64_t at, int64_t limit,
                               int64_t *earliest) {
  *earliest = INT64_MAX;
  if (ttr_demux_seek(r, layer, at) < 0)
    return TTR_OK;
  r->seek_attempts++;
  enum ttr_status status = ttr_scan(r, limit, earliest);
  if (status || !r->start[TTR_BL].found || !r->start[TTR_EL].found)
    return status;
  if (ttr_demux_seek(r, layer, at) < 0)
    return ttr_refuse(r, TTR_FAILED, "repeat of a proven seek");
  r->positioned = true;
  return TTR_OK;
}

// A demuxer seek positions one stream and may drop the other's packets that
// precede it, in the same cluster as well as in an earlier one. So no seek
// point is trusted: each is read forward until it has shown a random-access
// picture at or before the target in both layers, and one that has not is
// replaced by an earlier one.
static enum ttr_status ttr_seek(struct ttr_reader *r, struct AVRational target) {
  r->positioned = false;
  r->seek_attempts = r->scanned = 0;
  enum ttr_status status = ttr_reset(r);
  if (status)
    return status;
  AVRational clock = r->stream[TTR_BL]->time_base;
  r->target = av_rescale_q_rnd(target.num, (AVRational){1, target.den}, clock, AV_ROUND_DOWN);
  r->targeted = true;
  int64_t limit = r->target - av_rescale_q(r->look_back.num, (AVRational){1, r->look_back.den}, clock);
  // A demuxer may seek by decode time, or land on any packet, so the pictures an
  // attempt shows do not say how far back the next must go. Each goes twice as
  // far as the last. The final one starts half a look-back before the limit, as
  // a seek to the limit's own time can land behind a keyframe there.
  int64_t at = r->target, step = av_rescale_q(1, (AVRational){1, 1}, clock);
  for (;;) {
    int64_t earliest = at;
    for (int layer = 0; layer < TTR_LAYERS; layer++) {
      int64_t seen;
      if ((status = ttr_try(r, layer, at, limit, &seen)) || r->positioned)
        return status;
      if (seen < earliest)
        earliest = seen;
    }
    if (at < limit)
      break;
    at = at > limit && earliest - step > limit ? earliest - step
         : at > limit                          ? limit
                                               : limit - (r->target - limit) / 2 - 1;
    step *= 2;
  }
  return ttr_refuse(r, TTR_SEEK, "no random-access picture at or before the target in both layers");
}

// --- decode ----------------------------------------------------------------

static const struct ttr_tag *ttr_tag_of(const AVFrame *frame) {
  return frame->opaque_ref && frame->opaque_ref->size == sizeof(struct ttr_tag)
             ? (const void *)frame->opaque_ref->data : NULL;
}

// Pictures before both layers can be decoded are preroll without a partner.
static bool ttr_preroll(const struct ttr_reader *r, int layer, int64_t pts) {
  int other = 1 - layer;
  return r->targeted && av_compare_ts(pts, r->stream[layer]->time_base, r->start[other].pts,
                                      r->stream[other]->time_base) < 0;
}

static enum ttr_status ttr_receive(struct ttr_reader *r, int layer) {
  struct ttr_queue *queue = &r->queue[layer];
  int result;
  while ((result = avcodec_receive_frame(r->decoder[layer], r->frame)) >= 0) {
    AVFrame *frame = r->frame;
    const struct ttr_tag *tag = ttr_tag_of(frame);
    if (!tag || tag->generation != r->generation)
      return ttr_refuse(r, TTR_FAILED, "decoded picture from another seek");
    if (frame->flags & AV_FRAME_FLAG_CORRUPT)
      return ttr_refuse(r, TTR_FAILED, "corrupt decoded picture");
    // The decoder outputs in picture order, so a layer whose times do not
    // rise with it has a timestamp on the wrong picture.
    if (frame->pts == AV_NOPTS_VALUE ||
        (r->last_output[layer] != AV_NOPTS_VALUE && frame->pts <= r->last_output[layer]))
      return ttr_refuse(r, TTR_PAIRING, "presentation times contradict picture order");
    r->last_output[layer] = frame->pts;
    if (ttr_preroll(r, layer, frame->pts)) {
      av_frame_unref(frame);
      continue;
    }
    if (queue->count == TTR_WINDOW)
      return ttr_refuse(r, TTR_PAIRING, "pair window capacity");
    if (!(queue->frame[queue->count] = av_frame_alloc()))
      return ttr_refuse(r, TTR_FAILED, "picture allocation");
    av_frame_move_ref(queue->frame[queue->count++], frame);
    int live = r->queue[TTR_BL].count + r->queue[TTR_EL].count;
    if (live > r->peak_frames)
      r->peak_frames = live;
  }
  if (result != AVERROR(EAGAIN) && result != AVERROR_EOF)
    return ttr_refuse(r, TTR_FAILED, "decoder receive");
  return TTR_OK;
}

struct ttr_units {
  bool idr, wrapped_layer, rpu;
};

static struct ttr_units ttr_inspect(const AVPacket *packet, const AVCodecParameters *parameters) {
  struct ttr_units units = {false, false, false};
  bool sliced = false;
  bool prefixed = parameters->extradata_size >= 23 && parameters->extradata[0] == 1;
  int length_size = prefixed ? (parameters->extradata[21] & 3) + 1 : 0;
  for (int i = 0; i + 4 < packet->size;) {
    int start = i;
    if (prefixed) {
      uint32_t size = 0;
      for (int k = 0; k < length_size; k++)
        size = size << 8 | packet->data[i + k];
      start = i + length_size;
      if (!size || size > (uint32_t)(packet->size - start))
        return units;
      i = start + (int)size;
    } else {
      if (packet->data[i] || packet->data[i + 1] || packet->data[i + 2] != 1) {
        i++;
        continue;
      }
      start = i += 3;
    }
    int type = packet->data[start] >> 1 & 63;
    if (type < 32 && !sliced) {
      sliced = true;
      units.idr = type == 19 || type == 20;
    }
    // A single track carries the other layer's units as unspecified type 63.
    units.wrapped_layer |= type == 63;
    units.rpu |= type == 62;
  }
  return units;
}

static enum ttr_status ttr_send(struct ttr_reader *r, int layer) {
  AVPacket *packet = r->packet;
  if (packet->pts == AV_NOPTS_VALUE)
    return ttr_refuse(r, TTR_PAIRING, "packet without a presentation time");
  // The decoder conceals a transport stream's lost packets without a word.
  if (packet->flags & AV_PKT_FLAG_CORRUPT)
    return ttr_refuse(r, TTR_FAILED, "damaged packet");
  if (packet->size <= 0 || packet->size > TTR_PACKET_BYTES)
    return ttr_refuse(r, TTR_FAILED, "packet size");
  uint8_t *parsed;
  int parsed_size;
  av_parser_parse2(r->parser[layer], r->parse[layer], &parsed, &parsed_size, packet->data,
                   packet->size, packet->pts, packet->dts, packet->pos);
  struct ttr_units units = ttr_inspect(packet, r->stream[layer]->codecpar);
  if (units.wrapped_layer)
    return ttr_refuse(r, TTR_ASSOCIATION, "a layer's access units carry both layers");
  if (units.idr)
    r->sequence[layer]++;
  av_buffer_unref(&packet->opaque_ref);
  if (!(packet->opaque_ref = av_buffer_alloc(sizeof(struct ttr_tag))))
    return ttr_refuse(r, TTR_FAILED, "packet identity");
  *(struct ttr_tag *)packet->opaque_ref->data = (struct ttr_tag){
      r->generation, r->sequence[layer], r->parser[layer]->output_picture_number,
      units.rpu};
  if (avcodec_send_packet(r->decoder[layer], packet) < 0)
    return ttr_refuse(r, TTR_FAILED, "decoder send");
  return ttr_receive(r, layer);
}

static enum ttr_status ttr_read(struct ttr_reader *r) {
  int result = av_read_frame(r->input, r->packet);
  if (result == AVERROR_EOF) {
    r->draining = true;
    for (int k = 0; k < TTR_LAYERS; k++) {
      if (r->targeted && !r->started[k])
        return ttr_refuse(r, TTR_FAILED, "proven random-access picture not read again");
      if (avcodec_send_packet(r->decoder[k], NULL) < 0)
        return ttr_refuse(r, TTR_FAILED, "decoder drain");
      enum ttr_status status = ttr_receive(r, k);
      if (status)
        return status;
    }
    r->drained = true;
    return TTR_OK;
  }
  if (result < 0)
    return ttr_refuse(r, TTR_FAILED, "source read");
  r->packets++;
  enum ttr_status status = TTR_OK;
  int layer = ttr_layer(r, r->packet);
  if (layer >= 0) {
    if (!r->started[layer])
      r->started[layer] = !r->targeted || (r->packet->pts == r->start[layer].pts &&
                                           r->packet->pos == r->start[layer].pos);
    if (r->started[layer])
      status = ttr_send(r, layer);
  }
  av_packet_unref(r->packet);
  return status;
}

// --- pairs -----------------------------------------------------------------

static bool ttr_has_rpu(const AVFrame *frame) {
  return av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_RPU_BUFFER) != NULL;
}

static enum ttr_status ttr_match(struct ttr_reader *r, AVFrame *pair[TTR_LAYERS]) {
  AVFrame *bl = r->queue[TTR_BL].frame[0], *el = r->queue[TTR_EL].frame[0];
  AVRational b = r->stream[TTR_BL]->time_base, e = r->stream[TTR_EL]->time_base;
  if (av_compare_ts(bl->pts, b, el->pts, e))
    return ttr_refuse(r, TTR_PAIRING, "a picture has no partner at its presentation time");
  if (bl->duration <= 0 || el->duration <= 0 || av_compare_ts(bl->duration, b, el->duration, e))
    return ttr_refuse(r, TTR_PAIRING, "paired pictures disagree on duration");
  struct ttr_tag tag[TTR_LAYERS] = {*ttr_tag_of(bl), *ttr_tag_of(el)};
  // Equal times are the container's claim. Within a stretch where neither
  // layer's picture order resets, both must also advance by the same count.
  if (r->have_last && tag[TTR_BL].sequence == r->last_pair[TTR_BL].sequence &&
      tag[TTR_EL].sequence == r->last_pair[TTR_EL].sequence &&
      tag[TTR_BL].poc - r->last_pair[TTR_BL].poc != tag[TTR_EL].poc - r->last_pair[TTR_EL].poc)
    return ttr_refuse(r, TTR_PAIRING, "layers advance by different picture counts");
  if ((tag[TTR_BL].rpu && !ttr_has_rpu(bl)) || (tag[TTR_EL].rpu && !ttr_has_rpu(el)))
    return ttr_refuse(r, TTR_PAIRING, "the decoder rejected a picture's metadata");
  if (ttr_has_rpu(bl) == ttr_has_rpu(el))
    return ttr_refuse(r, TTR_PAIRING, "a pair needs exactly one picture's metadata");
  memcpy(r->last_pair, tag, sizeof(tag));
  r->have_last = true;
  for (int k = 0; k < TTR_LAYERS; k++) {
    struct ttr_queue *queue = &r->queue[k];
    pair[k] = queue->frame[0];
    memmove(queue->frame, queue->frame + 1, (size_t)--queue->count * sizeof(queue->frame[0]));
  }
  return TTR_OK;
}

static enum ttr_status ttr_next_pair(struct ttr_reader *r, AVFrame *pair[TTR_LAYERS]) {
  enum ttr_status status;
  while (!r->queue[TTR_BL].count || !r->queue[TTR_EL].count) {
    if (r->drained)
      return r->queue[TTR_BL].count || r->queue[TTR_EL].count
                 ? ttr_refuse(r, TTR_PAIRING, "a picture has no partner at the end of the source")
                 : TTR_END;
    if ((status = ttr_read(r)))
      return status;
  }
  return ttr_match(r, pair);
}

// Returns the next pair, which the caller frees. After a seek the first is
// the last pair at or before the target; earlier ones are preroll.
static enum ttr_status ttr_pair(struct ttr_reader *r, AVFrame *pair[TTR_LAYERS]) {
  if (r->refused)
    return r->refused;
  if (!r->positioned) {
    // From the beginning, as opened.
    if (r->generation)
      return ttr_refuse(r, TTR_FAILED, "reader has no position");
    enum ttr_status status = ttr_reset(r);
    if (status)
      return status;
    r->positioned = true;
  }
  if (r->held[TTR_BL]) {
    memcpy(pair, r->held, sizeof(r->held));
    memset(r->held, 0, sizeof(r->held));
    return TTR_OK;
  }
  enum ttr_status status = ttr_next_pair(r, pair);
  if (status || !r->targeted || r->first_pair_packets)
    return status;
  if (pair[TTR_BL]->pts > r->target) {
    av_frame_free(&pair[TTR_BL]);
    av_frame_free(&pair[TTR_EL]);
    return ttr_refuse(r, TTR_PAIRING, "no pair at or before the target");
  }
  for (;;) {
    AVFrame *next[TTR_LAYERS];
    status = ttr_next_pair(r, next);
    if (status == TTR_OK && next[TTR_BL]->pts <= r->target) {
      av_frame_free(&pair[TTR_BL]);
      av_frame_free(&pair[TTR_EL]);
      memcpy(pair, next, sizeof(next));
      continue;
    }
    if (status == TTR_OK)
      memcpy(r->held, next, sizeof(next));
    else if (status != TTR_END && r->target < pair[TTR_BL]->pts + pair[TTR_BL]->duration)
      status = TTR_OK;  // the refusal concerns a later pair; the next call returns it
    else if (status == TTR_END && r->target >= pair[TTR_BL]->pts + pair[TTR_BL]->duration)
      status = ttr_refuse(r, TTR_SEEK, "target past the last picture");
    break;
  }
  if (status != TTR_OK && status != TTR_END) {
    av_frame_free(&pair[TTR_BL]);
    av_frame_free(&pair[TTR_EL]);
    return status;
  }
  r->first_pair_packets = r->packets;
  return TTR_OK;
}
#endif

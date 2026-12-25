// SPDX-License-Identifier: Apache-2.0
#ifndef PLURX_LAYER_JOIN_H
#define PLURX_LAYER_JOIN_H

// A Profile 7 source can hold its enhancement layer and RPUs in a track of
// their own. This joins the two tracks, packet by packet, into the access unit
// a single-track source has: the base NAL units, each enhancement NAL unit in
// a type 63 wrapper, then the RPU. Everything after the demuxer sees one form.
//
// Two packets belong together only when they show the same instant for the same
// time. Nothing is matched by arrival order. The caller supplies need() and
// need_pairing(), and bounds how much it reads.
#define JOIN_QUEUE 64
#define JOIN_BYTES (64U * 1024 * 1024)

struct layer_join {
  AVStream *base, *enhancement;
  unsigned length_size;
  uint8_t *sets; // The enhancement parameter sets, wrapped and length-prefixed.
  size_t sets_size;
  AVPacket *queue[2][JOIN_QUEUE]; // Base, then enhancement, in decode order.
  unsigned count[2];
  size_t bytes;
  bool started;
};

static void join_put(uint8_t *out, size_t *at, const uint8_t *nal, size_t size,
                     bool wrap) {
  size_t total = size + (wrap ? 2 : 0);
  if (out) {
    uint8_t *p = out + *at;
    p[0] = (uint8_t)(total >> 24), p[1] = (uint8_t)(total >> 16);
    p[2] = (uint8_t)(total >> 8), p[3] = (uint8_t)total;
    p += 4;
    if (wrap)
      *p++ = 63 << 1, *p++ = 1;
    memcpy(p, nal, size);
  }
  *at += 4 + total;
}

// Wraps the parameter sets of the enhancement hvcC. With a NULL output it only
// measures them.
static size_t join_sets(const uint8_t *hvcc, size_t size, uint8_t *out) {
  size_t at = 23, written = 0;
  for (unsigned arrays = hvcc[22]; arrays; arrays--) {
    need(size - at >= 3, "enhancement parameter-set array");
    unsigned units = (unsigned)hvcc[at + 1] << 8 | hvcc[at + 2];
    at += 3;
    for (; units; units--) {
      need(size - at >= 2, "enhancement parameter-set length");
      size_t bytes = (size_t)hvcc[at] << 8 | hvcc[at + 1];
      at += 2;
      need(bytes >= 2 && bytes <= size - at, "enhancement parameter-set bounds");
      join_put(out, &written, hvcc + at, bytes, true);
      at += bytes;
    }
  }
  return written;
}

static void join_open(struct layer_join *join, AVStream *base, AVStream *enhancement) {
  const AVCodecParameters *par = enhancement->codecpar;
  *join = (struct layer_join){.base = base, .enhancement = enhancement};
  need(par->codec_type == AVMEDIA_TYPE_VIDEO && par->codec_id == AV_CODEC_ID_HEVC &&
           par->extradata_size >= 23 && par->extradata[0] == 1,
       "enhancement track must be hvcC HEVC");
  join->length_size = (par->extradata[21] & 3) + 1U;
  need(join->length_size != 3, "enhancement NAL length size");
  need(base->time_base.num > 0 && base->time_base.den > 0 &&
           enhancement->time_base.num > 0 && enhancement->time_base.den > 0,
       "positive layer time bases");
  join->sets_size = join_sets(par->extradata, (size_t)par->extradata_size, NULL);
  need(join->sets_size <= 1024 * 1024, "bounded enhancement parameter sets");
  if (join->sets_size) {
    join->sets = av_malloc(join->sets_size);
    need(join->sets != NULL, "enhancement parameter sets");
    join_sets(par->extradata, (size_t)par->extradata_size, join->sets);
  }
}

static void join_drop(struct layer_join *join, int layer, unsigned at) {
  join->bytes -= (size_t)join->queue[layer][at]->size;
  av_packet_free(&join->queue[layer][at]);
  join->count[layer]--;
  memmove(&join->queue[layer][at], &join->queue[layer][at + 1],
          (join->count[layer] - at) * sizeof(join->queue[layer][0]));
}

static void join_close(struct layer_join *join) {
  for (int layer = 0; layer < 2; layer++)
    while (join->count[layer])
      join_drop(join, layer, join->count[layer] - 1);
  av_freep(&join->sets);
}

// Takes a packet of either track. Any other stream's packet is left alone.
static bool join_push(struct layer_join *join, const AVPacket *packet) {
  int layer = packet->stream_index == join->base->index          ? 0
              : packet->stream_index == join->enhancement->index ? 1
                                                                 : -1;
  if (layer < 0)
    return false;
  need(!(packet->flags & AV_PKT_FLAG_CORRUPT), "undamaged layer packet");
  need(packet->pts != AV_NOPTS_VALUE && packet->duration > 0,
       "layer packet needs PTS and positive duration");
  need_pairing(join->count[layer] < JOIN_QUEUE &&
                   join->bytes + (size_t)packet->size <= JOIN_BYTES,
               "layer tracks are too far apart to pair");
  AVPacket *copy = av_packet_clone(packet);
  need(copy != NULL, "layer packet");
  join->queue[layer][join->count[layer]++] = copy;
  join->bytes += (size_t)copy->size;
  return true;
}

static size_t join_write(const struct layer_join *join, const AVPacket *base,
                         const AVPacket *enhancement, uint8_t *out) {
  size_t written = (size_t)base->size, at = 0, size = (size_t)enhancement->size;
  if (out)
    memcpy(out, base->data, written);
  // A single track carries these in band at each random-access picture.
  if (enhancement->flags & AV_PKT_FLAG_KEY) {
    if (out && join->sets_size)
      memcpy(out + written, join->sets, join->sets_size);
    written += join->sets_size;
  }
  while (at < size) {
    size_t bytes = 0;
    need(size - at >= join->length_size, "enhancement NAL length prefix");
    for (unsigned i = 0; i < join->length_size; i++)
      bytes = bytes << 8 | enhancement->data[at++];
    need(bytes >= 2 && bytes <= size - at, "enhancement NAL bounds");
    const uint8_t *nal = enhancement->data + at;
    int type = (nal[0] >> 1) & 63;
    // The base owns the access unit, so the enhancement's delimiters and
    // end-of-sequence marks have no place in it.
    if (type == 62 || type == 63)
      join_put(out, &written, nal, bytes, false);
    else if (type < 35 || type > 38)
      join_put(out, &written, nal, bytes, true);
    at += bytes;
  }
  return written;
}

// The next joined access unit, in the base track's decode order, or NULL when
// more packets are needed. At the end of the source nothing may remain.
static AVPacket *join_next(struct layer_join *join, bool ended) {
  if (!join->count[0]) {
    need_pairing(!ended || !join->count[1], "enhancement picture without a base");
    return NULL;
  }
  const AVPacket *base = join->queue[0][0];
  const AVRational bt = join->base->time_base, et = join->enhancement->time_base;
  unsigned found = 0;
  while (found < join->count[1] &&
         av_compare_ts(join->queue[1][found]->pts, et, base->pts, bt) != 0)
    found++;
  if (found == join->count[1]) {
    need_pairing(!ended, "base picture without an enhancement");
    return NULL;
  }
  const AVPacket *enhancement = join->queue[1][found];
  need_pairing(av_compare_ts(enhancement->duration, et, base->duration, bt) == 0,
               "layer pictures of different durations");
  if (!join->started) {
    // A seek may enter the enhancement track earlier than the base.
    need_pairing((base->flags & AV_PKT_FLAG_KEY) &&
                     (enhancement->flags & AV_PKT_FLAG_KEY),
                 "both layers must start at one random-access picture");
    while (found--)
      join_drop(join, 1, 0);
    enhancement = join->queue[1][0];
    found = 0;
    join->started = true;
  }
  need_pairing(found == 0, "layers decode in different orders");
  size_t size = join_write(join, base, enhancement, NULL);
  need(size <= 16 * 1024 * 1024, "bounded joined access unit");
  AVPacket *out = av_packet_alloc();
  need(out && av_new_packet(out, (int)size) >= 0 && av_packet_copy_props(out, base) >= 0,
       "joined access unit");
  join_write(join, base, enhancement, out->data);
  out->stream_index = base->stream_index;
  join_drop(join, 1, 0);
  join_drop(join, 0, 0);
  return out;
}

#endif

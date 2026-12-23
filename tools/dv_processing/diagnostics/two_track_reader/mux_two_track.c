// SPDX-License-Identifier: Apache-2.0
// Authors a dual-track Profile 7 source for test_dv_two_track_reader.py: the
// base and enhancement streams keep their own coded order and keyframes, and
// each picture gets the RPU of its presentation index.
//
// Usage: mux_two_track BL.mkv EL.mkv RPU_DIR OUT [KEY=VALUE...]
//   rpu=el|bl|both     which track carries the RPUs (default el)
//   rpu_damage=N       flip a bit in the RPU of presentation index N
//   order=el           write the EL as the first track
//   config=0           no Dolby Vision configuration records
//   el_claims_base=1   the EL's record also declares a base layer
//   el_tag=FOUR        the EL's sample entry
//   extra=1            add the BL again as an unrelated video track
//   rate=N             put pictures on an exact clock of N a second, not the
//                      inputs' rounded milliseconds
//   el_first=N         leave out the EL's first N packets
//   el_drop=N          leave out the EL picture with presentation index N
//   el_slip=N          the same, and move every later EL picture up into the gap
//   el_swap=N          exchange the times of EL pictures N and N+1
//   swap=N             the same in both layers
//   anything else is an option of the output format
// Exits 2 when this libavformat was built without the output format.
#include <libavformat/avformat.h>
#include <libavutil/dovi_meta.h>
#include <libavutil/intreadwrite.h>
#include <libavutil/log.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { MAX_PICTURES = 256, RPUS = 6 };

static void require(int ok, const char *why) {
  if (!ok) {
    fprintf(stderr, "mux_two_track: %s\n", why);
    exit(1);
  }
}

struct layer {
  AVFormatContext *input;
  AVPacket *packet[MAX_PICTURES];
  int64_t time[MAX_PICTURES];  // by presentation index
  int count, written;
};

static int ascending(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}

static int display(const struct layer *layer, int64_t pts) {
  const int64_t *found = bsearch(&pts, layer->time, (size_t)layer->count, sizeof(pts), ascending);
  require(found != NULL, "presentation time");
  return (int)(found - layer->time);
}

static void load(struct layer *layer, const char *path) {
  require(avformat_open_input(&layer->input, path, NULL, NULL) >= 0 &&
              avformat_find_stream_info(layer->input, NULL) >= 0 &&
              layer->input->nb_streams == 1 &&
              layer->input->streams[0]->codecpar->codec_id == AV_CODEC_ID_HEVC &&
              layer->input->streams[0]->codecpar->extradata_size >= 23,
          "one HEVC stream per layer");
  AVPacket *packet = av_packet_alloc();
  while (av_read_frame(layer->input, packet) >= 0) {
    require(layer->count < MAX_PICTURES && packet->pts != AV_NOPTS_VALUE, "layer pictures");
    layer->time[layer->count] = packet->pts;
    require((layer->packet[layer->count++] = av_packet_clone(packet)) != NULL, "packet");
    av_packet_unref(packet);
  }
  av_packet_free(&packet);
  qsort(layer->time, (size_t)layer->count, sizeof(layer->time[0]), ascending);
}

static AVStream *add(AVFormatContext *out, const struct layer *layer, int enhancement, int config,
                     int rpu, int claims) {
  AVStream *stream = avformat_new_stream(out, NULL);
  require(stream && avcodec_parameters_copy(stream->codecpar,
                                            layer->input->streams[0]->codecpar) >= 0, "stream");
  stream->codecpar->codec_tag = 0;
  stream->time_base = layer->input->streams[0]->time_base;
  if (config) {
    size_t size;
    AVDOVIDecoderConfigurationRecord *record = av_dovi_alloc(&size);
    require(record != NULL, "configuration record");
    record->dv_version_major = 1;
    record->dv_profile = 7;
    record->dv_level = 1;
    record->rpu_present_flag = (uint8_t)rpu;
    record->bl_present_flag = !enhancement || claims;
    record->el_present_flag = (uint8_t)enhancement;
    record->dv_bl_signal_compatibility_id = 6;
    require(av_packet_side_data_add(&stream->codecpar->coded_side_data,
                                    &stream->codecpar->nb_coded_side_data, AV_PKT_DATA_DOVI_CONF,
                                    record, size, 0) != NULL, "configuration side data");
  }
  return stream;
}

static AVPacket *with_rpu(const AVPacket *packet, const char *directory, int index,
                          int damage) {
  char path[4096];
  uint8_t nal[4096];
  snprintf(path, sizeof(path), "%s/p7-frame%d.nal", directory, index % RPUS);
  FILE *file = fopen(path, "rb");
  require(file != NULL, "RPU file");
  size_t size = fread(nal, 1, sizeof(nal), file);
  fclose(file);
  require(size > 2 && size < sizeof(nal), "RPU size");
  if (damage)
    nal[size / 2] ^= 1;
  AVPacket *out = av_packet_alloc();
  require(out && av_new_packet(out, packet->size + 4 + (int)size) >= 0 &&
              av_packet_copy_props(out, packet) >= 0, "packet with RPU");
  memcpy(out->data, packet->data, (size_t)packet->size);
  AV_WB32(out->data + packet->size, (uint32_t)size);
  memcpy(out->data + packet->size + 4, nal, size);
  return out;
}

int main(int argc, char **argv) {
  require(argc >= 5, "usage: BL.mkv EL.mkv RPU_DIR OUT [KEY=VALUE...]");
  av_log_set_level(AV_LOG_ERROR);
  const char *rpu = "el";
  const char *el_tag = NULL;
  int config = 1, claims = 0, extra = 0, rate = 0, el_order = 0, el_first = 0, rpu_damage = -1, el_drop = -1, el_slip = -1, el_swap = -1, bl_swap = -1;
  AVDictionary *options = NULL;
  for (int i = 5; i < argc; i++) {
    char *value = strchr(argv[i], '=');
    require(value != NULL, "KEY=VALUE");
    *value++ = 0;
    if (!strcmp(argv[i], "rpu")) rpu = value;
    else if (!strcmp(argv[i], "rpu_damage")) rpu_damage = atoi(value);
    else if (!strcmp(argv[i], "order")) el_order = !strcmp(value, "el");
    else if (!strcmp(argv[i], "config")) config = atoi(value);
    else if (!strcmp(argv[i], "rate")) rate = atoi(value);
    else if (!strcmp(argv[i], "el_claims_base")) claims = atoi(value);
    else if (!strcmp(argv[i], "el_tag")) el_tag = value;
    else if (!strcmp(argv[i], "extra")) extra = atoi(value);
    else if (!strcmp(argv[i], "el_first")) el_first = atoi(value);
    else if (!strcmp(argv[i], "el_drop")) el_drop = atoi(value);
    else if (!strcmp(argv[i], "el_slip")) el_drop = el_slip = atoi(value);
    else if (!strcmp(argv[i], "el_swap")) el_swap = atoi(value);
    else if (!strcmp(argv[i], "swap")) bl_swap = el_swap = atoi(value);
    else require(av_dict_set(&options, argv[i], value, 0) >= 0, "option");
  }
  int carries[2] = {strcmp(rpu, "el") != 0, strcmp(rpu, "bl") != 0};
  struct layer layer[2] = {{0}, {0}};
  load(&layer[0], argv[1]);
  load(&layer[1], argv[2]);
  require(layer[0].count == layer[1].count, "equal layer lengths");
  AVFormatContext *out = NULL;
  if (!av_guess_format(NULL, argv[4], NULL)) {
    fprintf(stderr, "mux_two_track: this libavformat has no such output\n");
    return 2;
  }
  require(avformat_alloc_output_context2(&out, NULL, NULL, argv[4]) >= 0, "output");
  AVStream *stream[2];
  for (int i = 0; i < 2; i++) {
    int k = el_order ? 1 - i : i;
    stream[k] = add(out, &layer[k], k, config, carries[k], claims);
    if (k && el_tag) {
      require(strlen(el_tag) == 4, "sample entry");
      stream[k]->codecpar->codec_tag = AV_RL32(el_tag);
    }
  }
  for (int k = 0; rate && k < 2; k++)
    stream[k]->time_base = (AVRational){1, rate * 1000};
  AVStream *unrelated = extra ? add(out, &layer[0], 0, 0, 0, 0) : NULL;
  require(avio_open(&out->pb, argv[4], AVIO_FLAG_WRITE) >= 0 &&
              avformat_write_header(out, &options) >= 0 && !av_dict_count(options), "header");
  layer[1].written = el_first;
  while (layer[0].written < layer[0].count || layer[1].written < layer[1].count) {
    // In decode order by position, which keeps both tracks interleaved.
    int k = layer[1].written < layer[1].count &&
            (layer[0].written == layer[0].count || layer[1].written < layer[0].written);
    const AVPacket *source = layer[k].packet[layer[k].written++];
    int index = display(&layer[k], source->pts), at = index;
    if (k && index == el_drop)
      continue;
    if (k && el_slip >= 0 && index > el_slip)
      at = index - 1;
    int swap = k ? el_swap : bl_swap;
    if (swap >= 0 && (index == swap || index == swap + 1))
      at = 2 * swap + 1 - index;
    for (int copy = 0; copy < (k || !extra ? 1 : 2); copy++) {
      AVPacket *packet = carries[k] && !copy ? with_rpu(source, argv[3], index, index == rpu_damage)
                                             : av_packet_clone(source);
      AVStream *to = copy ? unrelated : stream[k];
      require(packet != NULL, "packet");
      packet->pts = layer[k].time[at];
      if (at != index && packet->dts != AV_NOPTS_VALUE && packet->dts > packet->pts)
        packet->dts = packet->pts;
      AVRational clock = layer[k].input->streams[0]->time_base;
      if (rate) {
        // The nearest picture time, which the rounding cannot have moved.
        AVRational exact = {1, rate};
        packet->pts = av_rescale_q(packet->pts, clock, exact);
        packet->dts = av_rescale_q(packet->dts, clock, exact);
        packet->duration = 1;
        clock = exact;
      }
      av_packet_rescale_ts(packet, clock, to->time_base);
      packet->stream_index = to->index;
      packet->pos = -1;
      require(av_write_frame(out, packet) >= 0, "write");
      av_packet_free(&packet);
    }
  }
  require(av_write_trailer(out) >= 0 && avio_closep(&out->pb) >= 0, "trailer");
  avformat_free_context(out);
  for (int k = 0; k < 2; k++) {
    for (int i = 0; i < layer[k].count; i++)
      av_packet_free(&layer[k].packet[i]);
    avformat_close_input(&layer[k].input);
  }
  av_dict_free(&options);
  return 0;
}

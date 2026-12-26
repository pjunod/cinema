// SPDX-License-Identifier: Apache-2.0
// Runs the helper's layer_join.h over a dual-track source, decodes both layers
// from the joined access units, and prints each pair. Usage:
//   join_pairs SOURCE BASE_INDEX ENHANCEMENT_INDEX [SEEK_SECONDS]
#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavformat/avformat.h>
#include <libavutil/opt.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void need(int ok, const char *reason) {
  if (!ok) {
    fprintf(stderr, "%s\n", reason);
    exit(1);
  }
}
static void need_pairing(int ok, const char *reason) {
  if (!ok) {
    fprintf(stderr, "%s\n", reason);
    exit(4);
  }
}
#include "../../layer_join.h"

struct side {
  AVBSFContext *split;
  AVCodecContext *decoder;
  AVFrame *frames[256];
  unsigned count;
};

static void open_side(struct side *side, const AVStream *stream, const char *mode) {
  need(av_bsf_alloc(av_bsf_get_by_name("dovi_split"), &side->split) >= 0 &&
           avcodec_parameters_copy(side->split->par_in, stream->codecpar) >= 0,
       "split");
  side->split->time_base_in = stream->time_base;
  need(av_opt_set(side->split, "mode", mode, AV_OPT_SEARCH_CHILDREN) >= 0 &&
           av_bsf_init(side->split) >= 0,
       "split mode");
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  side->decoder = avcodec_alloc_context3(codec);
  need(side->decoder &&
           avcodec_parameters_to_context(side->decoder, side->split->par_out) >= 0,
       "decoder");
  side->decoder->thread_count = 1;
  side->decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
  need(avcodec_open2(side->decoder, codec, NULL) >= 0, "decoder open");
}

static void decode(struct side *side, const AVPacket *joined) {
  AVPacket *packet = joined ? av_packet_clone(joined) : NULL;
  need(av_bsf_send_packet(side->split, packet) >= 0, "split send");
  AVPacket *out = av_packet_alloc();
  while (av_bsf_receive_packet(side->split, out) >= 0) {
    need(avcodec_send_packet(side->decoder, out) >= 0, "decode");
    av_packet_unref(out);
    for (AVFrame *frame; (frame = av_frame_alloc());) {
      if (avcodec_receive_frame(side->decoder, frame) < 0) {
        av_frame_free(&frame);
        break;
      }
      need(side->count < 256, "frames");
      side->frames[side->count++] = frame;
    }
  }
  if (!joined) {
    need(avcodec_send_packet(side->decoder, NULL) >= 0, "drain");
    for (AVFrame *frame; (frame = av_frame_alloc());) {
      if (avcodec_receive_frame(side->decoder, frame) < 0) {
        av_frame_free(&frame);
        break;
      }
      need(side->count < 256, "frames");
      side->frames[side->count++] = frame;
    }
  }
  av_packet_free(&out);
  av_packet_free(&packet);
}

static unsigned luma(const AVFrame *frame) {
  const uint8_t *p = frame->data[0] + frame->height / 2 * frame->linesize[0] +
                     frame->width / 2 * 2;
  return p[0] | (unsigned)p[1] << 8;
}

int main(int argc, char **argv) {
  need(argc == 4 || argc == 5, "usage");
  av_log_set_level(AV_LOG_QUIET);
  AVFormatContext *input = NULL;
  need(avformat_open_input(&input, argv[1], NULL, NULL) >= 0 &&
           avformat_find_stream_info(input, NULL) >= 0,
       "open");
  int base = atoi(argv[2]), enhancement = atoi(argv[3]);
  struct layer_join join;
  join_open(&join, input->streams[base], input->streams[enhancement]);
  if (argc == 5) {
    int64_t at = av_rescale_q((int64_t)(atof(argv[4]) * AV_TIME_BASE), AV_TIME_BASE_Q,
                              input->streams[base]->time_base);
    need(avformat_seek_file(input, base, INT64_MIN, at, at, AVSEEK_FLAG_BACKWARD) >= 0,
         "seek");
  }
  struct side bl = {0}, el = {0};
  open_side(&bl, input->streams[base], "bl_rpu");
  open_side(&el, input->streams[base], "el");
  AVPacket *packet = av_packet_alloc(), *joined;
  while (av_read_frame(input, packet) >= 0) {
    if (join_push(&join, packet))
      while ((joined = join_next(&join, false))) {
        decode(&bl, joined);
        decode(&el, joined);
        av_packet_free(&joined);
      }
    av_packet_unref(packet);
  }
  need(join_next(&join, true) == NULL, "complete");
  decode(&bl, NULL);
  decode(&el, NULL);
  need(bl.count == el.count, "equal picture counts");
  for (unsigned i = 0; i < bl.count; i++) {
    AVFrame *b = bl.frames[i], *e = el.frames[i];
    need(b->pts == e->pts, "equal picture times");
    const AVFrameSideData *rpu = av_frame_get_side_data(b, AV_FRAME_DATA_DOVI_RPU_BUFFER);
    printf("{\"pts\":%lld,\"bl_luma\":%u,\"el_luma\":%u,\"rpu\":\"", (long long)b->pts,
           luma(b), luma(e));
    for (size_t k = 0; rpu && k < rpu->size; k++)
      printf("%02x", rpu->data[k]);
    puts("\"}");
    av_frame_free(&b);
    av_frame_free(&e);
  }
  join_close(&join);
  av_packet_free(&packet);
  av_bsf_free(&bl.split);
  av_bsf_free(&el.split);
  avcodec_free_context(&bl.decoder);
  avcodec_free_context(&el.decoder);
  avformat_close_input(&input);
  return 0;
}

// SPDX-License-Identifier: Apache-2.0
// Runs two_track_reader.h over a file and prints one JSON line per pair.
//
// Usage: read_pairs SOURCE THREADS OP...
//   OP is all, or seek:NUM/DEN:COUNT[:NUM/DEN] (COUNT 0 reads to the end; the
//   last fraction is the look-back in seconds). Several seeks share one
//   reader, so each abandons what the one before left.
// Exits 0, or with the refusal's status (two_track_reader.h) and its reason.
#include "two_track_reader.h"
#include <inttypes.h>
#include <libavutil/log.h>
#include <libavutil/pixdesc.h>
#include <stdio.h>

static uint64_t hash_frame(const AVFrame *frame) {
  const AVPixFmtDescriptor *format = av_pix_fmt_desc_get(frame->format);
  uint64_t hash = 14695981039346656037ULL;
  for (int plane = 0; plane < 3; plane++) {
    int width = AV_CEIL_RSHIFT(frame->width, plane ? format->log2_chroma_w : 0) * 2;
    int height = AV_CEIL_RSHIFT(frame->height, plane ? format->log2_chroma_h : 0);
    for (int y = 0; y < height; y++)
      for (int x = 0; x < width; x++)
        hash = (hash ^ frame->data[plane][y * frame->linesize[plane] + x]) * 1099511628211ULL;
  }
  return hash;
}

static void print_pair(const struct ttr_reader *r, int op, AVFrame *pair[TTR_LAYERS]) {
  printf("{\"op\":%d,\"pts\":%" PRId64, op, pair[TTR_BL]->pts);
  for (int k = 0; k < TTR_LAYERS; k++) {
    const AVFrame *frame = pair[k];
    const AVFrameSideData *rpu = av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_RPU_BUFFER);
    printf(",\"%s_luma\":%d,\"%s_hash\":\"%016" PRIx64 "\"", k ? "el" : "bl",
           ((const uint16_t *)(const void *)frame->data[0])[0], k ? "el" : "bl", hash_frame(frame));
    if (rpu) {
      printf(",\"rpu_layer\":\"%s\",\"rpu\":\"", k ? "el" : "bl");
      for (size_t i = 0; i < rpu->size; i++)
        printf("%02x", rpu->data[i]);
      printf("\"");
    }
  }
  printf("}\n");
  (void)r;
}

int main(int argc, char **argv) {
  if (argc < 4) {
    fprintf(stderr, "usage: read_pairs SOURCE THREADS OP...\n");
    return 2;
  }
  av_log_set_level(AV_LOG_FATAL);
  struct ttr_reader reader;
  enum ttr_status status = ttr_open(&reader, argv[1], atoi(argv[2]));
  for (int op = 0; !status && op + 3 < argc; op++) {
    AVRational target;
    int count = 0, printed = 0;
    if (strcmp(argv[op + 3], "all")) {
      AVRational back = reader.look_back;
      int fields = sscanf(argv[op + 3], "seek:%d/%d:%d:%d/%d", &target.num, &target.den, &count,
                          &back.num, &back.den);
      if ((fields != 3 && fields != 5) || target.num < 0 || target.den <= 0 || back.num < 0 ||
          back.den <= 0) {
        fprintf(stderr, "read_pairs: bad operation %s\n", argv[op + 3]);
        ttr_close(&reader);
        return 2;
      }
      reader.look_back = back;
      status = ttr_seek(&reader, target);
    }
    AVFrame *pair[TTR_LAYERS];
    while (!status && (!count || printed < count) && !(status = ttr_pair(&reader, pair))) {
      print_pair(&reader, op, pair);
      printed++;
      av_frame_free(&pair[TTR_BL]);
      av_frame_free(&pair[TTR_EL]);
    }
    if (status == TTR_END)
      status = TTR_OK;
    if (!status)
      printf("{\"op\":%d,\"done\":true,\"bl\":%d,\"el\":%d,\"bl_start\":%" PRId64
             ",\"el_start\":%" PRId64 ",\"bl_pos\":%" PRId64 ",\"el_pos\":%" PRId64
             ",\"attempts\":%d,\"first_pair_packets\":%d,\"peak_frames\":%d}\n",
             op, reader.stream[TTR_BL]->index, reader.stream[TTR_EL]->index,
             reader.start[TTR_BL].pts, reader.start[TTR_EL].pts, reader.start[TTR_BL].pos,
             reader.start[TTR_EL].pos, reader.seek_attempts, reader.first_pair_packets,
             reader.peak_frames);
  }
  if (status)
    fprintf(stderr, "%s\n", reader.reason);
  // A refusal holds until the next seek.
  AVFrame *after[TTR_LAYERS];
  if (status && reader.generation && ttr_pair(&reader, after) != status) {
    fprintf(stderr, "read_pairs: a pair followed the refusal\n");
    status = TTR_FAILED;
  }
  ttr_close(&reader);
  return (int)status;
}

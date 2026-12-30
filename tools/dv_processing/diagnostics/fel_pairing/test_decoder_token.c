// SPDX-License-Identifier: Apache-2.0
// Optional software control for AV_CODEC_FLAG_COPY_OPAQUE. The fixture is an
// elementary EL in Matroska, with a real B-picture reorder and no P7 wrapper.
// It qualifies token transport only. test_pairing.c exercises layer alignment.
#include "pairing.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/md5.h>

// Coded order in controls/el.mkv, verified from IDR and slice POC bits.
static const int pocs[] = {0, 3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10, 15, 14, 13, 17, 16};
enum { PICTURES = sizeof(pocs) / sizeof(*pocs), DIGEST_BYTES = 16 };
enum scenario { BASELINE, TIMING_AND_TOKEN, TOKEN_LOST };

struct control {
  uint8_t luma[PICTURES][DIGEST_BYTES];
  struct pair_runtime rt;
  struct pair_time times[PICTURES];
  size_t outputs;
  enum scenario scenario;
};

static void observe(struct control *c, const AVFrame *frame) {
  size_t rank = c->outputs++;
  assert(rank < PICTURES);
  assert(frame->format == AV_PIX_FMT_YUV420P10LE && frame->width == 64 &&
         frame->height == 64 && !(frame->flags & AV_FRAME_FLAG_CORRUPT));

  uint8_t digest[DIGEST_BYTES];
  struct AVMD5 *md5 = av_md5_alloc();
  assert(md5);
  av_md5_init(md5);
  for (int i = 0; i < frame->height; i++)
    av_md5_update(md5, frame->data[0] + i * frame->linesize[0], (size_t)frame->width * 2);
  av_md5_final(md5, digest);
  av_free(md5);

  if (c->scenario == BASELINE) {
    for (size_t i = 0; i < rank; i++)
      assert(memcmp(c->luma[i], digest, DIGEST_BYTES));  // Distinct pictures.
    memcpy(c->luma[rank], digest, DIGEST_BYTES);
    return;
  }
  assert(!memcmp(c->luma[rank], digest, DIGEST_BYTES));
  struct pair_time reported = {frame->pts, frame->duration};
  assert(pair_same_time(reported, c->times[rank]));
  assert(frame->best_effort_timestamp == reported.pts);
  struct pair_token token = {0};
  if (frame->opaque_ref) {
    assert(frame->opaque_ref->size == sizeof(token));
    memcpy(&token, frame->opaque_ref->data, sizeof(token));
    assert(token.ordinal < PICTURES && pocs[token.ordinal] == (int)rank);
  }
  if (c->scenario == TOKEN_LOST)
    assert(!!frame->opaque_ref == (rank != 2));
  enum pair_result got = pair_receive(&c->rt, PAIR_EL, token, reported, false, c->luma[rank]);
  enum pair_result expected = c->scenario == TOKEN_LOST && rank >= 2 ? PAIR_DECODE : PAIR_OK;
  assert(got == expected);
}

static int receive(struct control *c, AVCodecContext *codec, AVFrame *frame) {
  int status;
  while (!(status = avcodec_receive_frame(codec, frame))) {
    observe(c, frame);
    av_frame_unref(frame);
  }
  return status;
}

static void decode(struct control *c, const char *path, enum scenario scenario,
                   unsigned threads) {
  AVFormatContext *input = NULL;
  assert(avformat_open_input(&input, path, NULL, NULL) == 0);
  assert(input->nb_streams == 1);
  AVStream *stream = input->streams[0];
  assert(stream->codecpar->codec_id == AV_CODEC_ID_HEVC);
  const AVCodec *decoder = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  AVCodecContext *codec = avcodec_alloc_context3(decoder);
  assert(codec && avcodec_parameters_to_context(codec, stream->codecpar) == 0);
  codec->pkt_timebase = stream->time_base;
  codec->flags |= AV_CODEC_FLAG_COPY_OPAQUE;
  codec->thread_type = FF_THREAD_FRAME;
  codec->thread_count = (int)threads;
  assert(avcodec_open2(codec, decoder, NULL) == 0);

  c->scenario = scenario;
  c->outputs = 0;
  pair_flush(&c->rt);
  struct pair_picture pictures[PICTURES];
  struct pair_receipt proof;
  int64_t end = 0;
  for (size_t i = 0; i < PICTURES; i++) {
    c->times[i] = (struct pair_time){end, 25 + (int64_t)i};
    end += c->times[i].duration;
  }
  for (size_t i = 0; i < PICTURES; i++) {
    pictures[i] = (struct pair_picture){
        .au = i, .witness = i + 1, .poc = pocs[i], .closed_idr = i == 0,
        .timing_origin = PAIR_CONTAINER, .time = c->times[pocs[i]]};
  }
  struct pair_window window = {PAIR_FEL, 0, end, true};
  assert(pair_scan(&proof, window, pictures, PICTURES, pictures, PICTURES) == PAIR_OK);
  if (scenario != BASELINE)
    assert(pair_begin(&c->rt, &proof) == PAIR_OK);

  AVPacket *packet = av_packet_alloc();
  AVFrame *frame = av_frame_alloc();
  assert(packet && frame);
  size_t inputs = 0;
  int status;
  while (!(status = av_read_frame(input, packet))) {
    assert(inputs < PICTURES && (bool)(packet->flags & AV_PKT_FLAG_KEY) == (inputs == 0));
    if (scenario != BASELINE) {
      struct pair_submission bs, es;
      // BL is modeled here. The receipt and token gate use a real EL decoder.
      if (c->rt.failure == PAIR_OK) {
        assert(pair_submit(&c->rt, PAIR_BL, pictures[inputs], &bs) == PAIR_OK);
        assert(pair_receive(&c->rt, PAIR_BL, bs.token, bs.time, false, &pictures[inputs]) == PAIR_OK);
        assert(pair_submit(&c->rt, PAIR_EL, pictures[inputs], &es) == PAIR_OK);
        assert(!packet->opaque_ref);
        if (scenario != TOKEN_LOST || pocs[inputs] != 2) {
          packet->opaque_ref = av_buffer_alloc(sizeof(es.token));
          assert(packet->opaque_ref);
          memcpy(packet->opaque_ref->data, &es.token, sizeof(es.token));
        }
      }
      // Keep emitting realistic timestamps and otherwise-valid tokens after
      // a refusal so the test can detect an accidental regain of trust.
      if (c->rt.failure != PAIR_OK) {
        struct pair_token previously_admissible = {c->rt.generation, PAIR_EL, inputs};
        packet->opaque_ref = av_buffer_alloc(sizeof(previously_admissible));
        assert(packet->opaque_ref);
        memcpy(packet->opaque_ref->data, &previously_admissible, sizeof(previously_admissible));
      }
      packet->pts = pictures[inputs].time.pts;
      packet->duration = pictures[inputs].time.duration;
      packet->dts = AV_NOPTS_VALUE;
    }
    assert(avcodec_send_packet(codec, packet) == 0);
    av_packet_unref(packet);
    assert(receive(c, codec, frame) == AVERROR(EAGAIN));
    inputs++;
  }
  assert(status == AVERROR_EOF && inputs == PICTURES);
  assert(avcodec_send_packet(codec, NULL) == 0 && receive(c, codec, frame) == AVERROR_EOF);
  assert(c->outputs == PICTURES);
  if (scenario != BASELINE) {
    assert(pair_finish(&c->rt, true) == (scenario == TOKEN_LOST ? PAIR_DECODE : PAIR_OK));
    for (size_t i = 0; i < PICTURES; i++) {
      const void *b, *e;
      if (scenario == TOKEN_LOST)
        assert(!pair_get(&c->rt, i, &b, &e) && !b && !e);
      else {
        assert(pair_get(&c->rt, i, &b, &e));
        assert(((const struct pair_picture *)b)->poc == (int)i && e == c->luma[i]);
      }
    }
  }
  pair_flush(&c->rt);
  av_frame_free(&frame);
  av_packet_free(&packet);
  avcodec_free_context(&codec);
  avformat_close_input(&input);
}

int main(int argc, char **argv) {
  assert(argc == 2);
  struct control c = {0};
  decode(&c, argv[1], BASELINE, 1);
  for (unsigned threads = 1; threads <= 4; threads += 3) {
    decode(&c, argv[1], TIMING_AND_TOKEN, threads);
    decode(&c, argv[1], TOKEN_LOST, threads);
    decode(&c, argv[1], TIMING_AND_TOKEN, threads);
  }
  printf("libavcodec %u: %d distinct EL pictures, VFR tuple and token preserved at 1/4 threads; "
         "lost token refused despite matching best-effort PTS; fresh decoder restart passed\n",
         avcodec_version(), PICTURES);
  return 0;
}

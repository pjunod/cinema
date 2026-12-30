// SPDX-License-Identifier: Apache-2.0
// CPU control. Supply 24 HEVC pictures in Matroska with closed eight-
// picture groups with three B pictures and fixed 25 Hz. Build in the helper SDK,
// with function-section GC to discard the unused renderer.
#ifdef NDEBUG
#error This control uses assertions and must run with them enabled.
#endif
#define main unused_render_main
#include "../segment_decode_render.c"
#undef main
#include <assert.h>
#include <sys/wait.h>
#include <libavutil/intreadwrite.h>

static AVPacket *coded[24];
static void wrap(AVPacket *p, unsigned i, unsigned missing) {
  AVPacket *bl = coded[i + (i >= missing)], *el = coded[i];
  assert(av_new_packet(p, bl->size + el->size * 2) == 0);
  memcpy(p->data, bl->data, bl->size);
  p->stream_index = 0;
  p->flags = bl->flags;
  p->dts = (int64_t)i * 40 - 40;
  p->duration = bl->duration;
  p->pts = bl->pts;
  uint8_t *dst = p->data + bl->size;
  for (int offset = 0; offset < el->size;) {
    assert(el->size - offset >= 4);
    unsigned n = AV_RB32(el->data + offset);
    offset += 4;
    assert(n >= 2 && n <= (unsigned)(el->size - offset));
    AV_WB32(dst, n + 2);
    dst[4] = 126;
    dst[5] = 1;
    memcpy(dst + 6, el->data + offset, n);
    dst += 6 + n;
    offset += (int)n;
  }
  p->size = (int)(dst - p->data);
  memset(dst, 0, AV_INPUT_BUFFER_PADDING_SIZE);
}

// The container and seek index are real. No media files are changed in place.
static void mux(AVStream *stream, const char *path, unsigned missing, unsigned count) {
  AVFormatContext *out = NULL;
  assert(avformat_alloc_output_context2(&out, NULL, "matroska", path) >= 0);
  AVStream *video = avformat_new_stream(out, NULL);
  assert(video && avcodec_parameters_copy(video->codecpar, stream->codecpar) == 0);
  video->time_base = stream->time_base;
  video->avg_frame_rate = stream->avg_frame_rate;
  assert(avio_open(&out->pb, path, AVIO_FLAG_WRITE) >= 0);
  assert(avformat_write_header(out, NULL) == 0);
  for (unsigned i = 0; i < count; i++) {
    AVPacket pkt = {0};
    wrap(&pkt, i, missing);
    av_packet_rescale_ts(&pkt, stream->time_base, video->time_base);
    assert(av_interleaved_write_frame(out, &pkt) == 0);
    av_packet_unref(&pkt);
  }
  assert(av_write_trailer(out) == 0);
  assert(avio_closep(&out->pb) == 0);
  avformat_free_context(out);
}

static void expect_exit(AVFormatContext *input, AVPacket *pkt, int error, int expected) {
  pid_t pid = fork();
  assert(pid >= 0);
  if (!pid) {
    check_submission(error, input, pkt);
    _exit(0);
  }
  int status;
  assert(waitpid(pid, &status, 0) == pid);
  assert(WIFEXITED(status) && WEXITSTATUS(status) == expected);
}

int main(int argc, char **argv) {
  AVFormatContext *fmt = NULL;
  assert(argc == 3 && avformat_open_input(&fmt, argv[1], NULL, NULL) == 0);
  assert(avformat_find_stream_info(fmt, NULL) >= 0 && fmt->nb_streams == 1);
  AVCodecParameters *par = fmt->streams[0]->codecpar;
  assert(par->extradata_size >= 23 && (par->extradata[21] & 3) == 3);
  for (unsigned k = 0; k < 24; k++) {
    coded[k] = av_packet_alloc();
    assert(coded[k] && av_read_frame(fmt, coded[k]) == 0);
  }
  AVPacketSideData *conf = av_packet_side_data_new(&par->coded_side_data,
      &par->nb_coded_side_data, AV_PKT_DATA_HEVC_CONF, par->extradata_size, 0);
  assert(conf);
  memcpy(conf->data, par->extradata, par->extradata_size);

  enum { DRIFT, INTACT, SHORT, FIRST, OTHER_SOURCE, BEFORE_GAP, CASE_COUNT };
  for (int fault = 0; fault < CASE_COUNT; fault++) {
    AVFormatContext *input = NULL;
    mux(fmt->streams[0], argv[2], fault == INTACT ? 23 : 3, fault == SHORT ? 12 : 22);
    assert(avformat_open_input(&input, argv[2], NULL, NULL) == 0);
    AVPacket failed = {0};
    int rejected = fault == FIRST ? 0 : fault == BEFORE_GAP ? 1 : 4;
    for (int i = 0; i <= rejected; i++) {
      av_packet_unref(&failed);
      assert(av_read_frame(input, &failed) == 0);
      if (!i) refit_anchor_pts = failed.pts;
    }
    if (fault == OTHER_SOURCE)
      failed.pos++;
    refit_io.read_limit = UINT64_C(1) << 30;
    expect_exit(input, &failed, AVERROR_INVALIDDATA, fault == DRIFT ? DV_EXIT_PAIRING : 1);
    expect_exit(NULL, &failed, AVERROR_INVALIDDATA, 1);
    expect_exit(input, &failed, AVERROR(ENOMEM), 1);
    av_packet_unref(&failed);
    avformat_close_input(&input);
  }
  mux(fmt->streams[0], argv[2], 1, 22);
  // Drop the first reference after the IDR. Identify the rejected packet
  // through the actual HEVC decoder, including frame-worker delay.
  for (int workers = 1; workers <= 4; workers += 3) {
    // Fork before starting frame workers. The helper exits on the failure.
    pid_t child = fork();
    assert(child >= 0);
    if (child) {
      int status;
      assert(waitpid(child, &status, 0) == child);
      assert(WIFEXITED(status) && WEXITSTATUS(status) == DV_EXIT_PAIRING);
      continue;
    }
    AVFormatContext *input = NULL;
    assert(avformat_open_input(&input, argv[2], NULL, NULL) == 0);
    struct refit_reader reader = {0};
    assert(refit_reader_open(&reader, input->streams[0], 0));
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
    AVCodecContext *decoder = avcodec_alloc_context3(codec);
    assert(codec && decoder && avcodec_parameters_to_context(decoder, reader.split->par_out) == 0);
    decoder->thread_type = FF_THREAD_FRAME;
    decoder->thread_count = workers;
    decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
    assert(avcodec_open2(decoder, codec, NULL) == 0);
    AVFrame *frame = av_frame_alloc();
    assert(frame);
    refit_io.read_limit = UINT64_C(1) << 30;
    for (unsigned i = 0; i < 16; i++) {
      AVPacket packet = {0};
      assert(av_read_frame(input, &packet) == 0);
      if (!i) refit_anchor_pts = packet.pts;
      AVPacket split = {0};
      assert(av_packet_ref(&split, &packet) == 0);
      assert(av_bsf_send_packet(reader.split, &split) == 0);
      assert(av_bsf_receive_packet(reader.split, &split) == 0);
      assert(split.pts == packet.pts);
      int result = avcodec_send_packet(decoder, &split);
      check_submission(result, input, &packet);
      av_packet_unref(&split);
      while ((result = avcodec_receive_frame(decoder, frame)) >= 0)
        av_frame_unref(frame);
      assert(result == AVERROR(EAGAIN));
      av_packet_unref(&packet);
    }
    _exit(99);  // No rejected packet: the control no longer tests the fault.
  }
  for (unsigned i = 0; i < 24; i++)
    av_packet_free(&coded[i]);
  avformat_close_input(&fmt);
  puts("displaced layer control passed");
  return 0;
}

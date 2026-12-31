// Whether every picture of a clip decodes with its RPU attached, under the
// decoder settings of segment_decode_render.c. test_rpu_padding.py runs it.
// Exit 0: all attached. Exit 3: a picture was refused or came without its RPU.
// Exit 1: the control itself failed.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>

static void require(int ok, const char *why) {
  if (!ok) {
    fprintf(stderr, "RPU padding control: %s\n", why);
    exit(1);
  }
}

int main(int argc, char **argv) {
  require(argc == 3 && (!strcmp(argv[2], "explode") ||
                        !strcmp(argv[2], "crccheck+explode")),
          "usage: test_rpu_padding CLIP explode|crccheck+explode");
  AVFormatContext *input = NULL;
  require(avformat_open_input(&input, argv[1], NULL, NULL) >= 0 &&
              avformat_find_stream_info(input, NULL) >= 0,
          "open clip");
  const AVCodec *codec = NULL;
  int index = av_find_best_stream(input, AVMEDIA_TYPE_VIDEO, -1, -1, &codec, 0);
  require(index >= 0 && codec && codec->id == AV_CODEC_ID_HEVC, "HEVC track");
  AVCodecContext *decoder = avcodec_alloc_context3(codec);
  AVFrame *frame = av_frame_alloc();
  AVPacket *packet = av_packet_alloc();
  require(decoder && frame && packet &&
              avcodec_parameters_to_context(
                  decoder, input->streams[index]->codecpar) >= 0,
          "decoder setup");
  decoder->thread_count = 1;
  decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
  if (!strcmp(argv[2], "crccheck+explode"))
    decoder->err_recognition |= AV_EF_CRCCHECK;
  require(avcodec_open2(decoder, codec, NULL) >= 0, "open decoder");
  int packets = 0, frames = 0, refused = 0, draining = 0;
  while (!draining) {
    int read = av_read_frame(input, packet);
    require(read >= 0 || read == AVERROR_EOF, "read clip");
    draining = read == AVERROR_EOF;
    if (!draining && packet->stream_index != index) {
      av_packet_unref(packet);
      continue;
    }
    packets += !draining;
    if (avcodec_send_packet(decoder, draining ? NULL : packet) < 0)
      refused++;
    av_packet_unref(packet);
    int status;
    while ((status = avcodec_receive_frame(decoder, frame)) >= 0) {
      frames++;
      if (!av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_RPU_BUFFER) ||
          !av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_METADATA))
        refused++;
      av_frame_unref(frame);
    }
    if (status != AVERROR(EAGAIN) && status != AVERROR_EOF)
      refused++;
  }
  require(packets > 0, "coded pictures");
  av_packet_free(&packet);
  av_frame_free(&frame);
  avcodec_free_context(&decoder);
  avformat_close_input(&input);
  return refused || frames != packets ? 3 : 0;
}

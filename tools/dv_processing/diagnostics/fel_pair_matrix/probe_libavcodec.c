// SPDX-License-Identifier: Apache-2.0
// What test_real_decoders.c needs from the installed libavcodec.
//
// It compiles only where a packet's opaque reference can ride to its frame
// and a frame carries a duration and a key flag. An older libavcodec, FFmpeg
// 5.1 for one, lacks those. It exits 0 only where an HEVC decoder and parser
// are built in, and 1 where they are not.
//
// tests/operations/test_fel_pair_matrix.py runs this first, so that a host
// without them skips the real-decoder test instead of failing to build it.
#include <libavcodec/avcodec.h>
#include <libavutil/frame.h>
#include <stdio.h>

int main(void) {
  AVPacket *packet = av_packet_alloc();
  AVFrame *frame = av_frame_alloc();
  if (!packet || !frame)
    return 2;
  // Named so that their absence is a compile error.
  int flags = AV_CODEC_FLAG_COPY_OPAQUE | AV_FRAME_FLAG_KEY;
  int used = flags != 0 && !packet->opaque_ref && !frame->opaque_ref &&
             frame->duration == 0;
  AVCodecParserContext *parser = av_parser_init(AV_CODEC_ID_HEVC);
  int hevc = parser && avcodec_find_decoder(AV_CODEC_ID_HEVC);
  av_parser_close(parser);
  av_frame_free(&frame);
  av_packet_free(&packet);
  if (!hevc)
    puts("no HEVC decoder or parser in this libavcodec");
  return used && hevc ? 0 : 1;
}

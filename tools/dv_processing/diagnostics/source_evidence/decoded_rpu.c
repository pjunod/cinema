// Fixture-only readback of the base frames from test_fel_seek.py.
// ffprobe identifies these side-data types but does not expose the RPU bytes.
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/dovi_meta.h>

static void require(int ok, const char *why) {
    if (!ok) {
        fprintf(stderr, "Decoded RPU control: %s\n", why);
        exit(1);
    }
}

static void receive(AVCodecContext *decoder, AVFrame *frame, int draining) {
    int status;
    while ((status = avcodec_receive_frame(decoder, frame)) == 0) {
        require(frame->pts != AV_NOPTS_VALUE && !(frame->flags & AV_FRAME_FLAG_CORRUPT),
                "missing timestamp or corrupt frame");
        int buffers = 0, records = 0;
        for (int i = 0; i < frame->nb_side_data; ++i) {
            buffers += frame->side_data[i]->type == AV_FRAME_DATA_DOVI_RPU_BUFFER;
            records += frame->side_data[i]->type == AV_FRAME_DATA_DOVI_METADATA;
        }
        require(buffers == 1 && records == 1, "ambiguous or missing frame metadata");
        const AVFrameSideData *raw = av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_RPU_BUFFER);
        const AVFrameSideData *meta = av_frame_get_side_data(frame, AV_FRAME_DATA_DOVI_METADATA);
        require(raw && raw->size && raw->size <= 4096 && meta, "missing or invalid side data");
        const AVDOVIDmData *level = av_dovi_find_level((const AVDOVIMetadata *)meta->data, 1);
        require(level != NULL, "missing level 1");
        printf("%" PRId64 " %" PRId64 " %d %d %d ", frame->pts, frame->duration,
               level->l1.min_pq, level->l1.max_pq, level->l1.avg_pq);
        for (size_t i = 0; i < raw->size; ++i)
            printf("%02x", raw->data[i]);
        putchar('\n');
        av_frame_unref(frame);
    }
    require(status == (draining ? AVERROR_EOF : AVERROR(EAGAIN)), "receive frame");
}

int main(void) {
    AVFormatContext *input = NULL;
    av_log_set_level(AV_LOG_ERROR);
    require(avformat_open_input(&input, "pipe:0", av_find_input_format("matroska"), NULL) >= 0 &&
            avformat_find_stream_info(input, NULL) >= 0 && input->nb_streams == 2,
            "expected two-track Matroska replay");
    const AVStream *base = input->streams[1];
    require(base->codecpar->codec_id == AV_CODEC_ID_HEVC &&
            base->time_base.num == 1 && base->time_base.den == 1000 &&
            base->codecpar->width == 64 && base->codecpar->height == 64, "base track");
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
    AVCodecContext *decoder = avcodec_alloc_context3(codec);
    AVFrame *frame = av_frame_alloc();
    AVPacket *packet = av_packet_alloc();
    require(codec && decoder && frame && packet &&
            avcodec_parameters_to_context(decoder, base->codecpar) >= 0, "decoder setup");
    decoder->thread_count = 1;
    decoder->pkt_timebase = base->time_base;
    decoder->err_recognition = AV_EF_CRCCHECK | AV_EF_EXPLODE;
    require(avcodec_open2(decoder, codec, NULL) >= 0, "open decoder");
    int status;
    while ((status = av_read_frame(input, packet)) == 0) {
        if (packet->stream_index == base->index) {
            require(avcodec_send_packet(decoder, packet) >= 0, "send packet");
            receive(decoder, frame, 0);
        }
        av_packet_unref(packet);
    }
    require(status == AVERROR_EOF && avcodec_send_packet(decoder, NULL) >= 0, "drain");
    receive(decoder, frame, 1);
    av_packet_free(&packet);
    av_frame_free(&frame);
    avcodec_free_context(&decoder);
    avformat_close_input(&input);
    return fflush(stdout) != 0;
}

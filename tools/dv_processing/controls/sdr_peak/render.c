// SPDX-License-Identifier: AGPL-3.0-only
// Exercise the real FFmpeg filters with analytic Profile 5 frames and independent metadata.
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "libavfilter/avfilter.h"
#include "libavfilter/buffersink.h"
#include "libavfilter/buffersrc.h"
#include "libavutil/dovi_meta.h"
#include "libavutil/error.h"
#include "libavutil/hwcontext.h"
#include "libavutil/mastering_display_metadata.h"

enum { WIDTH = 384, HEIGHT = 64, PATCHES = 12 };
static const double normal[PATCHES] = {
    0, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 18, 100, 600,
};
static const double low[PATCHES] = {
    0, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 3, 4, 5, 8,
};

static const double dim[PATCHES] = {
    0, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 18, 65, 95,
};
static const double black[PATCHES] = {0};

typedef struct Signal {
    double title_max;
    double scene_min;
    double scene_avg;
    double scene_max;
    unsigned max_cll;
    unsigned mastering_max;
} Signal;

typedef enum Output {
    BT2390_SDR,
    HABLE_SDR,
    BT2390_PQ,
} Output;

static void check(int ret, const char *what)
{
    if (ret < 0) {
        fprintf(stderr, "%s: %s\n", what, av_err2str(ret));
        exit(1);
    }
}

static double pq(double nits)
{
    const double power = pow(nits / 10000, 2610.0 / 16384);
    return pow((3424.0 / 4096 + 2413.0 / 128 * power) /
               (1 + 2392.0 / 128 * power), 2523.0 / 32);
}

static unsigned pq_code(double nits, unsigned scale)
{
    return lround(pq(nits) * scale);
}

static void add_dovi(AVFrame *frame, Signal signal)
{
    // Identity reshaping and the same P5 matrices as the existing analytic P5 fixture.
    static const int nonlinear[] = {8192, 799, 1681, 8192, -933, 1091, 8192, 267, -5545};
    static const int linear[] = {17081, -349, -349, -349, 17081, -349, -349, -349, 17081};
    size_t size;
    AVDOVIMetadata *metadata = av_dovi_metadata_alloc(&size);
    if (!metadata)
        check(AVERROR(ENOMEM), "allocate RPU");
    AVBufferRef *buffer = av_buffer_create((uint8_t *)metadata, size, NULL, NULL, 0);
    if (!buffer) {
        av_free(metadata);
        check(AVERROR(ENOMEM), "allocate RPU buffer");
    }
    if (!av_frame_new_side_data_from_buf(frame, AV_FRAME_DATA_DOVI_METADATA, buffer)) {
        av_buffer_unref(&buffer);
        check(AVERROR(ENOMEM), "attach RPU");
    }

    AVDOVIRpuDataHeader *header = av_dovi_get_header(metadata);
    *header = (AVDOVIRpuDataHeader){
        .rpu_type = 2, .rpu_format = 18, .coef_log2_denom = 23,
        .bl_video_full_range_flag = 1, .bl_bit_depth = 10, .el_bit_depth = 10,
        .vdr_bit_depth = 12, .disable_residual_flag = 1,
    };
    AVDOVIDataMapping *mapping = av_dovi_get_mapping(metadata);
    mapping->nlq_method_idc = AV_DOVI_NLQ_NONE;
    for (int c = 0; c < 3; c++) {
        mapping->curves[c] = (AVDOVIReshapingCurve){
            .num_pivots = 2, .pivots = {0, 1023},
            .poly_order = {1}, .poly_coef = {{0, 1 << 23}},
        };
    }
    AVDOVIColorMetadata *color = av_dovi_get_color(metadata);
    *color = (AVDOVIColorMetadata){
        .signal_eotf = 65535, .signal_bit_depth = 12,
        .signal_color_space = 2, .signal_full_range_flag = 1,
        .source_max_pq = pq_code(signal.title_max, 4095),
    };
    for (int i = 0; i < 3; i++)
        color->ycc_to_rgb_offset[i] = av_make_q(i != 0, 2);
    for (int i = 0; i < 9; i++) {
        color->ycc_to_rgb_matrix[i] = av_make_q(nonlinear[i], 8192);
        color->rgb_to_lms_matrix[i] = av_make_q(linear[i], 16384);
    }
    if (signal.scene_max >= 0) {
        metadata->num_ext_blocks = 1;
        AVDOVIDmData *ext = av_dovi_get_ext(metadata, 0);
        ext->level = 1;
        ext->l1.min_pq = pq_code(signal.scene_min, 4095);
        ext->l1.avg_pq = pq_code(signal.scene_avg, 4095);
        ext->l1.max_pq = pq_code(signal.scene_max, 4095);
    }
    if (signal.max_cll || signal.mastering_max) {
        AVContentLightMetadata *cll = av_content_light_metadata_create_side_data(frame);
        AVMasteringDisplayMetadata *md = av_mastering_display_metadata_create_side_data(frame);
        if (!cll || !md)
            check(AVERROR(ENOMEM), "attach HDR metadata");
        cll->MaxCLL = signal.max_cll;
        md->has_luminance = signal.mastering_max != 0;
        md->min_luminance = av_make_q(1, 10000);
        md->max_luminance = av_make_q(signal.mastering_max, 1);
    }
}

static AVFrame *make_frame(int index, int metal, const double *patch, Signal signal)
{
    AVFrame *frame = av_frame_alloc();
    if (!frame)
        check(AVERROR(ENOMEM), "allocate input");
    frame->format = metal ? AV_PIX_FMT_P010 : AV_PIX_FMT_YUV420P10;
    frame->width = WIDTH;
    frame->height = HEIGHT;
    frame->pts = index;
    frame->color_primaries = AVCOL_PRI_BT2020;
    frame->color_trc = AVCOL_TRC_SMPTE2084;
    frame->colorspace = AVCOL_SPC_UNSPECIFIED;
    frame->color_range = AVCOL_RANGE_JPEG;
    check(av_frame_get_buffer(frame, 0), "allocate input pixels");

    // Neutral P5: both matrices have equal row sums. Invert the LMS adjustment.
    for (int y = 0; y < HEIGHT; y++) {
        uint16_t *row = (uint16_t *)(frame->data[0] + y * frame->linesize[0]);
        for (int x = 0; x < WIDTH; x++) {
            unsigned code = pq_code(patch[x / (WIDTH / PATCHES)] * 16384 / (17081 - 2 * 349), 1023);
            row[x] = code << (metal ? 6 : 0);
        }
    }
    for (int plane = 1; plane < (metal ? 2 : 3); plane++) {
        for (int y = 0; y < HEIGHT / 2; y++) {
            uint16_t *row = (uint16_t *)(frame->data[plane] + y * frame->linesize[plane]);
            for (int x = 0; x < (metal ? WIDTH : WIDTH / 2); x++)
                row[x] = 512 << (metal ? 6 : 0);
        }
    }
    add_dovi(frame, signal);
    return frame;
}

static void report(const char *name, const AVFrame *out, int hdr, int metal)
{
    uint64_t hash = UINT64_C(14695981039346656037);
    for (int plane = 0; plane < (metal ? 2 : 3); plane++) {
        int width = plane == 0 || metal ? WIDTH : WIDTH / 2;
        int height = plane == 0 ? HEIGHT : HEIGHT / 2;
        for (int y = 0; y < height; y++) {
            const uint8_t *row = out->data[plane] + y * out->linesize[plane];
            for (int x = 0; x < width * (hdr ? 2 : 1); x++) {
                hash ^= row[x];
                hash *= UINT64_C(1099511628211);
            }
        }
    }
    printf("%s %lld %016llx", name, (long long)out->pts, (unsigned long long)hash);
    const uint8_t *center = out->data[0] + (HEIGHT / 2) * out->linesize[0];
    for (int i = 0; i < PATCHES; i++) {
        const int x = (2 * i + 1) * WIDTH / (2 * PATCHES);
        int value = hdr ? ((const uint16_t *)center)[x] >> (metal ? 6 : 0) : center[x];
        printf(" %d", value);
    }
    putchar('\n');
}

static void run(const char *name, int metal, Output output, const double *patch,
                const Signal *signals, int count, unsigned explicit_peak)
{
    const int hdr = output == BT2390_PQ;
    AVFilterGraph *graph = avfilter_graph_alloc();
    AVFilterContext *src, *tone, *sink, *previous;
    AVBufferRef *device = NULL;
    char options[256];
    if (!graph)
        check(AVERROR(ENOMEM), "allocate graph");
    graph->nb_threads = 1;
    snprintf(options, sizeof(options), "video_size=%dx%d:time_base=1/24:pix_fmt=%s:range=pc",
             WIDTH, HEIGHT, metal ? "p010le" : "yuv420p10le");
    check(avfilter_graph_create_filter(&src, avfilter_get_by_name("buffer"), "src",
                                      options, NULL, graph), "create source");
    previous = src;
    if (metal) {
        check(av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_VIDEOTOOLBOX, NULL, NULL, 0),
              "create VideoToolbox device");
        AVFilterContext *upload = avfilter_graph_alloc_filter(graph, avfilter_get_by_name("hwupload"), "upload");
        if (!upload)
            check(AVERROR(ENOMEM), "allocate upload");
        upload->hw_device_ctx = av_buffer_ref(device);
        check(avfilter_init_str(upload, NULL), "init upload");
        check(avfilter_link(previous, 0, upload, 0), "link upload");
        previous = upload;
    }
    snprintf(options, sizeof(options),
             "tonemap=%s:transfer=%s:matrix=%s:primaries=%s:range=tv:format=%s:apply_dovi=1:require_dovi=1:peak=%u",
             output == HABLE_SDR ? "hable" : "bt2390", hdr ? "smpte2084" : "bt709",
             hdr ? "bt2020" : "bt709", hdr ? "bt2020" : "bt709",
             hdr ? (metal ? "p010le" : "yuv420p10le") : (metal ? "nv12" : "yuv420p"),
             explicit_peak);
    const AVFilter *filter = avfilter_get_by_name(metal ? "tonemap_videotoolbox" : "tonemapx");
    if (!filter)
        check(AVERROR_FILTER_NOT_FOUND, "locate tone mapper");
    check(avfilter_graph_create_filter(&tone, filter, name, options, NULL, graph), "create tone mapper");
    check(avfilter_link(previous, 0, tone, 0), "link tone mapper");
    check(avfilter_graph_create_filter(&sink, avfilter_get_by_name("buffersink"), "sink",
                                      NULL, NULL, graph), "create sink");
    check(avfilter_link(tone, 0, sink, 0), "link sink");
    check(avfilter_graph_config(graph, NULL), "configure graph");

    for (int i = 0; i < count; i++) {
        AVFrame *input = make_frame(i, metal, patch, signals[i]);
        AVFrame *out = av_frame_alloc();
        if (!out)
            check(AVERROR(ENOMEM), "allocate output");
        check(av_buffersrc_add_frame(src, input), "submit frame");
        av_frame_free(&input);
        check(av_buffersink_get_frame(sink, out), "receive frame");
        if (metal) {
            AVFrame *downloaded = av_frame_alloc();
            if (!downloaded)
                check(AVERROR(ENOMEM), "allocate downloaded output");
            check(av_hwframe_transfer_data(downloaded, out, 0), "download output pixels");
            check(av_frame_copy_props(downloaded, out), "copy output properties");
            av_frame_free(&out);
            out = downloaded;
        }
        if (out->pts != i || out->color_trc != (hdr ? AVCOL_TRC_SMPTE2084 : AVCOL_TRC_BT709))
            check(AVERROR_INVALIDDATA, "verify output PTS and transfer");
        report(name, out, hdr, metal);
        av_frame_free(&out);
    }

    avfilter_graph_free(&graph);
    av_buffer_unref(&device);
}

int main(int argc, char **argv)
{
    if (argc != 2 || (strcmp(argv[1], "cpu") && strcmp(argv[1], "metal"))) {
        fprintf(stderr, "usage: %s cpu|metal\n", argv[0]);
        return 2;
    }
    av_log_set_level(AV_LOG_DEBUG);
    int metal = !strcmp(argv[1], "metal");
    Signal valid = {600, 0, 18, 600, 0, 0};
    Signal corrupt_l1 = {600, 0, 18, 0.1, 0, 0};
    Signal low_l1 = {600, 0, 1, 8, 0, 0};
    Signal ordered_but_stale = {600, 0, 0.05, 0.1, 0, 0};
    Signal no_l1 = {600, 0, 0, -1, 0, 0};
    Signal dark[] = {low_l1, low_l1, low_l1};
    Signal dim_light[] = {{1000, 0, 4, 95, 0, 0}, {1000, 0, 4, 95, 0, 0}};
    Signal dim_disordered[] = {{1000, 5, 4, 95, 0, 0}, {1000, 5, 4, 95, 0, 0}};
    Signal pure_black[] = {{600, 0, 0, 0, 0, 0}, {600, 0, 0, 0, 0, 0}};
    Signal changing[] = {valid, corrupt_l1, valid, corrupt_l1, valid};
    Signal coherent_mismatch[] = {valid, ordered_but_stale, valid};
    Signal repaired_low[] = {{8, 0, 1, 0, 0, 0}, {8, 0, 1, 0, 0, 0}};
    Signal no_l1_no_l0[] = {{0, 0, 0, -1, 0, 0}, {0, 0, 0, -1, 0, 0}};
    Signal corrupted_first[] = {corrupt_l1, corrupt_l1, corrupt_l1};
    Signal missing_all[] = {{0, 0, 18, 0, 0, 0}, {0, 0, 18, 0, 0, 0}};
    Signal max_cll[] = {{0, 0, 18, 0, 600, 4000}, {0, 0, 18, 0, 600, 4000}};
    Signal mastering[] = {{0, 0, 18, 0, 0, 600}, {0, 0, 18, 0, 0, 600}};
    Signal bad_cll[] = {{0, 0, 18, 0, 15000, 600}, {0, 0, 18, 0, 15000, 600}};
    Signal nominal[] = {{1000, 0, 18, 1000, 0, 0}, {1000, 0, 18, 1000, 0, 0}};
    Signal low_title[] = {{8, 0, 1, -1, 0, 0}, {8, 0, 1, -1, 0, 0}};
    run("valid", metal, BT2390_SDR, normal, &valid, 1, 0);
    run("no_l1", metal, BT2390_SDR, normal, &no_l1, 1, 0);
    run("corrupt_l1", metal, BT2390_SDR, normal, changing, 5, 0);
    run("corrupt_first", metal, BT2390_SDR, normal, corrupted_first, 3, 0);
    run("ordered_but_stale", metal, BT2390_SDR, normal, coherent_mismatch, 3, 0);
    run("low_repair", metal, BT2390_SDR, low, repaired_low, 2, 0);
    run("both_missing", metal, BT2390_SDR, normal, no_l1_no_l0, 2, 0);
    run("low_light", metal, BT2390_SDR, low, dark, 3, 0);
    run("dim_light", metal, BT2390_SDR, dim, dim_light, 2, 0);
    run("dim_disordered", metal, BT2390_SDR, dim, dim_disordered, 2, 0);
    run("dim_nominal", metal, BT2390_SDR, dim, nominal, 2, 0);
    run("black", metal, BT2390_SDR, black, pure_black, 2, 0);
    run("low_title", metal, BT2390_SDR, low, low_title, 2, 0);
    run("cll", metal, BT2390_SDR, normal, max_cll, 2, 0);
    run("mastering", metal, BT2390_SDR, normal, mastering, 2, 0);
    run("bad_cll", metal, BT2390_SDR, normal, bad_cll, 2, 0);
    run("nominal", metal, BT2390_SDR, normal, nominal, 2, 0);
    run("missing", metal, BT2390_SDR, normal, missing_all, 2, 0);
    run("override", metal, BT2390_SDR, normal, changing, 5, 400);
    run("hable", metal, HABLE_SDR, normal, changing, 5, 0);
    run("pq_out", metal, BT2390_PQ, normal, changing, 5, 0);
    run("pq_out_missing", metal, BT2390_PQ, normal, missing_all, 2, 0);
    return 0;
}

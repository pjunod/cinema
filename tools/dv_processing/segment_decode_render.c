#define _POSIX_C_SOURCE 200809L
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#endif
// Finite timestamped source segment -> persistent native-plane FEL renderer.
// No fixture-definition hashes, test variants, production route or publication.
#include "fel_renderer.h"
#include "base_dv_renderer.h"
#include "nut_timing.h"
#include <errno.h>
#include <fcntl.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavformat/avformat.h>
#include <libavutil/dovi_meta.h>
#include <libavutil/hwcontext.h>
#ifdef __linux__
#include <libavutil/hwcontext_vaapi.h>
#endif
#include <libavutil/opt.h>
#include <libavutil/sha.h>
#include <libavutil/time.h>
#include <limits.h>
#include <sys/stat.h>
#include <pthread.h>
#include <unistd.h>
#ifdef __linux__
#include <va/va.h>
#endif

#define PAIR_WINDOW 16
static bool base_only;
static int source_profile;
static int expected_w[2], expected_h[2], frame_cap, emitted;
static bool debug_frames, initialized, window_mode, window_done, first_pair;
static bool source_eof, discover_el;
// CPU-only statistics and diagnostics (refit_mode.h).
// Decoded pairs go to refit_pairs instead of the renderer.
static bool refit_mode;
// Frame workers per layer decoder in --refit-stats (--threads N).
static int refit_threads = 4;
static void refit_pairs(void);
// GPU decode: PLURX_DV_DECODE_DEVICE names the admitted VA-API render node.
// Surfaces stay on the GPU and are mapped into the renderer; a host copy of
// a decoded 4K picture costs more than software decoding it.
// Without a usable device the helper decodes in software, as before GPU
// decode existed, and says why in its decoder trace.
static AVBufferRef *hw_device;
static bool hw_fell_back;
static const char *software_reason = "no-decode-device";
static struct dv_decoder_evidence decoder_evidence[2];
static FILE *decoder_evidence_output;
static int decoder_evidence_workers;
static bool vaapi_requested;
static unsigned preroll, paired, preroll_cap;
static FILE *stage_output;
static int64_t stage_started_us;
// Per-frame stage rows (frame_stages.tsv), diagnostic only like stages.tsv:
// where each emitted frame's wall time went, so a slow window shows whether
// decode, GPU submission, the GPU itself or the encoder pipe set its pace.
// The writer thread writes the frame rows and the main thread the closing gpu
// row after joining it. Nothing reads them back to decide anything.
static FILE *frame_stage_output;
static int64_t frame_stage_mark_us, frame_render_started_us, frame_stage_carried_us;

// The daemon reads these optional diagnostics even if the window is refused.
// Flush each mark while its stage is still observable.
static void mark_stage(const char *name) {
  if (!stage_output)
    return;
  int64_t elapsed_us = av_gettime_relative() - stage_started_us;
  if (elapsed_us >= 0) {
    fprintf(stage_output, "%s\t%lld\t%u\t%u\t%d\n", name,
            (long long)elapsed_us, preroll, paired, emitted);
    fflush(stage_output);
  }
}
struct rational {
  int64_t num;
  int den;
};
static struct rational window_start, window_end;
static int64_t first_emitted_pts = AV_NOPTS_VALUE,
               last_emitted_end = AV_NOPTS_VALUE, boundary_pts = AV_NOPTS_VALUE;
#include "movie_source_io.h"
#include "source_reader.h"
static struct budget_io movie_io = {.fd = -1, .upstream = -1};
static AVIOContext *movie_avio;
static struct source_reader movie_reader = SOURCE_READER_INITIALIZER;
static struct movie_source_interrupt movie_interrupt = {.read_fd = -1, .write_fd = -1};
static bool movie_interrupt_initialized;

static FILE *rgb_output, *timing_output;
static AVFormatContext *nut_output;
static AVStream *nut_stream;
static int64_t output_pts, output_duration, nut_tick_scale;
static int64_t last_pts = AV_NOPTS_VALUE;
static AVRational source_time_base;
static struct rational source_origin;
static int64_t source_origin_ticks;
static const char *source_origin_provenance;
struct coded_input {
  int64_t pts, duration;
  char packet_sha[65], rpu_sha[65], base_vcl_sha[65];
  bool emitted;
};
// A window run renders consecutive windows in one process (--window-run).
// Window 0 is the argv window; each later window starts where the previous
// ends and has its own private directory and NUT output. Per-window state
// below always describes the current window; coded inputs are kept per
// window because demux runs ahead of the renderer.
#define RUN_MAX 8
static int run_windows = 1, run_current;
static struct rational run_ends[RUN_MAX];
static int run_dirs[RUN_MAX];
static const char *run_nuts[RUN_MAX], *run_dir_paths[RUN_MAX];
static uint64_t run_bytes_base;
// The first window's NUT output is usually an inherited descriptor named by
// /proc/self/fd/N. Its encoder reads to end of input, so a run must close
// this inherited copy when the first window ends, not when the helper exits.
static int run_inherited_nut = -1;
static struct coded_input coded_sets[RUN_MAX][64];
static unsigned coded_counts[RUN_MAX], coded_printed[RUN_MAX];
// Demux reads ahead into later run windows. A coded AU a single-window helper
// for the current window would never inspect cannot refuse it: the first
// refusal of each later window is kept and applied when that window begins.
static const char *run_refusals[RUN_MAX];
// The exit status each kept refusal applies: 1, or DV_EXIT_PAIRING.
static int run_refusal_exits[RUN_MAX];
#define coded_window coded_sets[run_current]
#define coded_count coded_counts[run_current]

struct layer {
  AVBSFContext *split;
  AVCodecContext *decoder;
  AVFrame *queue[PAIR_WINDOW];
  int count, index;
};
static struct layer layers[2];
// Matroska commonly exposes a selected track's endpoint through DURATION
// while leaving AVStream.duration unknown. Parse only its fixed decimal clock;
// the container/audio maximum cannot stand in for this video declaration.
static int video_duration_ns(const char *text, int64_t *duration) {
  if (!text) return 0;
  size_t length = strnlen(text, 33);
  if (length < 18 || length > 25) return 0;
  size_t hours_digits = length - 16;
  if (text[hours_digits] != ':' || text[hours_digits + 3] != ':' ||
      text[hours_digits + 6] != '.') return 0;
  int64_t hours = 0, minute = 0, second = 0, fraction = 0;
  for (size_t i = 0; i < length; i++) {
    if (i == hours_digits || i == hours_digits + 3 || i == hours_digits + 6) continue;
    if (text[i] < '0' || text[i] > '9') return 0;
    int digit = text[i] - '0';
    if (i < hours_digits) hours = hours * 10 + digit;
    else if (i < hours_digits + 3) minute = minute * 10 + digit;
    else if (i < hours_digits + 6) second = second * 10 + digit;
    else fraction = fraction * 10 + digit;
  }
  if (minute >= 60 || second >= 60 || hours > INT64_MAX / 3600000000000LL) return 0;
  int64_t tail = (minute * 60 + second) * 1000000000LL + fraction;
  int64_t whole = hours * 3600000000000LL;
  if (whole > INT64_MAX - tail || whole + tail <= 0) return 0;
  *duration = whole + tail;
  return 1;
}

// need()'s exit status. --refit-stats changes it around the checks that
// refuse the title's content (refit_mode.h), and need_pairing() for a pairing
// refusal in every mode; every other refusal is 1.
static int refusal_exit = 1;
static void finish_decoder_evidence(const char *outcome) {
  if (!decoder_evidence_output)
    return;
  for (int k = 0; k < decoder_evidence_workers; k++)
    dv_write_decoder_evidence(decoder_evidence_output, &decoder_evidence[k], k,
                              vaapi_requested ? "vaapi" : "software",
                              hw_device ? "" : software_reason, outcome);
  if (fclose(decoder_evidence_output) != 0)
    fprintf(stderr, "Could not finish decoder-evidence.jsonl\n");
  decoder_evidence_output = NULL;
}
static void need(int ok, const char *reason) {
  if (!ok) {
    fprintf(stderr, "Segment refused: %s\n", reason);
    // A refusal invalidates every output. Terminate threads together rather
    // than closing a source/driver descriptor underneath an active reader.
    // The parent still requires actual reap and SourceInput settlement.
    fflush(stdout);
    fflush(stderr);
    _exit(refusal_exit);
  }
}
// The decode thread owns the receipt. The writer also calls need() and may
// fail while a decoder is still updating its observations.
static void need_decoder(int ok, const char *reason) {
  if (!ok) {
    finish_decoder_evidence("refused");
    need(0, reason);
  }
}
// need() for a pairing refusal: the base and enhancement layers' pictures do
// not pair one to one. That is a coded AU without exactly one EL picture,
// decoded pictures whose PTS or duration differ, or one layer a whole pair
// window ahead of the other. The same bits refuse the same way every time, so
// it has its own exit status: the daemon records a typed, durable pairing
// refusal rather than a generic, retryable failure. Still fail-closed: the
// refusal discards every output, exactly as need() does.
#define DV_EXIT_PAIRING 4
static void need_pairing(int ok, const char *reason) {
  if (!ok) {
    refusal_exit = DV_EXIT_PAIRING;
    need(0, reason);
  }
}
static struct rational rational(const char *text) {
  char *end;
  errno = 0;
  long long n = strtoll(text, &end, 10);
  need(!errno && end != text && *end == '/' && n >= 0,
       "nonnegative exact window rational");
  const char *den = end + 1;
  errno = 0;
  long d = strtol(den, &end, 10);
  need(!errno && end != den && *end == 0 && d > 0 && d <= INT_MAX,
       "bounded window denominator");
  return (struct rational){n, (int)d};
}
// Convert the frozen held-probe epoch exactly; never round it onto a different
// source clock or infer it from mutable partial-demux AVStream timestamps.
static int origin_in_source_ticks(struct rational origin, AVRational clock,
                                 int64_t *ticks) {
  if (origin.num < 0 || origin.den <= 0 || clock.num <= 0 || clock.den <= 0)
    return 0;
  __int128 numerator = (__int128)origin.num * clock.den;
  __int128 denominator = (__int128)origin.den * clock.num;
  if (numerator % denominator || numerator / denominator > INT64_MAX)
    return 0;
  *ticks = (int64_t)(numerator / denominator);
  return 1;
}
static int bind_source_origin(bool held, struct rational supplied,
                              const AVStream *stream, struct rational *origin,
                              int64_t *ticks) {
  if (!held) {
    // Private legacy zero-origin controls carry no held-probe authority. Only
    // their actually observed zero is meaningful; unknown/nonzero still refuse.
    if (stream->start_time != 0)
      return 0;
    supplied = (struct rational){0, 1};
  }
  if (!origin_in_source_ticks(supplied, stream->time_base, ticks))
    return 0;
  *origin = supplied;
  return 1;
}
static int declared_video_endpoint(int64_t origin, int64_t duration,
                                   int64_t *endpoint) {
  if (origin < 0 || duration <= 0 || origin > INT64_MAX - duration)
    return 0;
  *endpoint = origin + duration;
  return 1;
}
static int compare_window(int64_t pts, struct rational value) {
  return av_compare_ts(pts, source_time_base, value.num,
                       (AVRational){1, value.den});
}
static ssize_t movie_reader_raw_read(void *opaque, uint8_t *buffer, size_t size) {
  int result = movie_read(opaque, buffer, (int)size);
  return result == AVERROR_EOF ? 0 : result;
}
static int64_t movie_reader_raw_seek(void *opaque, int64_t offset, int whence) {
  return movie_seek(opaque, offset, whence);
}
static uint64_t movie_reader_charged(void *opaque) {
  struct budget_io *io = opaque;
  return io->remote ? io->requested_bytes : io->bytes;
}
static int movie_reader_prepare(void *opaque) {
  struct budget_io *io = opaque;
  if (!movie_interrupt_initialized) {
    int result = movie_source_interrupt_init(&movie_interrupt);
    if (result < 0) return result;
    movie_interrupt_initialized = true;
  }
  io->interrupt = &movie_interrupt;
  return movie_source_interrupt_reset(&movie_interrupt);
}
static void movie_reader_interrupt(void *opaque) {
  struct budget_io *io = opaque;
  if (io->interrupt) movie_source_interrupt_stop(io->interrupt);
}
static struct source_reader_io movie_reader_source = {
  .context = &movie_io, .read = movie_reader_raw_read, .seek = movie_reader_raw_seek,
  .charged = movie_reader_charged, .limit = WINDOW_READ_LIMIT,
  .exhausted = &movie_io.exhausted, .prepare = movie_reader_prepare,
  .interrupt = movie_reader_interrupt,
};
static int queued_movie_read(void *opaque, uint8_t *buffer, int size) {
  if (size <= 0) return AVERROR(EINVAL);
  if (!movie_reader.active) return movie_read(opaque, buffer, size);
  ssize_t result = source_reader_read(&movie_reader, buffer, (size_t)size);
  return result == 0 ? AVERROR_EOF : (int)result;
}
static int64_t queued_movie_seek(void *opaque, int64_t offset, int whence) {
  if ((whence & AVSEEK_SIZE) || !movie_reader.active)
    return movie_seek(opaque, offset, whence);
  return source_reader_seek(&movie_reader, &movie_reader_source,
                            offset, whence & ~AVSEEK_FORCE);
}
static void open_movie_io(AVFormatContext *input, const char *source) {
  need(movie_source_open(&movie_io, source) >= 0,
       "held seekable movie source or private source capability");
  uint8_t *buffer = av_malloc(65536);
  need(buffer != NULL, "bounded movie IO buffer");
  movie_avio = avio_alloc_context(buffer, 65536, 0, &movie_io, queued_movie_read, NULL,
                                  queued_movie_seek);
  if (!movie_avio) av_free(buffer);
  need(movie_avio != NULL, "movie IO context");
  input->pb = movie_avio;
  input->flags |= AVFMT_FLAG_CUSTOM_IO;
  need(movie_source_bind_demuxer(input) >= 0, "closed demux protocol authority");
}
// A queued export may still be sampling the decoded surfaces of the frame
// just rendered; references held here keep the decoder from reusing them
// until that frame has been written.
static AVFrame *held[2];
static void release_held(void) {
  for (int k = 0; k < 2; k++)
    av_frame_free(&held[k]);
}
static void hold_rendered_pair(void) {
  release_held();
  for (int k = 0; k < (base_only ? 1 : 2); k++) {
    held[k] = av_frame_clone(layers[k].queue[0]);
    need(held[k] != NULL, "rendered surface hold");
  }
}
static void drop_pair(void) {
  for (int k = 0; k < (base_only ? 1 : 2); k++) {
    av_frame_free(&layers[k].queue[0]);
    layers[k].count--;
    memmove(layers[k].queue, layers[k].queue + 1,
            (size_t)layers[k].count * sizeof(AVFrame *));
  }
}
// A blocked pipe provides backpressure without a frame queue: at most one
// frame is being written while the next is rendered.
static void write_frame(const uint8_t *rgb, size_t bytes, int64_t pts,
                        int64_t duration);
// Exported frames are written to the encoder pipe on a writer thread, so a
// frame's 25 MB pipe write overlaps the next frame's decode and GPU work. The
// yuv420p10 export downloads into alternating buffers, and a frame is queued
// only once the writer has finished the frame before it, so the buffer being
// written is never the one being downloaded into. Any other export frees its
// buffer when the sink returns, so it waits for its own write.
static pthread_t writer_thread;
static pthread_mutex_t writer_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t writer_cond = PTHREAD_COND_INITIALIZER;
static struct {
  const uint8_t *data;
  pl_buf buf;
  size_t bytes;
  int64_t pts, duration;
  // The render thread's spans for this frame (frame_stages.tsv).
  int frame;
  int64_t between_us, submit_us, handoff_us;
  bool pending, busy, stop;
} writer;
// frame, pts ticks, then microseconds: decode, pairing and bookkeeping
// since the previous frame's handoff (the first frame's starts at GPU
// readiness); render-thread GPU submission up to the export handoff; waiting
// for the writer to finish the frame before (encoder pipe backpressure);
// then on the writer thread, waiting for this frame's download to complete
// and the blocking NUT write into the encoder pipe.
static void write_frame_stages(int frame, int64_t pts, int64_t between_us, int64_t submit_us,
                               int64_t handoff_us, int64_t gpu_wait_us, int64_t write_us) {
  if (!frame_stage_output)
    return;
  fprintf(frame_stage_output, "frame\t%d\t%lld\t%lld\t%lld\t%lld\t%lld\t%lld\n", frame,
          (long long)pts, (long long)between_us, (long long)submit_us, (long long)handoff_us,
          (long long)gpu_wait_us, (long long)write_us);
  fflush(frame_stage_output);
}
// End a window's frame_stages.tsv with composition's GPU pass times over that
// window (v_luma, v_chroma, luma, chroma, each as total ns and answered
// queries), then close it. Only pq-ccm001-* windows compose, so only they
// have timers and a gpu row. The writer must be idle.
static void finish_frame_stages(void) {
  if (!frame_stage_output)
    return;
  if (!base_only && context.gpu && fel_compose_gpu.timer[0]) {
    fel_compose_timing_drain(context.gpu);
    fprintf(frame_stage_output, "gpu");
    for (int k = 0; k < 4; k++) {
      fprintf(frame_stage_output, "\t%llu\t%u",
              (unsigned long long)fel_compose_gpu.timing_ns[k], fel_compose_gpu.timing_samples[k]);
      fel_compose_gpu.timing_ns[k] = 0;
      fel_compose_gpu.timing_samples[k] = 0;
    }
    fprintf(frame_stage_output, "\n");
  }
  fclose(frame_stage_output);
  frame_stage_output = NULL;
}
static void *writer_main(void *unused) {
  (void)unused;
  pthread_mutex_lock(&writer_lock);
  for (;;) {
    while (!writer.pending && !writer.stop)
      pthread_cond_wait(&writer_cond, &writer_lock);
    if (!writer.pending)
      break;
    const uint8_t *data = writer.data;
    pl_buf buf = writer.buf;
    size_t bytes = writer.bytes;
    int64_t pts = writer.pts, duration = writer.duration;
    int frame = writer.frame;
    int64_t between_us = writer.between_us, submit_us = writer.submit_us,
            handoff_us = writer.handoff_us;
    writer.pending = false;
    writer.busy = true;
    pthread_mutex_unlock(&writer_lock);
    int64_t waiting = av_gettime_relative();
    dv_yuv10_wait_buffer(buf);
    int64_t writing = av_gettime_relative();
    write_frame(data, bytes, pts, duration);
    write_frame_stages(frame, pts, between_us, submit_us, handoff_us, writing - waiting,
                       av_gettime_relative() - writing);
    pthread_mutex_lock(&writer_lock);
    writer.busy = false;
    pthread_cond_broadcast(&writer_cond);
  }
  pthread_mutex_unlock(&writer_lock);
  return NULL;
}
static void writer_wait_idle(void) {
  pthread_mutex_lock(&writer_lock);
  while (writer.pending || writer.busy)
    pthread_cond_wait(&writer_cond, &writer_lock);
  pthread_mutex_unlock(&writer_lock);
}
static void write_rgb(const uint8_t *rgb, size_t bytes, void *unused) {
  (void)unused;
  int64_t handing = av_gettime_relative();
  writer_wait_idle();
  int64_t handed = av_gettime_relative();
  // The previous frame is written, so the GPU has finished reading its
  // decoded surfaces.
  release_held();
  pthread_mutex_lock(&writer_lock);
  writer.frame = emitted;
  writer.between_us = frame_render_started_us - frame_stage_mark_us;
  writer.submit_us = handing - frame_render_started_us;
  writer.handoff_us = handed - handing + frame_stage_carried_us;
  frame_stage_carried_us = 0;
  frame_stage_mark_us = handed;
  writer.data = rgb;
  writer.buf = EXPORT_YUV10 ? dv_yuv10_context.frame_buf : NULL;
  writer.bytes = bytes;
  writer.pts = output_pts;
  writer.duration = output_duration;
  writer.pending = true;
  pthread_cond_broadcast(&writer_cond);
  pthread_mutex_unlock(&writer_lock);
  if (!EXPORT_YUV10) {
    // This export waits for its own write; that wait is encoder pipe
    // backpressure, counted in the next frame's handoff, not its decode.
    writer_wait_idle();
    int64_t written = av_gettime_relative();
    frame_stage_carried_us = written - handed;
    frame_stage_mark_us = written;
  }
}
static void writer_start(void) {
  dv_threads_live = true;
  need(pthread_create(&writer_thread, NULL, writer_main, NULL) == 0,
       "export writer thread");
}
static void writer_finish(void) {
  pthread_mutex_lock(&writer_lock);
  writer.stop = true;
  pthread_cond_broadcast(&writer_cond);
  pthread_mutex_unlock(&writer_lock);
  need(pthread_join(writer_thread, NULL) == 0, "export writer join");
  dv_threads_live = false;
}
static void write_frame(const uint8_t *rgb, size_t bytes, int64_t pts,
                        int64_t duration) {
  if (!nut_output) {
    need(fwrite(rgb, 1, bytes, rgb_output) == bytes, "RGB frame write");
    return;
  }
  need(bytes <= INT_MAX && pts >= 0 && duration > 0,
       "bounded nonnegative NUT presentation interval");
  AVPacket *packet = av_packet_alloc();
  need(packet != NULL, "NUT packet allocation");
  packet->data = (uint8_t *)rgb;
  packet->size = (int)bytes;
  packet->stream_index = nut_stream->index;
  need(nut_scale_interval(pts, duration, nut_tick_scale,
                          &packet->pts, &packet->duration),
       "NUT timestamp interval overflow");
  packet->dts = packet->pts;
  packet->flags = AV_PKT_FLAG_KEY;
  // av_write_frame does not take packet ownership. There is a single stream,
  // so interleaving would only introduce an unnecessary buffering boundary.
  int result = av_write_frame(nut_output, packet);
  packet->data = NULL;
  packet->size = 0;
  av_packet_free(&packet);
  need(result >= 0, "streamed NUT packet write");
  avio_flush(nut_output->pb);
  need(nut_output->pb->error >= 0, "streamed NUT pipe flush");
}
static void open_nut(const char *path) {
  need(avformat_alloc_output_context2(&nut_output, NULL, "nut", path) >= 0 &&
           nut_output,
       "NUT output context");
  nut_stream = avformat_new_stream(nut_output, NULL);
  need(nut_stream != NULL, "NUT video stream");
  nut_stream->time_base = source_time_base;
  AVCodecParameters *p = nut_stream->codecpar;
  p->codec_type = AVMEDIA_TYPE_VIDEO;
  p->codec_id = AV_CODEC_ID_RAWVIDEO;
  enum AVPixelFormat format = EXPORT_YUV10 ? AV_PIX_FMT_YUV420P10LE : AV_PIX_FMT_RGB48LE;
  p->format = format;
  p->codec_tag = avcodec_pix_fmt_to_codec_tag(format);
  need(p->codec_tag != 0, "explicit raw NUT pixel tag");
  p->width = EXPORT_WIDTH;
  p->height = EXPORT_HEIGHT;
  p->bits_per_coded_sample = EXPORT_YUV10 ? 15 : 48;
  p->color_primaries = dv_target.sdr ? AVCOL_PRI_BT709 : AVCOL_PRI_BT2020;
  // H.273 has no pure gamma-2.4 identifier; conventional SDR is BT.709.
  p->color_trc = dv_target.sdr ? AVCOL_TRC_BT709 : AVCOL_TRC_SMPTE2084;
  p->color_space = EXPORT_YUV10 ? (dv_target.sdr ? AVCOL_SPC_BT709 : AVCOL_SPC_BT2020_NCL) : AVCOL_SPC_RGB;
  p->color_range = EXPORT_YUV10 ? AVCOL_RANGE_MPEG : AVCOL_RANGE_JPEG;
  if (EXPORT_YUV10)
    p->chroma_location = AVCHROMA_LOC_LEFT;
  need(avio_open(&nut_output->pb, path, AVIO_FLAG_WRITE) >= 0,
       "NUT output open");
  need(avformat_write_header(nut_output, NULL) >= 0, "NUT output header");
  // Refuse a muxer time-base change that would round a source tick.
  need(
      source_time_base.num > 0 && source_time_base.den > 0 &&
          nut_stream->time_base.num > 0 && nut_stream->time_base.den > 0 &&
          ((int64_t)source_time_base.num * nut_stream->time_base.den) %
                  ((int64_t)source_time_base.den * nut_stream->time_base.num) ==
              0,
      "NUT must preserve exact source time ticks");
  nut_tick_scale = ((int64_t)source_time_base.num * nut_stream->time_base.den) /
                   ((int64_t)source_time_base.den * nut_stream->time_base.num);
}
static int number(const char *s, int low, int high) {
  char *end = NULL;
  errno = 0;
  long n = strtol(s, &end, 10);
  need(!errno && end != s && *end == 0 && n >= low && n <= high,
       "bounded numeric argument");
  return (int)n;
}
static enum pl_chroma_location chroma(enum AVChromaLocation value) {
  switch (value) {
  case AVCHROMA_LOC_LEFT:
    return PL_CHROMA_LEFT;
  case AVCHROMA_LOC_CENTER:
    return PL_CHROMA_CENTER;
  case AVCHROMA_LOC_TOPLEFT:
    return PL_CHROMA_TOP_LEFT;
  default:
    need(0, "unsupported or undeclared native chroma location");
    return PL_CHROMA_LEFT;
  }
}
static uint16_t *pack(const AVFrame *frame) {
  if (frame->format == AV_PIX_FMT_VAAPI) {
    AVFrame *host = av_frame_alloc();
    need(host && av_hwframe_transfer_data(host, frame, 0) >= 0 &&
             host->format == AV_PIX_FMT_P010LE,
         "diagnostic decoded surface download");
    uint16_t *out = pack(host);
    av_frame_free(&host);
    return out;
  }
  size_t count = (size_t)frame->width * frame->height * 3 / 2;
  uint16_t *out = malloc(count * 2);
  need(out != NULL, "native pair allocation");
  size_t at = 0;
  if (frame->format == AV_PIX_FMT_P010LE) {
    // Same planar ten-bit codes the software decoder produces.
    for (int y = 0; y < frame->height; y++) {
      const uint16_t *row = (const uint16_t *)(frame->data[0] + (size_t)y * frame->linesize[0]);
      for (int x = 0; x < frame->width; x++) out[at++] = row[x] >> 6;
    }
    size_t u = at, v = at + count / 6;
    for (int y = 0; y < frame->height / 2; y++) {
      const uint16_t *row = (const uint16_t *)(frame->data[1] + (size_t)y * frame->linesize[1]);
      for (int x = 0; x < frame->width / 2; x++) {
        out[u++] = row[2 * x] >> 6;
        out[v++] = row[2 * x + 1] >> 6;
      }
    }
    return out;
  }
  for (int c = 0; c < 3; c++) {
    int w = c ? frame->width / 2 : frame->width,
        h = c ? frame->height / 2 : frame->height;
    for (int y = 0; y < h; y++) {
      need(frame->linesize[c] >= w * 2, "native line stride");
      memcpy(out + at, frame->data[c] + (size_t)y * frame->linesize[c],
             (size_t)w * 2);
      at += (size_t)w;
    }
  }
  return out;
}
#include "coded_au.h"
static void print_coded_inputs(void) {
  while (coded_printed[run_current] < coded_count) {
    const struct coded_input *input = &coded_window[coded_printed[run_current]++];
    printf("{\"kind\":\"coded_window_input\",\"pts_ticks\":%lld,\"duration_"
           "ticks\":%lld,\"packet_sha256\":\"%s\",\"rpu_sha256\":\"%s\","
           "\"base_vcl_sha256\":\"%s\"}\n",
           (long long)input->pts, (long long)input->duration, input->packet_sha,
           input->rpu_sha, input->base_vcl_sha);
  }
}
// Inside inspect_coded_au: refuse the current window exactly as before, or
// record a later run window's refusal and skip this AU.
// CODED_NEED_CLASS keeps the refusal's exit status with it (1 or
// DV_EXIT_PAIRING), so a read-ahead pairing refusal is still typed when its
// window begins.
#define CODED_NEED_CLASS(ok, reason, exit_status)                              \
  do {                                                                         \
    if (!(ok)) {                                                               \
      if (run_window <= run_current)                                           \
        refusal_exit = (exit_status);                                          \
      need(run_window > run_current, reason);                                  \
      if (!run_refusals[run_window]) {                                         \
        run_refusals[run_window] = reason;                                     \
        run_refusal_exits[run_window] = (exit_status);                         \
      }                                                                        \
      av_free(base_sha);                                                       \
      return;                                                                  \
    }                                                                          \
  } while (0)
#define CODED_NEED(ok, reason) CODED_NEED_CLASS(ok, reason, 1)
// Four-byte hvcC packet framing, one first slice per BL/EL picture and one
// fresh RPU. This independent coded-stage trace predates either decoder or GPU.
static void inspect_coded_au(const AVPacket *packet, int run_window,
                             bool in_window, bool trace) {
  struct AVSHA *base_sha = in_window ? av_sha_alloc() : NULL;
  need(!in_window || (base_sha && av_sha_init(base_sha, 256) == 0),
       "base-layer source witness SHA256");
  const char *refusal = NULL;
  struct coded_picture picture = inspect_coded_picture(
      packet, base_sha, refit_mode && base_only,
      run_window > run_current ? &refusal : NULL);
  CODED_NEED(!refusal, refusal);
  CODED_NEED(picture.bl == 1 && picture.rpus == 1 &&
                 (!base_only ||
                  (source_profile == 7 ? picture.el <= 1 : picture.el == 0)),
             "one required source picture and fresh RPU per coded AU");
  // A composing run needs exactly one EL picture beside each BL picture; an
  // AU without one (or with two) cannot pair.
  CODED_NEED_CLASS(base_only || picture.el == 1,
                   "one enhancement-layer picture per coded AU",
                   DV_EXIT_PAIRING);
  if (in_window) {
    unsigned *count = &coded_counts[run_window];
    struct coded_input *set = coded_sets[run_window];
    CODED_NEED(*count < (unsigned)frame_cap && *count < 64,
               "coded window frame cap exhausted");
    for (unsigned i = 0; i < *count; i++)
      CODED_NEED(set[i].pts != packet->pts, "duplicate coded window PTS");
    struct coded_input *input = &set[(*count)++];
    input->pts = packet->pts;
    input->duration = packet->duration;
    hash_bytes(packet->data, packet->size, input->packet_sha);
    hash_bytes(picture.rpu, picture.rpu_size, input->rpu_sha);
    finish_coded_vcl(base_sha, input->base_vcl_sha);
    // A later run window's inputs are printed into its own observations
    // when that window begins.
    if (trace && run_window == run_current)
      print_coded_inputs();
  }
}
#undef CODED_NEED
static void inspect_coded(const AVPacket *packet) {
  need(packet->pts != AV_NOPTS_VALUE && packet->duration > 0,
       "coded AU needs original PTS/positive duration");
  // Decode-order references can follow the requested presentation interval.
  // Their Dolby metadata does not describe any picture this window emits.
  int run_window = run_current;
  while (run_window < run_windows &&
         compare_window(packet->pts, run_ends[run_window]) >= 0)
    run_window++;
  if (run_window == run_windows)
    return;
  inspect_coded_au(packet, run_window,
                   run_window > run_current ||
                       compare_window(packet->pts, window_start) >= 0,
                   true);
}
// Whether a composing window's first access unit lets both decoders start: a
// base-layer restart (IRAP) must carry an enhancement-layer restart. When one
// layer has lost a picture, every later restart is displaced, and the
// enhancement decoder would reject its first picture as a generic, retryable
// failure. The coded types decide it before either decoder sees a packet.
// Never repairs the pairing. Anything else keeps its own refusal: framing
// inspect_coded() did not check, a start on a base picture that is no restart,
// or a unit with no enhancement picture.
static bool layers_restart_together(const AVPacket *packet) {
  bool base = false, enhancement = false, seen = false;
  size_t size = (size_t)packet->size, at = 0;
  while (size - at >= 4) {
    const uint8_t *p = packet->data + at;
    uint32_t n = (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 |
                 (uint32_t)p[2] << 8 | p[3];
    at += 4;
    if (n < 2 || n > size - at)
      return true;
    p = packet->data + at;
    int type = (p[0] >> 1) & 63;
    if (type < 32) {
      base |= type >= 16 && type <= 23;
    } else if (type == 63 && n >= 4) {
      int inner = (p[2] >> 1) & 63;
      if (inner < 32) {
        seen = true;
        enhancement |= inner >= 16 && inner <= 23;
      }
    }
    at += n;
  }
  return !base || !seen || enhancement;
}
static const char *current_decoder_mode(void) {
  return !hw_device       ? "software"
         : hw_fell_back    ? "vaapi-software-fallback"
         : dv_hw_host_copy ? "vaapi-host-copy"
                           : "vaapi";
}
static const char *current_decoder_reason(void) {
  return !hw_device       ? software_reason
         : hw_fell_back    ? "no-gpu-surface-offered"
         : dv_hw_host_copy ? "surface-import-failed"
                           : "";
}
static void print_window_complete(void) {
  printf("{\"kind\":\"window_complete\",\"requested_start\":\"%lld/"
         "%d\",\"requested_end\":\"%lld/%d\",\"source_origin\":\"%lld/"
         "%d\",\"origin_provenance\":\"%s\","
         "\"frames\":%d,\"preroll_pairs\":%u,\"paired_pictures\":%u,"
         "\"boundary_pts_ticks\":%lld,\"boundary_observed\":%s,\"source_eof_"
         "observed\":%s,\"first_emitted_pts_ticks\":%lld,\"last_emitted_end_"
         "ticks\":%lld,\"source_time_base\":\"%d/"
         "%d\",\"source_bytes_read\":%llu,\"duration_provenance\":\"decoder_"
         "observed\",\"membership\":\"frame_pts_in_half_open_window_"
         "durations_unclipped\",\"production_qualified\":false}\n",
         (long long)window_start.num, window_start.den,
         (long long)window_end.num, window_end.den,
         (long long)source_origin.num, source_origin.den, source_origin_provenance,
         emitted, preroll, paired,
         (long long)boundary_pts, window_done ? "true" : "false",
         source_eof ? "true" : "false", (long long)first_emitted_pts,
         (long long)last_emitted_end, source_time_base.num,
         source_time_base.den, (unsigned long long)(movie_io.bytes - run_bytes_base));
}
static void print_window_trailer(const char *decoder_mode, const char *decoder_reason) {
  printf("{\"kind\":\"decoder\",\"mode\":\"%s\",\"reason\":\"%s\"}\n",
         decoder_mode, decoder_reason);
  printf("{\"kind\":\"segment_complete\",\"frames\":%d,\"pair_window_bound\":"
         "16,\"gpu_contexts\":1,\"output_policy\":\"%s\","
         "\"production_qualified\":false}\n",
         emitted, dv_target_policy_name());
  if (base_only)
    printf("{\"kind\":\"base_processing_complete\",\"profile\":%d,"
           "\"frames\":%d,\"decoded_layers\":1,\"el_bound\":false,"
           "\"fel_contributed\":false,"
           "\"production_qualified\":false}\n", source_profile, emitted);
}
// Finish the current window of a window run at its observed boundary and
// make the boundary picture the next window's first. The window's
// observations, timing rows and RPUs are complete before its NUT output
// closes, so its encoder's end of input means the window is fully written.
static bool run_advance(int64_t boundary) {
  if (run_current + 1 >= run_windows)
    return false;
  writer_wait_idle();
  release_held();
  need(emitted > 0, "nonempty complete pair coverage");
  need(coded_count == (unsigned)emitted, "missing decoded coded-window picture");
  for (unsigned i = 0; i < coded_count; i++)
    need(coded_window[i].emitted, "coded window picture never emitted");
  boundary_pts = boundary;
  window_done = true;
  print_window_complete();
  print_window_trailer(current_decoder_mode(), current_decoder_reason());
  need(fflush(stdout) == 0, "observations flush");
  need(fclose(timing_output) == 0, "close completed outputs");
  timing_output = NULL;
  bool frame_stages = frame_stage_output != NULL;
  finish_frame_stages();
  need(av_write_trailer(nut_output) >= 0, "NUT trailer");
  need(avio_closep(&nut_output->pb) >= 0, "NUT output close");
  avformat_free_context(nut_output);
  nut_output = NULL;
  if (run_inherited_nut >= 0) {
    need(close(run_inherited_nut) == 0, "first run window NUT descriptor close");
    run_inherited_nut = -1;
  }
  run_current++;
  run_bytes_base = movie_io.bytes;
  window_start = window_end;
  window_end = run_ends[run_current];
  emitted = 0;
  preroll = 0;
  paired = 1;
  window_done = false;
  boundary_pts = first_emitted_pts = last_emitted_end = AV_NOPTS_VALUE;
  need(fchdir(run_dirs[run_current]) == 0, "next window output directory enter");
  need(mkdir("rpus", 0700) == 0, "fresh accepted RPU directory");
  timing_output = fopen("timing.tsv", "wx");
  int events = open("renderer.jsonl",
                    O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
  need(timing_output && events >= 0, "exclusive private output files");
  need(dup2(events, STDOUT_FILENO) == STDOUT_FILENO && close(events) == 0,
       "next window observations");
  // This window's renderer.jsonl now exists, which tells the daemon the
  // previous window is complete; only then refuse what was read ahead here.
  if (run_refusals[run_current])
    refusal_exit = run_refusal_exits[run_current];
  need(!run_refusals[run_current],
       run_refusals[run_current] ? run_refusals[run_current] : "");
  need(fputs(dv_gpu_runtime_line, stdout) >= 0, "window GPU runtime line");
  print_coded_inputs();
  open_nut(run_nuts[run_current]);
  // Each window has its own frame rows; the first frame's decode span starts
  // here, after the window turnover.
  if (frame_stages)
    frame_stage_output = fopen("frame_stages.tsv", "wx");
  fel_compose_gpu.timing = frame_stage_output != NULL;
  frame_stage_carried_us = 0;
  frame_stage_mark_us = av_gettime_relative();
  return true;
}
static void render_pairs(void) {
  while (layers[0].count && (base_only || layers[1].count)) {
    AVFrame *bl = layers[0].queue[0],
            *el = base_only ? bl : layers[1].queue[0];
    need(bl->duration > 0, "positive decoded frame duration");
    need_pairing(bl->pts == el->pts && bl->duration == el->duration,
                 "unmatched or ambiguous BL/EL PTS/duration");
    need(last_pts == AV_NOPTS_VALUE || bl->pts > last_pts,
         "duplicate/out-of-order paired frame");
    if (window_mode) {
      need(++paired <= preroll_cap + frame_cap + 1,
           "bounded window decoded pair count");
      if (!first_pair) {
        need((bl->flags & AV_FRAME_FLAG_KEY) &&
                 (base_only || (el->flags & AV_FRAME_FLAG_KEY)) &&
                 compare_window(bl->pts, window_start) <= 0,
             "independent BL/EL random-access preroll required before window");
        first_pair = true;
      }
      // Observe the exclusive boundary before interpreting its RPU. A fresh
      // unsupported RPU belongs to the next window, which must refuse it there.
      if (compare_window(bl->pts, window_end) >= 0 && !run_advance(bl->pts)) {
        last_pts = bl->pts;
        boundary_pts = bl->pts;
        window_done = true;
        drop_pair();
        return;
      }
      need(compare_window(bl->pts, window_end) < 0,
           "window run picture inside its next window");
    }
    AVFrameSideData *raw =
        av_frame_get_side_data(bl, AV_FRAME_DATA_DOVI_RPU_BUFFER);
    need(raw && raw->size > 0 && raw->size < 4096,
         "fresh decoder-attached RPU required; cached metadata insufficient");
    uint8_t nalu[4098] = {0x7c, 0x01};
    memcpy(nalu + 2, raw->data, raw->size);
    struct base_mapping base_mapped = {0};
    if (base_only)
      base_metadata(bl, nalu, raw->size + 2, source_profile, &base_mapped);
    struct pl_dovi_metadata fel_mapped = {0};
    if (!base_only)
      map_fel_rpu(bl, nalu, raw->size + 2, &fel_mapped,
                  !window_mode || compare_window(bl->pts, window_start) >= 0,
                  bl->width, bl->height);
    if (window_mode) {
      if (compare_window(bl->pts, window_start) < 0) {
        last_pts = bl->pts;
        need(++preroll <= preroll_cap, "bounded preroll exhausted");
        drop_pair();
        continue;
      }
    }
    need(emitted < frame_cap, "emitted window frame cap exhausted");
    bool diagnostic_hashes = debug_frames || dv_frame_hashes();
    bool surfaces = bl->format == AV_PIX_FMT_VAAPI;
    need(base_only || surfaces == (el->format == AV_PIX_FMT_VAAPI),
         "both layers decoded the same way");
    // Mapped surfaces need no host copy; after an import failure the
    // renderer takes host copies for the rest of the window.
    bool mapped = surfaces && !dv_hw_host_copy;
    uint16_t *native[2] = {
        (base_only || mapped) && !diagnostic_hashes ? NULL : pack(bl),
        base_only || (mapped && !diagnostic_hashes) ? NULL : pack(el)};
    const AVFrame *hardware[2] = {bl, el};
    if (!initialized) {
      mark_stage("first_frame");
      if (base_only)
        base_gpu_init(expected_w[0], expected_h[0]);
      else
        gpu_init(expected_w[0], expected_h[0], expected_w[1], expected_h[1]);
      mark_stage("gpu_ready");
      frame_stage_mark_us = av_gettime_relative();
      initialized = true;
    }
    char pts[64], duration[64], bl_hash[65], el_hash[65], rpu_hash[65];
    need(source_time_base.num > 0 && source_time_base.den > 0 &&
             bl->pts <= INT64_MAX / source_time_base.num &&
             bl->pts >= INT64_MIN / source_time_base.num &&
             bl->duration <= INT64_MAX / source_time_base.num,
         "rational time overflow");
    snprintf(pts, sizeof(pts), "%lld/%d",
             (long long)(bl->pts * source_time_base.num), source_time_base.den);
    snprintf(duration, sizeof(duration), "%lld/%d",
             (long long)(bl->duration * source_time_base.num),
             source_time_base.den);
    if (diagnostic_hashes) {
      hash_bytes((uint8_t *)native[0], (size_t)bl->width * bl->height * 3, bl_hash);
      if (!base_only)
        hash_bytes((uint8_t *)native[1], (size_t)el->width * el->height * 3, el_hash);
    }
    hash_bytes(nalu, raw->size + 2, rpu_hash);
    if (window_mode) {
      struct coded_input *input = NULL;
      for (unsigned i = 0; i < coded_count; i++)
        if (coded_window[i].pts == bl->pts)
          input = &coded_window[i];
      need(input && !input->emitted && input->duration == bl->duration &&
               strcmp(input->rpu_sha, rpu_hash) == 0,
           "decoded frame/RPU/duration must match independent coded input");
      input->emitted = true;
    }

    printf("{\"kind\":\"%s\",\"frame\":%d,\"pts\":\"%s\","
           "\"duration\":\"%s\"", base_only ? "accepted_source_base" : "accepted_source_pair",
           emitted, pts, duration);
    if (diagnostic_hashes) {
      printf(",\"bl_sha256\":\"%s\"", bl_hash);
      if (!base_only) printf(",\"el_sha256\":\"%s\"", el_hash);
    }
    printf(",\"rpu_sha256\":\"%s\",\"bl_width\":%d,\"bl_height\":%d",
           rpu_hash, bl->width, bl->height);
    if (base_only)
      printf(",\"profile\":%d,\"fel_contributed\":false}\n", source_profile);
    else
      printf(",\"el_width\":%d,\"el_height\":%d}\n", el->width, el->height);
    output_pts = bl->pts;
    output_duration = bl->duration;
    frame_render_started_us = av_gettime_relative();
    if (base_only)
      base_gpu_render(bl, &base_mapped, emitted, pts, duration, write_rgb, diagnostic_hashes);
    else
      gpu_render_mapped(native, mapped ? hardware : NULL, nalu, raw->size + 2, emitted, pts, duration,
                 chroma(bl->chroma_location), chroma(el->chroma_location),
                 write_rgb, NULL, debug_frames, &fel_mapped);
    if (EXPORT_YUV10 && dv_yuv10_context.frame_buf)
      hold_rendered_pair();
    char rpu_path[64];
    int rpu_length =
        snprintf(rpu_path, sizeof(rpu_path), "rpus/frame-%03d.nal", emitted);
    need(rpu_length > 0 && (size_t)rpu_length < sizeof(rpu_path), "RPU path");
    FILE *rpu_output = fopen(rpu_path, "wbx");
    need(rpu_output != NULL, "exclusive accepted RPU output");
    need(fwrite(nalu, 1, raw->size + 2, rpu_output) == raw->size + 2,
         "complete accepted RPU write");
    need(fclose(rpu_output) == 0, "accepted RPU close");
    need(fprintf(timing_output, "%s\t%s\n", pts, duration) > 0,
         "timing row write");
    free(native[0]);
    free(native[1]);
    last_pts = bl->pts;
    emitted++;
    if (first_emitted_pts == AV_NOPTS_VALUE)
      first_emitted_pts = bl->pts;
    need(bl->pts <= INT64_MAX - bl->duration, "emitted frame end overflow");
    last_emitted_end = bl->pts + bl->duration;
    drop_pair();
  }
}
static void receive(struct layer *layer) {
  AVFrame *frame = av_frame_alloc();
  need(frame != NULL, "decode frame allocation");
  int result;
  while ((result = avcodec_receive_frame(layer->decoder, frame)) >= 0) {
    if (decoder_evidence_output) {
      struct dv_decoder_evidence *evidence = &decoder_evidence[layer->index];
      if (frame->format == AV_PIX_FMT_VAAPI)
        evidence->vaapi_frames++;
      else
        evidence->software_frames++;
    }
    // A full queue means the other layer has produced no partner for a whole
    // pair window: the layers do not pair.
    if (layer->count >= PAIR_WINDOW) {
      av_frame_free(&frame);
      finish_decoder_evidence("refused");
      if (base_only)
        need(0, "pair window capacity");
      else
        need_pairing(0, "pair window capacity");
    }
    if (layer->index == 1 && discover_el && expected_w[1] == 0) {
      bool valid = frame->width >= 32 && frame->height >= 32 &&
               frame->width % 2 == 0 && frame->height % 2 == 0 &&
               ((frame->width == expected_w[0] &&
                 frame->height == expected_h[0]) ||
                (2 * (int64_t)frame->width == expected_w[0] &&
                 2 * (int64_t)frame->height == expected_h[0]));
      if (!valid)
        av_frame_free(&frame);
      need_decoder(valid, "unsupported observed enhancement raster ratio");
      expected_w[1] = frame->width;
      expected_h[1] = frame->height;
    }
    bool surface = frame->format == AV_PIX_FMT_VAAPI && frame->hw_frames_ctx &&
                   ((AVHWFramesContext *)frame->hw_frames_ctx->data)->sw_format ==
                       AV_PIX_FMT_P010LE;
    bool valid = (frame->format == AV_PIX_FMT_YUV420P10LE || surface) &&
             frame->width == expected_w[layer->index] &&
             frame->height == expected_h[layer->index] &&
             frame->pts != AV_NOPTS_VALUE &&
             !(frame->flags & AV_FRAME_FLAG_CORRUPT);
    if (!valid)
      av_frame_free(&frame);
    need_decoder(valid, "decoded geometry/representation/PTS or corrupt frame");
    for (int i = 0; i < layer->count; i++) {
      if (layer->queue[i]->pts == frame->pts) {
        av_frame_free(&frame);
        need_decoder(0, "duplicate decoded layer PTS");
      }
    }
    layer->queue[layer->count++] = av_frame_clone(frame);
    av_frame_unref(frame);
    need_decoder(layer->queue[layer->count - 1] != NULL,
                 "bounded queued frame reference");
    if (refit_mode)
      refit_pairs();
    else
      render_pairs();
    if (window_done)
      break;
  }
  av_frame_free(&frame);
  need_decoder(window_done || result == AVERROR(EAGAIN) || result == AVERROR_EOF,
               "decoder receive");
}
// The device must decode HEVC Main10 itself; otherwise every window would be
// a single-threaded software decode behind a GPU device that does nothing.
#ifdef __linux__
static bool decodes_hevc_main10(AVBufferRef *device) {
  VADisplay display =
      ((AVVAAPIDeviceContext *)((AVHWDeviceContext *)device->data)->hwctx)->display;
  int profiles = vaMaxNumProfiles(display), entrypoints = vaMaxNumEntrypoints(display);
  if (profiles <= 0 || entrypoints <= 0)
    return false;
  VAProfile *profile = calloc((size_t)profiles, sizeof(*profile));
  VAEntrypoint *entrypoint = calloc((size_t)entrypoints, sizeof(*entrypoint));
  bool main10 = false, decode = false;
  if (profile && vaQueryConfigProfiles(display, profile, &profiles) == VA_STATUS_SUCCESS)
    for (int i = 0; i < profiles; i++)
      main10 |= profile[i] == VAProfileHEVCMain10;
  if (main10 && entrypoint &&
      vaQueryConfigEntrypoints(display, VAProfileHEVCMain10, entrypoint,
                               &entrypoints) == VA_STATUS_SUCCESS)
    for (int i = 0; i < entrypoints; i++)
      decode |= entrypoint[i] == VAEntrypointVLD;
  free(profile);
  free(entrypoint);
  return main10 && decode;
}
#endif
static enum AVPixelFormat hardware_format(AVCodecContext *context,
                                          const enum AVPixelFormat *offered) {
  enum AVPixelFormat format = dv_choose_vaapi_format(context->opaque, offered);
  hw_fell_back |= format != AV_PIX_FMT_VAAPI;
  return format;
}
static struct layer open_layer(AVStream *stream, int index) {
  if (decoder_evidence_output)
    decoder_evidence_workers = index + 1;
  struct layer out = {.index = index};
  const AVBitStreamFilter *filter = av_bsf_get_by_name("dovi_split");
  need(filter && av_bsf_alloc(filter, &out.split) >= 0, "dovi_split backend");
  need(avcodec_parameters_copy(out.split->par_in, stream->codecpar) >= 0,
       "split parameters");
  out.split->time_base_in = stream->time_base;
  need(av_opt_set(out.split, "mode", index ? "el" : "bl_rpu",
                  AV_OPT_SEARCH_CHILDREN) >= 0 &&
           av_bsf_init(out.split) >= 0,
       "split initialize");
  const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
  need(codec != NULL, "HEVC decoder");
  out.decoder = avcodec_alloc_context3(codec);
  need(out.decoder &&
           avcodec_parameters_to_context(out.decoder, out.split->par_out) >= 0,
       "decoder parameters");
  out.decoder->pkt_timebase = out.split->time_base_out;
  out.decoder->width = expected_w[index];
  out.decoder->height = expected_h[index];
  // Window admission reserves four frame workers per layer, plus the helper
  // caller and the one software-Vulkan worker. Disable nested slice threading.
  // A refit decodes in software with --threads workers per layer (default 4).
  out.decoder->thread_count = window_mode && !hw_device   ? 4
                              : refit_mode && !hw_device ? refit_threads
                                                         : 1;
  out.decoder->thread_type = FF_THREAD_FRAME;
  if (hw_device) {
    out.decoder->hw_device_ctx = av_buffer_ref(hw_device);
    need(out.decoder->hw_device_ctx != NULL, "GPU decoder device reference");
    out.decoder->get_format = hardware_format;
    if (decoder_evidence_output) {
      out.decoder->opaque = &decoder_evidence[index];
      out.decoder->get_buffer2 = dv_observe_decoder_buffer;
    }
    // Each layer queues up to PAIR_WINDOW decoded pictures while it waits
    // for its partner; the surface pool must hold them plus references.
    out.decoder->extra_hw_frames = PAIR_WINDOW + 4;
  }
  out.decoder->max_pixels = discover_el && index == 1
                                ? (int64_t)expected_w[0] * expected_h[0]
                                : (int64_t)expected_w[index] * expected_h[index];
  out.decoder->err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE;
  need_decoder(avcodec_open2(out.decoder, codec, NULL) >= 0,
               "independent decoder open");
  need(!window_mode || hw_device ||
           (out.decoder->thread_count == 4 &&
            out.decoder->active_thread_type == FF_THREAD_FRAME),
       "bounded frame-only decoder workers");
  return out;
}
// Only an unbounded title scan may examine subsequent packets after a
// failed submission. The diagnostic never returns a picture to the decoder.
static bool refit_layer_gap(AVFormatContext *input, const AVPacket *failed);
static void check_submission(int sent, AVFormatContext *whole_title, const AVPacket *packet) {
  if (sent == AVERROR_INVALIDDATA && whole_title &&
      refit_layer_gap(whole_title, packet))
    need_pairing(0, "base picture gap with displaced enhancement-layer restarts");
  need_decoder(sent >= 0, "actual split PTS and decoder send");
}

static void send_layer_checked(struct layer *layer, AVPacket *packet,
                               AVFormatContext *whole_title) {
  AVPacket *copy = av_packet_clone(packet);
  need(copy && av_bsf_send_packet(layer->split, copy) >= 0, "split send");
  av_packet_free(&copy);
  AVPacket *out = av_packet_alloc();
  need(out != NULL, "split output");
  int result;
  while ((result = av_bsf_receive_packet(layer->split, out)) >= 0) {
    need_decoder(out->pts != AV_NOPTS_VALUE, "actual split PTS and decoder send");
    int sent = avcodec_send_packet(layer->decoder, out);
    check_submission(sent, whole_title, packet);
    receive(layer);
    av_packet_unref(out);
    if (window_done)
      break;
  }
  need(window_done || result == AVERROR(EAGAIN) || result == AVERROR_EOF,
       "split receive");
  av_packet_free(&out);
}
static void send_layer(struct layer *layer, AVPacket *packet) {
  send_layer_checked(layer, packet, NULL);
}
#include "layer_join.h"
#include "refit_mode.h"
int main(int argc, char **argv) {
  if (argc >= 2 && (!strcmp(argv[1], "--refit-stats") || !strcmp(argv[1], "--dump-composed") ||
                    !strcmp(argv[1], "--export-composed-topleft") ||
                    !strcmp(argv[1], "--m7-sample-fel-v1") ||
                    !strcmp(argv[1], "--m7-sample-candidate-v1") ||
                    !strcmp(argv[1], "--m7-census-fel-v1") ||
                    !strcmp(argv[1], "--m7-census-candidate-v1") ||
                    !strcmp(argv[1], "--m7-export-full-planes-v1")))
    return refit_main(argc, argv);
  // --enhancement-track N: the enhancement layer and RPUs are in stream N.
  int enhancement_index = -1;
  if (argc >= 3 && !strcmp(argv[argc - 2], "--enhancement-track")) {
    enhancement_index = number(argv[argc - 1], 0, 255);
    argc -= 2;
  }
  bool held_origin = argc >= 3 && !strcmp(argv[argc - 2], "--held-source-origin");
  struct rational supplied_origin = {0, 1};
  if (held_origin) {
    supplied_origin = rational(argv[argc - 1]);
    argc -= 2;
  }
  // --window-run N then N-1 triples END DIR NUT: the windows after the argv
  // window, each starting where the previous one ends.
  for (int i = 1; i < argc; i++) {
    if (strcmp(argv[i], "--window-run"))
      continue;
    need(i + 1 < argc, "window run count");
    run_windows = number(argv[i + 1], 2, RUN_MAX);
    need(argc == i + 2 + 3 * (run_windows - 1), "window run layout");
    for (int w = 1; w < run_windows; w++) {
      run_ends[w] = rational(argv[i + 2 + 3 * (w - 1)]);
      run_dir_paths[w] = argv[i + 3 + 3 * (w - 1)];
      run_nuts[w] = argv[i + 4 + 3 * (w - 1)];
    }
    argc = i;
    break;
  }
  need(argc == 11 || argc == 12 || argc == 15 ||
           (argc == 16 && !strcmp(argv[15], "base-rpu")) ||
           ((argc == 19 || argc == 21) && (!strcmp(argv[15], "base-rpu") ||
                           !strcmp(argv[15], "fel"))),
       "usage: segment_decode_render SOURCE OUTPUT_DIR VIDEO_INDEX "
       "MAX_FRAMES BL_W BL_H EL_W EL_H DEBUG OUTPUT_POLICY [NUT_OUTPUT [START "
       "END MAX_PREROLL [base-rpu|fel [EXPORT_W EXPORT_H EXPORT_POLICY "
       "[TITLE_MIN_1E4 TITLE_PEAK]]]]] [--held-source-origin N/D] [--enhancement-track N]");
  bool streaming = argc >= 12;
  base_only = argc >= 16 && !strcmp(argv[15], "base-rpu");
  window_mode = argc >= 15;
  need(!held_origin || window_mode, "held source origin requires a bounded window");
  need(run_windows == 1 || (window_mode && streaming),
       "window run requires streamed bounded windows");
  if (window_mode) {
    window_start = rational(argv[12]);
    window_end = rational(argv[13]);
    preroll_cap = (unsigned)number(argv[14], 0, 512);
    need(av_compare_ts(window_start.num, (AVRational){1, window_start.den},
                       window_end.num, (AVRational){1, window_end.den}) < 0,
         "ordered nonempty window");
    __int128 delta = (__int128)window_end.num * window_start.den -
                     (__int128)window_start.num * window_end.den;
    need(delta <= (__int128)3 * window_start.den * window_end.den,
         "initial window duration at most three seconds");
    run_ends[0] = window_end;
    for (int w = 1; w < run_windows; w++) {
      struct rational from = run_ends[w - 1], to = run_ends[w];
      need(av_compare_ts(from.num, (AVRational){1, from.den}, to.num,
                         (AVRational){1, to.den}) < 0,
           "ordered nonempty run window");
      __int128 span = (__int128)to.num * from.den - (__int128)from.num * to.den;
      need(span <= (__int128)3 * from.den * to.den,
           "run window duration at most three seconds");
    }
    av_max_alloc(64ULL * 1024 * 1024);
  }
  int stream_index = number(argv[3], 0, 255);
  need(enhancement_index < 0 || (window_mode && enhancement_index != stream_index),
       "a separate enhancement track requires a bounded window and another stream");
  frame_cap = number(argv[4], 1, 64);
  expected_w[0] = number(argv[5], 64, 4096);
  expected_h[0] = number(argv[6], 64, 2160);
  expected_w[1] = number(argv[7], 0, 4096);
  expected_h[1] = number(argv[8], 0, 2160);
  EXPORT_WIDTH = expected_w[0];
  EXPORT_HEIGHT = expected_h[0];
  if (argc >= 19) {
    EXPORT_WIDTH = number(argv[16], 32, 4096);
    EXPORT_HEIGHT = number(argv[17], 32, 2160);
    // pq-ccm001-* compose the FEL as fel_compose.h does; the rest of the
    // identity (the export) is the same as its pq-bilinear-* counterpart.
    FEL_CCM001 = !strcmp(argv[18], "pq-ccm001-rgb48-v1") ||
                 !strcmp(argv[18], "pq-ccm001-yuv420p10-v1");
    EXPORT_YUV10 = !strcmp(argv[18], "pq-bilinear-yuv420p10-v1") ||
                   !strcmp(argv[18], "pq-ccm001-yuv420p10-v1");
    need((EXPORT_YUV10 || FEL_CCM001 || !strcmp(argv[18], "pq-bilinear-rgb48-v1")) &&
             EXPORT_WIDTH <= expected_w[0] && EXPORT_HEIGHT <= expected_h[0] &&
             EXPORT_WIDTH % 2 == 0 && EXPORT_HEIGHT % 2 == 0,
         "unsupported export geometry or policy");
    need(!FEL_CCM001 || !base_only, "CCM 001 composition is for dual-layer FEL");
  }
  // The software Vulkan renderer has one bounded worker, accounted alongside
  // each layer's four decoder threads. Never inherit the machine's core count.
  need(setenv("LP_NUM_THREADS", "1", 1) == 0,
       "bounded software Vulkan worker configuration");
  discover_el = expected_w[1] == 0 && expected_h[1] == 0;
  need((expected_w[1] == 0) == (expected_h[1] == 0),
       "enhancement discovery requires both dimensions zero");
  need(!discover_el || window_mode, "enhancement discovery requires window mode");
  need(!base_only || (expected_w[1] == 0 && expected_h[1] == 0),
       "base-only mode has no declared EL");
  debug_frames = number(argv[9], 0, 1) != 0;
  // Explicit control API only. Session/caps selection is a later PR.
  need(argc == 21 ? dv_target_policy(argv[10], argv[19], argv[20]) :
                       strcmp(argv[10], "bt2020-pq-master-clip") == 0,
        "unsupported output policy");
  need(
      expected_w[0] % 2 == 0 && expected_h[0] % 2 == 0 &&
          expected_w[1] % 2 == 0 && expected_h[1] % 2 == 0 &&
          (discover_el ||
           (expected_w[0] == expected_w[1] && expected_h[0] == expected_h[1]) ||
           (expected_w[0] == 2 * expected_w[1] &&
            expected_h[0] == 2 * expected_h[1])),
      "unsupported layer raster ratio");
  need(streaming || (uint64_t)frame_cap * expected_w[0] * expected_h[0] * 6 <=
                        512ULL * 1024 * 1024,
       "bounded segment RGB scratch budget");
  struct stat st;
  need(stat(argv[2], &st) == 0 && S_ISDIR(st.st_mode),
       "private output directory");
  need(chdir(argv[2]) == 0, "output directory enter");
  if (run_windows > 1) {
    run_dirs[0] = open(".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    need(run_dirs[0] >= 0, "private output directory");
    for (int w = 1; w < run_windows; w++) {
      run_dirs[w] =
          open(run_dir_paths[w], O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW);
      need(run_dirs[w] >= 0, "private run window output directory");
    }
    // Every window of a run, the first included, writes its observations to
    // its own directory; the daemon reads each when that window's encoder ends.
    int events = open("renderer.jsonl",
                      O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
    need(events >= 0 && dup2(events, STDOUT_FILENO) == STDOUT_FILENO &&
             close(events) == 0,
         "window run observations");
  }
  if (window_mode) {
    stage_started_us = av_gettime_relative();
    stage_output = fopen("stages.tsv", "wx");
    frame_stage_output = fopen("frame_stages.tsv", "wx");
    fel_compose_gpu.timing = frame_stage_output != NULL;
  }
  need(mkdir("rpus", 0700) == 0, "fresh accepted RPU directory");
  if (debug_frames)
    need(mkdir("outputs", 0700) == 0, "fresh debug output directory");
  if (!streaming)
    rgb_output = fopen("reconstructed.rgb48le", "wbx");
  timing_output = fopen("timing.tsv", "wx");
  need((streaming || rgb_output) && timing_output,
       "exclusive private output files");
  AVFormatContext *input = avformat_alloc_context();
  need(input != NULL, "input context");
  input->probesize = 1024 * 1024;
  input->max_analyze_duration = AV_TIME_BASE;
  input->max_probe_packets = 32;
  input->max_streams = 256;
  if (window_mode) {
    open_movie_io(input, argv[1]);
    // Each window of a run keeps the single window's read envelope.
    movie_io.read_limit = WINDOW_READ_LIMIT * (uint64_t)run_windows;
    movie_reader_source.limit = movie_io.read_limit;
  }
  int opened = avformat_open_input(&input, argv[1], NULL, NULL);
  need(!movie_io.exhausted, "window source read budget exhausted");
  need(opened >= 0, "timestamped segment open");
  mark_stage("opened");
  need(input->nb_streams > 0 && input->nb_streams <= 256,
       "bounded stream inventory");
  // This helper consumes only the selected coded AU. Keep the original
  // inventory and soundtrack metadata, but avoid returning unrelated packets.
  // Some demuxers discover their streams while probing, so an unknown early
  // index/codec retains bounded discovery rather than acquiring a new refusal.
  if ((unsigned)stream_index < input->nb_streams &&
      input->streams[stream_index]->codecpar->codec_type == AVMEDIA_TYPE_VIDEO &&
      input->streams[stream_index]->codecpar->codec_id == AV_CODEC_ID_HEVC) {
    for (unsigned i = 0; i < input->nb_streams; i++)
      if (i != (unsigned)stream_index && (int)i != enhancement_index)
        input->streams[i]->discard = AVDISCARD_ALL;
  }
  AVDictionary *probe_options[256] = {0};
  char pixels[32];
  snprintf(pixels, sizeof(pixels), "%lld",
           (long long)expected_w[0] * expected_h[0]);
  for (unsigned i = 0; i < input->nb_streams; i++) {
    need(av_dict_set(&probe_options[i], "threads", "1", 0) >= 0 &&
             av_dict_set(&probe_options[i], "max_pixels", pixels, 0) >= 0,
         "bounded probe decoder options");
  }
  int probed = avformat_find_stream_info(input, probe_options);
  for (unsigned i = 0; i < input->nb_streams; i++)
    av_dict_free(&probe_options[i]);
  need(!movie_io.exhausted, "window source read budget exhausted");
  need(probed >= 0, "bounded stream discovery");
  mark_stage("probed");
  need((unsigned)stream_index < input->nb_streams &&
           input->streams[stream_index]->codecpar->codec_type ==
               AVMEDIA_TYPE_VIDEO &&
           input->streams[stream_index]->codecpar->codec_id == AV_CODEC_ID_HEVC,
       "selected absolute HEVC video stream");
  for (unsigned i = 0; i < input->nb_streams; i++)
    if (i != (unsigned)stream_index && (int)i != enhancement_index)
      input->streams[i]->discard = AVDISCARD_ALL;
  AVStream *stream = input->streams[stream_index], *record_stream = stream;
  struct layer_join join = {0};
  if (enhancement_index >= 0) {
    need((unsigned)enhancement_index < input->nb_streams, "selected enhancement track");
    record_stream = input->streams[enhancement_index];
    join_open(&join, stream, record_stream);
  }
  source_time_base = stream->time_base;
  if (base_only) {
    const AVPacketSideData *config = av_packet_side_data_get(
        record_stream->codecpar->coded_side_data,
        record_stream->codecpar->nb_coded_side_data, AV_PKT_DATA_DOVI_CONF);
    need(config && config->size >= sizeof(AVDOVIDecoderConfigurationRecord),
         "declared source Dolby Vision configuration");
    const AVDOVIDecoderConfigurationRecord *cfg = (const void *)config->data;
    source_profile = cfg->dv_profile;
    need(cfg->dv_version_major == 1 &&
             (cfg->bl_present_flag || enhancement_index >= 0) &&
             cfg->rpu_present_flag && cfg->dv_md_compression == 0 &&
             ((source_profile == 5 && !cfg->el_present_flag &&
               cfg->dv_bl_signal_compatibility_id == 0) ||
              (source_profile == 8 && !cfg->el_present_flag &&
               cfg->dv_bl_signal_compatibility_id == 1) ||
              (source_profile == 7 && cfg->dv_bl_signal_compatibility_id == 6)),
         "supported base-only DV configuration");
  }
  if (window_mode)
    need(stream->codecpar->extradata_size >= 23 &&
             stream->codecpar->extradata[0] == 1 &&
             (stream->codecpar->extradata[21] & 3) == 3,
         "window requires four-byte hvcC source framing");

  need(source_time_base.num > 0 && source_time_base.den > 0,
       "positive source time base");
  if (window_mode) {
    need(bind_source_origin(held_origin, supplied_origin, stream,
                            &source_origin, &source_origin_ticks),
         "window requires an exact held source origin or observed legacy zero");
    source_origin_provenance = held_origin
        ? "observed_held_format_and_selected_video_probe"
        : "observed_stream_start_time";
    need(compare_window(source_origin_ticks, window_start) <= 0,
         "window starts before frozen source origin");
    int64_t target =
        av_rescale_q_rnd(window_start.num, (AVRational){1, window_start.den},
                         source_time_base, AV_ROUND_DOWN);
    need(target >= 0 && target < INT64_MAX, "representable seek target");
    need(avformat_seek_file(input, stream_index, INT64_MIN, target, target,
                            AVSEEK_FLAG_BACKWARD) >= 0,
         "keyframe seek before exact window start");
    mark_stage("seeked");
    // require() refusals in shared renderer code must also avoid destructors
    // throughout the reader-only interval before the export writer starts.
    dv_threads_live = true;
    need(source_reader_start(&movie_reader, &movie_reader_source) == 0,
         "start owned source reader");
  }
  if (streaming) {
    open_nut(argv[11]);
    if (run_windows > 1) {
      int inherited = -1;
      char tail;
      if ((sscanf(argv[11], "/proc/self/fd/%d%c", &inherited, &tail) == 1 ||
           sscanf(argv[11], "/dev/fd/%d%c", &inherited, &tail) == 1) &&
          inherited > STDERR_FILENO)
        run_inherited_nut = inherited;
    }
  }
  dv_host_pack = pack;
  writer_start();
  const char *decode_device = getenv("PLURX_DV_DECODE_DEVICE");
  vaapi_requested = decode_device && *decode_device;
  const char *evidence = getenv("PLURX_DV_DECODER_EVIDENCE");
  if (evidence && strcmp(evidence, "1") == 0) {
    decoder_evidence_output = fopen("decoder-evidence.jsonl", "wx");
    if (!decoder_evidence_output)
      fprintf(stderr, "Could not open decoder-evidence.jsonl\n");
  }
  if (vaapi_requested) {
#ifdef __linux__
    if (av_hwdevice_ctx_create(&hw_device, AV_HWDEVICE_TYPE_VAAPI,
                               decode_device, NULL, 0) < 0) {
      hw_device = NULL;
      software_reason = "decode-device-unavailable";
    } else if (!decodes_hevc_main10(hw_device)) {
      av_buffer_unref(&hw_device);
      software_reason = "no-hevc-main10-decode";
    }
#else
    // VA-API device admission belongs to Linux. CPU refit and software
    // decode remain available without pretending to use a foreign device.
    software_reason = "vaapi-unavailable-on-platform";
#endif
  }
  layers[0] = open_layer(stream, 0);
  if (!base_only)
    layers[1] = open_layer(stream, 1);
  mark_stage("decoders");
  AVPacket *packet = av_packet_alloc();
  need(packet != NULL, "demux packet");
  int result;
  unsigned packets = 0, video_packets = 0;
  while ((result = av_read_frame(input, packet)) >= 0) {
    need(++packets <= 4096U * (unsigned)run_windows &&
             packet->size <= 16 * 1024 * 1024,
         "finite segment packet/byte envelope");
    bool video = packet->stream_index == stream_index;
    if (enhancement_index >= 0) {
      // Two packets go in for each access unit that comes out.
      video = join_push(&join, packet);
      av_packet_unref(packet);
    }
    while (video) {
      if (enhancement_index >= 0) {
        AVPacket *joined = join_next(&join, false);
        if (!joined)
          break;
        av_packet_move_ref(packet, joined);
        av_packet_free(&joined);
      } else {
        video = false;
      }
      need(++video_packets <=
               (window_mode ? 2 * (preroll_cap + (unsigned)run_windows *
                                                     ((unsigned)frame_cap + 1))
                            : 256),
           "bounded video access units");
      if (window_mode) {
        inspect_coded(packet);
        need_pairing(base_only || video_packets > 1 || layers_restart_together(packet),
                     "enhancement layer does not restart with the base layer");
      }
      send_layer(&layers[0], packet);
      if (!window_done && !base_only)
        send_layer(&layers[1], packet);
      av_packet_unref(packet);
      if (window_done)
        break;
    }
    av_packet_unref(packet);
    if (window_done)
      break;
  }
  need(source_reader_stop(&movie_reader) == 0, "stop and join owned source reader");
  need(!movie_io.exhausted, "window source read budget exhausted");
  source_eof = result == AVERROR_EOF;
  need(window_done || source_eof, "complete bounded source read");
  // Every complete pair has already left the join, so a remainder is unpaired.
  if (enhancement_index >= 0 && !window_done)
    need(join_next(&join, true) == NULL, "complete layer tracks");
  join_close(&join);
  for (int k = 0; !window_done && k < (base_only ? 1 : 2); k++) {
    need_decoder(avcodec_send_packet(layers[k].decoder, NULL) >= 0, "decoder drain");
    receive(&layers[k]);
  }
  // Every frame is rendered: finish its writes before the window checks.
  writer_finish();
  mark_stage("rendered");
  release_held();
  need(emitted > 0 &&
           (window_done || (layers[0].count == 0 && layers[1].count == 0)),
       "nonempty complete pair coverage");
  if (window_mode) {
    need(coded_count == (unsigned)emitted,
         "missing decoded coded-window picture");
    for (unsigned i = 0; i < coded_count; i++)
      need(coded_window[i].emitted, "coded window picture never emitted");
  }
  if (window_mode && !window_done) {
    need(source_eof && last_emitted_end != AV_NOPTS_VALUE &&
             compare_window(last_emitted_end, window_end) >= 0,
         "source EOF before requested window end");
    need(last_emitted_end < INT64_MAX, "EOF extent overflow");
    if (stream->duration != AV_NOPTS_VALUE && stream->duration > 0) {
      int64_t endpoint;
      need(declared_video_endpoint(source_origin_ticks, stream->duration, &endpoint) &&
               last_emitted_end + 1 >= endpoint && last_emitted_end - 1 <= endpoint,
           "source EOF disagrees with declared video extent");
    } else if (av_dict_get(stream->metadata, "DURATION", NULL, 0)) {
      const AVDictionaryEntry *declared = av_dict_get(stream->metadata, "DURATION", NULL, 0);
      int64_t endpoint_ns;
      need(video_duration_ns(declared->value, &endpoint_ns),
           "invalid declared video DURATION extent");
      need(av_compare_ts(last_emitted_end + 1, source_time_base,
                         endpoint_ns, (AVRational){1, 1000000000}) >= 0 &&
               av_compare_ts(last_emitted_end - 1, source_time_base,
                             endpoint_ns, (AVRational){1, 1000000000}) <= 0,
           "source EOF disagrees with declared video DURATION extent");
      // A known container maximum may contradict the selected video, but
      // can never supply its missing declaration (other tracks may outlast it).
      need(input->duration == AV_NOPTS_VALUE || input->duration <= 0 ||
               av_compare_ts(last_emitted_end - 1, source_time_base,
                             input->duration, (AVRational){1, AV_TIME_BASE}) <= 0,
           "source EOF extent unavailable or inconsistent");
    } else {
      need(input->nb_streams == 1 && input->duration != AV_NOPTS_VALUE &&
               input->duration > 0 &&
               av_compare_ts(last_emitted_end + 1, source_time_base,
                             input->duration,
                             (AVRational){1, AV_TIME_BASE}) >= 0 &&
               av_compare_ts(last_emitted_end - 1, source_time_base,
                             input->duration,
                             (AVRational){1, AV_TIME_BASE}) <= 0,
           "source EOF extent unavailable or inconsistent");
    }
  }
  if (streaming) {
    need(av_write_trailer(nut_output) >= 0, "NUT trailer");
    need(avio_closep(&nut_output->pb) >= 0, "NUT output close");
    avformat_free_context(nut_output);
    nut_output = NULL;
  }
  need((!rgb_output || fclose(rgb_output) == 0) && fclose(timing_output) == 0,
       "close completed outputs");
  if (base_only) {
    base_gpu_close();
  } else {
    finish_frame_stages();
    gpu_close();
  }
  for (int k = 0; k < (base_only ? 1 : 2); k++) {
    for (int i = 0; i < layers[k].count; i++)
      av_frame_free(&layers[k].queue[i]);
    av_bsf_free(&layers[k].split);
    avcodec_free_context(&layers[k].decoder);
  }
  const char *decoder_mode = current_decoder_mode();
  const char *decoder_reason = current_decoder_reason();
  av_packet_free(&packet);
  avformat_close_input(&input);
  if (movie_avio) {
    av_freep(&movie_avio->buffer);
    avio_context_free(&movie_avio);
    movie_source_close(&movie_io);
  }
  source_reader_destroy(&movie_reader);
  if (movie_interrupt_initialized) movie_source_interrupt_destroy(&movie_interrupt);
  if (window_mode) {
    print_window_complete();
  }
  print_window_trailer(decoder_mode, decoder_reason);
  need(fflush(stdout) == 0, "observations flush");
  finish_decoder_evidence("complete");
  av_buffer_unref(&hw_device);
  mark_stage("complete");
  if (stage_output)
    fclose(stage_output);
  if (frame_stage_output)
    fclose(frame_stage_output);
  return 0;
}

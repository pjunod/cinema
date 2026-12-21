#include "dv_trace.h"
#include <assert.h>

static AVFrame *checkout(AVBufferPool *pool) {
  AVFrame *frame = av_frame_alloc();
  assert(frame);
  frame->format = AV_PIX_FMT_VAAPI;
  frame->width = 64;
  frame->height = 64;
  frame->buf[0] = av_buffer_pool_get(pool);
  assert(frame->buf[0]);
  frame->data[3] = frame->buf[0]->data;
  return frame;
}

int main(void) {
  struct dv_decoder_evidence bl = {0}, el = {0};
  AVBufferPool *pool = av_buffer_pool_init(1, NULL);
  assert(pool);
  AVFrame *first = checkout(pool);
  const uint8_t *surface = first->data[3];
  dv_note_surface_allocation(&bl, first, 0, 24, 990);
  assert(first->buf[0]->data == surface && av_buffer_is_writable(first->buf[0]));
  AVFrame *retained = av_frame_clone(first);
  assert(retained);
  av_frame_free(&first);
  assert(atomic_load(&bl.live_surfaces) == 1);
  assert(bl.peak_live_surfaces == 1);

  AVFrame *second = checkout(pool);
  assert(second->data[3] != surface);
  dv_note_surface_allocation(&bl, second, 0, 24, 1000);
  AVFrame *other_layer = checkout(pool);
  dv_note_surface_allocation(&el, other_layer, 0, 20, 60);
  assert(bl.peak_live_surfaces == 2 && el.peak_live_surfaces == 1);
  av_frame_free(&retained);
  assert(atomic_load(&bl.live_surfaces) == 1);
  AVFrame *reused = checkout(pool);
  assert(reused->data[3] == surface);
  dv_note_surface_allocation(&bl, reused, 0, 24, 50);
  av_frame_free(&reused);
  av_frame_free(&second);
  av_frame_free(&other_layer);
  assert(atomic_load(&bl.live_surfaces) == 0 && atomic_load(&el.live_surfaces) == 0);
  av_buffer_pool_uninit(&pool);

  dv_note_surface_allocation(&bl, NULL, AVERROR(ENOMEM), 24, 22);
  dv_note_surface_allocation(&el, NULL, AVERROR(ENOMEM), 0, 1200);
  dv_note_surface_allocation(&el, NULL, AVERROR(EIO), 20, 25);
  assert(bl.fixed_pool_enomem == 1 && el.fixed_pool_enomem == 0);
  assert(bl.allocation_errors == 1 && el.allocation_errors == 2);
  assert(bl.slow_allocations == 1 && el.slow_allocations == 1);
  assert(bl.max_allocation_us == 1000 && el.max_allocation_us == 1200);

  const enum AVPixelFormat hardware[] = {AV_PIX_FMT_YUV420P10LE, AV_PIX_FMT_VAAPI, AV_PIX_FMT_NONE};
  const enum AVPixelFormat software[] = {AV_PIX_FMT_YUV420P10LE, AV_PIX_FMT_NONE};
  const enum AVPixelFormat unsupported[] = {AV_PIX_FMT_YUV420P, AV_PIX_FMT_NONE};
  assert(dv_choose_vaapi_format(NULL, hardware) == AV_PIX_FMT_VAAPI);
  assert(dv_choose_vaapi_format(NULL, software) == AV_PIX_FMT_YUV420P10LE);
  assert(dv_choose_vaapi_format(NULL, unsupported) == AV_PIX_FMT_NONE);
  assert(dv_choose_vaapi_format(&bl, hardware) == AV_PIX_FMT_VAAPI);
  assert(dv_choose_vaapi_format(&el, software) == AV_PIX_FMT_YUV420P10LE);
  assert(dv_choose_vaapi_format(&el, unsupported) == AV_PIX_FMT_NONE);
  assert(bl.format_fallbacks == 0 && el.format_fallbacks == 2);

  AVFrame *untracked = av_frame_alloc();
  assert(untracked);
  dv_note_surface_allocation(&el, untracked, 0, 20, 40);
  assert(el.tracking_dropped == 1 && el.peak_live_surfaces == 1);
  av_frame_free(&untracked);

  struct dv_decoder_evidence software_only = {0}, bypassed = {0}, no_peak = {0};
  software_only.software_frames = 1;
  bypassed.vaapi_frames = 1;
  no_peak.vaapi_frames = 1;
  dv_note_surface_allocation(&no_peak, NULL, AVERROR(ENOMEM), 24, 42);
  assert(strcmp(dv_surface_evidence_status(&bl), "observed") == 0);
  assert(strcmp(dv_surface_evidence_status(&el), "partial") == 0);
  assert(strcmp(dv_surface_evidence_status(&software_only), "not_observed") == 0);
  assert(strcmp(dv_surface_evidence_status(&bypassed), "unavailable") == 0);
  assert(strcmp(dv_surface_evidence_status(&no_peak), "unavailable") == 0);

  dv_write_decoder_evidence(stdout, &bl, 0, "vaapi", "", "complete");
  dv_write_decoder_evidence(stdout, &el, 1, "vaapi", "", "complete");
  dv_write_decoder_evidence(stdout, &software_only, 0, "software", "no-decode-device", "complete");
  dv_write_decoder_evidence(stdout, &bypassed, 0, "vaapi", "", "complete");
  dv_write_decoder_evidence(stdout, &no_peak, 1, "vaapi", "", "refused");
  return 0;
}

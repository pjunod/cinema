#ifndef PLURX_DV_TRACE_H
#define PLURX_DV_TRACE_H

#include <errno.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libavutil/frame.h>
#include <libavutil/hwcontext.h>
#include <libavutil/mem.h>
#include <libavutil/time.h>
#include <libplacebo/vulkan.h>

// GPU-decoded surfaces that the Vulkan device cannot import (another GPU,
// a software Vulkan, a driver without dma-buf import) are copied to host
// memory instead. Sticky for the window; the helper reports it in its
// decoder trace as "vaapi-host-copy".
static bool dv_hw_host_copy;
// The caller's planar ten-bit packer for a host copy of a decoded surface.
static uint16_t *(*dv_host_pack)(const AVFrame *);
static AVFrame *dv_host_frame(const AVFrame *surface) {
  AVFrame *host = av_frame_alloc();
  if (!host || av_hwframe_transfer_data(host, surface, 0) < 0 ||
      av_frame_copy_props(host, surface) < 0) {
    av_frame_free(&host);
    return NULL;
  }
  return host;
}

// Full pixel digests are quality diagnostics, not independent serving evidence.
static bool dv_frame_hashes(void) {
  const char *value = getenv("PLURX_DV_FRAME_HASHES");
  return value && strcmp(value, "1") == 0;
}

// The observed runtime line, kept so each window of a window run carries it.
static char dv_gpu_runtime_line[512];
// Observe the actual selected device, including software Vulkan implementations.
static bool dv_gpu_runtime(pl_vulkan vk) {
  PFN_vkGetPhysicalDeviceProperties2 get_properties =
      (PFN_vkGetPhysicalDeviceProperties2)vk->get_proc_addr(
          vk->instance, "vkGetPhysicalDeviceProperties2");
  if (!get_properties)
    return false;
  VkPhysicalDeviceIDProperties ids = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES};
  VkPhysicalDeviceProperties2 props = {
      .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &ids};
  get_properties(vk->phys_device, &props);
  char device[33], driver[33];
  for (unsigned i = 0; i < VK_UUID_SIZE; i++) {
    snprintf(device + 2 * i, 3, "%02x", ids.deviceUUID[i]);
    snprintf(driver + 2 * i, 3, "%02x", ids.driverUUID[i]);
  }
  int length = snprintf(dv_gpu_runtime_line, sizeof(dv_gpu_runtime_line),
         "{\"kind\":\"gpu_runtime\",\"api_version\":%u,\"vendor_id\":%u,"
         "\"device_id\":%u,\"driver_version\":%u,\"device_type\":%u,"
         "\"device_uuid\":\"%s\",\"driver_uuid\":\"%s\"}\n",
         props.properties.apiVersion, props.properties.vendorID,
         props.properties.deviceID, props.properties.driverVersion,
         (unsigned)props.properties.deviceType, device, driver);
  if (length <= 0 || (size_t)length >= sizeof(dv_gpu_runtime_line))
    return false;
  fputs(dv_gpu_runtime_line, stdout);
  return true;
}

#define DV_SLOW_SURFACE_ALLOCATION_US 1000

struct dv_decoder_evidence {
  atomic_uint live_surfaces;
  unsigned peak_live_surfaces, tracking_dropped;
  unsigned allocation_calls, slow_allocations, allocation_errors;
  unsigned fixed_pool_enomem, vaapi_frames, software_frames, format_fallbacks;
  int max_fixed_pool_size;
  int64_t max_allocation_us;
};

struct dv_surface_reference {
  struct dv_decoder_evidence *evidence;
  AVBufferRef *surface;
};

static inline void dv_release_surface(void *opaque, uint8_t *data) {
  (void)data;
  struct dv_surface_reference *reference = opaque;
  atomic_fetch_sub_explicit(&reference->evidence->live_surfaces, 1,
                            memory_order_relaxed);
  av_buffer_unref(&reference->surface);
  av_free(reference);
}

static inline void dv_note_surface_allocation(struct dv_decoder_evidence *evidence,
                                              AVFrame *frame, int result,
                                              int pool_size, int64_t elapsed_us) {
  evidence->allocation_calls++;
  if (pool_size > evidence->max_fixed_pool_size)
    evidence->max_fixed_pool_size = pool_size;
  if (elapsed_us >= DV_SLOW_SURFACE_ALLOCATION_US)
    evidence->slow_allocations++;
  if (elapsed_us > evidence->max_allocation_us)
    evidence->max_allocation_us = elapsed_us;
  if (result < 0) {
    evidence->allocation_errors++;
    if (result == AVERROR(ENOMEM) && pool_size > 0)
      evidence->fixed_pool_enomem++;
    return;
  }

  // VA-API's buf[0] owns the checked-out surface (data[3] is the VASurfaceID).
  // Keep the original pool reference behind a buffer with the same data and
  // size. DPB, output and renderer clones all share this checkout's lifetime.
  AVBufferRef *surface = frame->buf[0];
  struct dv_surface_reference *reference = surface ? av_malloc(sizeof(*reference)) : NULL;
  if (reference) {
    *reference = (struct dv_surface_reference){evidence, surface};
    AVBufferRef *tracked = av_buffer_create(
        surface->data, surface->size, dv_release_surface, reference,
        av_buffer_is_writable(surface) ? 0 : AV_BUFFER_FLAG_READONLY);
    if (tracked) {
      // The layer allocates on one decoder thread. Final releases may come
      // from another owner, so only the live count needs atomic access.
      unsigned live = atomic_fetch_add_explicit(&evidence->live_surfaces, 1,
                                                memory_order_relaxed) + 1;
      if (live > evidence->peak_live_surfaces)
        evidence->peak_live_surfaces = live;
      frame->buf[0] = tracked;
      return;
    }
    av_free(reference);
  }
  // Observer memory pressure cannot change whether decoding can proceed.
  evidence->tracking_dropped++;
}

static inline int dv_observe_decoder_buffer(AVCodecContext *decoder, AVFrame *frame,
                                            int flags) {
  const AVHWFramesContext *pool = decoder->hw_frames_ctx
      ? (const AVHWFramesContext *)decoder->hw_frames_ctx->data : NULL;
  if (!pool || pool->format != AV_PIX_FMT_VAAPI)
    return avcodec_default_get_buffer2(decoder, frame, flags);

  int64_t started = av_gettime_relative();
  int result = avcodec_default_get_buffer2(decoder, frame, flags);
  dv_note_surface_allocation(decoder->opaque, frame, result,
                            pool->initial_pool_size, av_gettime_relative() - started);
  return result;
}

static inline enum AVPixelFormat
dv_choose_vaapi_format(struct dv_decoder_evidence *evidence,
                       const enum AVPixelFormat *offered) {
  for (const enum AVPixelFormat *p = offered; *p != AV_PIX_FMT_NONE; p++)
    if (*p == AV_PIX_FMT_VAAPI)
      return *p;
  if (evidence)
    evidence->format_fallbacks++;
  for (const enum AVPixelFormat *p = offered; *p != AV_PIX_FMT_NONE; p++)
    if (*p == AV_PIX_FMT_YUV420P10LE)
      return *p;
  return AV_PIX_FMT_NONE;
}

static inline const char *
dv_surface_evidence_status(const struct dv_decoder_evidence *evidence) {
  if (evidence->allocation_calls && evidence->peak_live_surfaces)
    return evidence->tracking_dropped ? "partial" : "observed";
  if (evidence->vaapi_frames || evidence->tracking_dropped)
    return "unavailable";
  return "not_observed";
}

static inline void dv_write_decoder_evidence(FILE *out,
                                             const struct dv_decoder_evidence *evidence,
                                             int layer, const char *requested,
                                             const char *device_reason, const char *outcome) {
  char peak[32] = "null";
  if (evidence->allocation_calls && evidence->peak_live_surfaces)
    snprintf(peak, sizeof(peak), "%u", evidence->peak_live_surfaces);
  fprintf(out,
          "{\"schema\":1,\"layer\":\"%s\",\"requested_backend\":\"%s\","
          "\"device_reason\":\"%s\",\"outcome\":\"%s\","
          "\"format_fallbacks\":%u,\"vaapi_frames\":%u,\"software_frames\":%u,"
          "\"surface_evidence\":\"%s\",\"peak_live_surfaces\":%s,\"tracking_dropped\":%u,"
          "\"max_fixed_pool_size\":%d,\"allocation_calls\":%u,"
          "\"slow_allocation_threshold_us\":%d,\"slow_allocations\":%u,"
          "\"max_allocation_us\":%" PRId64 ",\"allocation_errors\":%u,"
          "\"fixed_pool_enomem\":%u}\n",
          layer ? "el" : "bl", requested, device_reason, outcome,
          evidence->format_fallbacks, evidence->vaapi_frames, evidence->software_frames,
          dv_surface_evidence_status(evidence), peak, evidence->tracking_dropped,
          evidence->max_fixed_pool_size, evidence->allocation_calls,
          DV_SLOW_SURFACE_ALLOCATION_US, evidence->slow_allocations,
          evidence->max_allocation_us, evidence->allocation_errors,
          evidence->fixed_pool_enomem);
}
#endif

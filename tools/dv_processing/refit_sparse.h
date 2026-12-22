// SPDX-License-Identifier: Apache-2.0
// The sparse pass of --refit-stats (`--sparse`), for the quick F+ fit
// (FEL-RPU-REFIT-QUICK.md §2). Included by refit_mode.h only.
//
// It reads every coded access unit once and parses every RPU's
// scene_refresh_flag, so scenes, their frames and their pooling are the
// dense run's. It decodes only:
// - each picture that is a random-access picture in both layers (a sampled
//   picture: the fit's data); and
// - every picture of one interval between random-access pictures in STRIDE
//   (a validation interval: data the fit does not see).
// STRIDE follows the title's duration, so about REFIT_SPARSE_INTERVALS
// intervals of one second would be validated, and never fewer than one in
// REFIT_SPARSE_STRIDE, which an unknown duration gets. A title that turns out
// longer than its container says doubles it as it goes, so the pass never
// becomes a full decode. --sparse-stride N fixes it, for the controls.
//
// After trailing pictures are left out, both decoders are drained and flushed
// before the next random-access picture, so it starts afresh and nothing after
// it refers to what was left out. They are too before one that is not a clean
// random-access picture: a flush restarts the order count, which such a picture
// may then share with one still waiting for output. A title's own broken links
// are followed as the decoder follows them: the skipped leading pictures after
// them are not the title's. One that also tells the decoder to drop pictures it
// still holds is refused, because which ones a dense run drops depends on
// timing.
//
// JSON lines on stdout, statistics in RefitStats' layout:
//   {"kind":"sparse_picture","frame":F,"held_out":S}: a sampled picture;
//   {"kind":"sparse_validation","interval":G,"first_frame":F,"pictures":N,
//    "held_out":S}: the decoded pictures of validation interval G inside one
//    RPU scene, from frame F on, without the interval's random-access
//    picture;
//   {"kind":"sparse_scene", and the fields of a refit_scene line}: its fit
//    and held_out cover its sampled pictures only, and may cover none.
// Every line about a scene's pictures precedes that scene's line. Last,
//   {"kind":"sparse_summary","frames":N,"scenes":S,"rpu_scenes":R,
//    "median_scene_frames":M,"degenerate":BOOL,"sampled":K,"intervals":G,
//    "stride":T,"validated_intervals":V,"first_pts":P,"end_pts":P,
//    "time_base":"NUM/DEN"}.
// A sparse run does not resume. It exits as a dense run does; its caller
// takes no verdict about the title from a refusal.

#define REFIT_SPARSE_STRIDE 32
#define REFIT_SPARSE_INTERVALS 192
// Coded pictures between the oldest unsettled one and the newest: far more
// than any interval between random-access pictures.
#define REFIT_SPARSE_WINDOW 8192
// Decoded pictures whose scene is not settled yet, at 58 KB each.
#define REFIT_SPARSE_HELD 2048

struct refit_sparse_unit {
  int64_t pts, end, interval;
  struct refit_stats *stats; // fit then held-out, once decoded
  bool refresh, sampled, validates;
};

static bool refit_sparse;
static struct refit_sparse_unit refit_units[REFIT_SPARSE_WINDOW];
static int refit_unit_count, refit_units_held;
static int64_t refit_interval = -1, refit_interval_pts;
static int64_t refit_stride, refit_sampled, refit_validated;
static bool refit_stride_fixed;
// Whether the newest interval and the one before it are validated, and the
// intervals chosen since the stride last changed.
static bool refit_interval_validates, refit_previous_validates;
static int64_t refit_intervals_chosen;
// Per layer: the next coded picture follows an end of sequence (or starts the
// stream), and the newest random-access picture's RASL pictures are skipped.
static bool refit_sequence_ended[2] = {true, true}, refit_skips_rasl[2];
// The validation statistics of the RPU scene being settled.
static struct refit_stats *refit_validation;
static int64_t refit_validation_interval = -1, refit_validation_frame, refit_validation_pictures;
static int64_t refit_last_validated = -1;
// Trailing pictures were left out since the last one each decoder got.
static bool refit_gap;
static void refit_drain(void);

struct refit_unit_facts {
  bool random_access, restarts, refresh, skipped;
};

// One length-prefixed access unit: whether both layers' pictures are
// random-access pictures, whether they also cut off the pictures before them
// (an IDR or broken-link picture), the RPU's scene_refresh_flag, and whether
// the decoders skip the pictures as RASL ones after a broken link.
static struct refit_unit_facts refit_unit_read(const uint8_t *p, size_t size, unsigned width) {
  struct refit_unit_facts out = {false, false, false, false};
  bool rpus = false, skips[2] = {false, false}, restarts[2] = {false, false};
  int layer_random_access[2] = {-1, -1};
  while (size) {
    refit_content(size >= width, "coded access unit framing");
    uint32_t n = 0;
    for (unsigned i = 0; i < width; i++)
      n = (n << 8) | *p++;
    size -= width;
    refit_content(n >= 2 && n <= size, "coded access unit framing");
    unsigned type = (p[0] >> 1) & 63;
    int layer = 0;
    if (type == 63 && n >= 4) {
      layer = 1;
      type = (p[2] >> 1) & 63;
    }
    if (type < 32) {
      int random_access = type >= 16 && type <= 21;
      refit_content(layer_random_access[layer] < 0 || layer_random_access[layer] == random_access,
                    "one picture type per coded layer");
      if (layer_random_access[layer] < 0) {
        // First in the slice header: first_slice_segment_in_pic_flag, then
        // no_output_of_prior_pics_flag, which a CRA picture after an end of
        // sequence implies.
        if (random_access && refit_interval >= 0)
          refit_content(type == 21 ? !refit_sequence_ended[layer]
                                   : n > (layer ? 4u : 2u) && !(p[layer ? 4 : 2] & 0x40),
                        "a sequence that keeps the pictures before it");
        restarts[layer] = random_access && type < 21;
        if (random_access)
          refit_skips_rasl[layer] = type < 21 || refit_sequence_ended[layer];
        skips[layer] = (type == 8 || type == 9) && refit_skips_rasl[layer];
        refit_sequence_ended[layer] = false;
      }
      layer_random_access[layer] = random_access;
    } else if (type == 36 || type == 37) {
      refit_sequence_ended[layer] = true;
    } else if (type == 62 && !layer) {
      refit_content(!rpus, "one RPU per access unit");
      rpus = true;
      DoviRpuOpaque *rpu = dovi_parse_unspec62_nalu(p, n);
      refit_content(rpu != NULL && dovi_rpu_get_error(rpu) == NULL, "RPU parser");
      const DoviVdrDmData *dm = dovi_rpu_get_vdr_dm_data(rpu);
      refit_content(dm != NULL, "fresh RPU DM data");
      out.refresh = dm->scene_refresh_flag != 0;
      dovi_rpu_free_vdr_dm_data(dm);
      dovi_rpu_free(rpu);
    }
    size -= n;
    p += n;
  }
  refit_content(rpus && layer_random_access[0] >= 0 && layer_random_access[1] >= 0,
                "a base picture, an enhancement picture and an RPU per access unit");
  need_pairing(restarts[0] == restarts[1], "a sequence that restarts in one layer only");
  out.restarts = restarts[0];
  need_pairing(skips[0] == skips[1], "a leading picture skipped in one layer only");
  out.skipped = skips[0];
  out.random_access = layer_random_access[0] == 1 && layer_random_access[1] == 1;
  return out;
}

// A new interval between random-access pictures begins.
static void refit_interval_begin(const AVFormatContext *input) {
  if (!refit_stride) {
    double seconds = input->duration > 0 ? (double)input->duration / AV_TIME_BASE : INFINITY;
    double stride = seconds / REFIT_SPARSE_INTERVALS;
    refit_stride = stride < 1.0                   ? 1
                   : stride > REFIT_SPARSE_STRIDE ? REFIT_SPARSE_STRIDE
                                                  : (int64_t)stride;
  }
  refit_interval++;
  refit_previous_validates = refit_interval_validates;
  refit_interval_validates = refit_interval % refit_stride == refit_stride / 2;
  if (refit_interval_validates && ++refit_intervals_chosen == 2 * REFIT_SPARSE_INTERVALS &&
      !refit_stride_fixed && refit_stride < REFIT_SPARSE_STRIDE) {
    refit_stride = refit_stride * 2 < REFIT_SPARSE_STRIDE ? refit_stride * 2 : REFIT_SPARSE_STRIDE;
    refit_intervals_chosen = 0;
  }
}

static void refit_validation_write(void) {
  if (!refit_validation_pictures)
    return;
  need(printf("{\"kind\":\"sparse_validation\",\"interval\":%lld,\"first_frame\":%lld,"
              "\"pictures\":%lld,\"held_out\":",
              (long long)refit_validation_interval, (long long)refit_validation_frame,
              (long long)refit_validation_pictures) > 0 &&
           refit_stats_json(stdout, refit_validation) && fputs("}\n", stdout) != EOF,
       "validation statistics write");
  memset(refit_validation, 0, sizeof(*refit_validation));
  refit_validation_pictures = 0;
}

static bool refit_sparse_emit(const struct refit_scene *scene, void *unused);

// Settle every coded picture up to `horizon` in presentation order: each
// joins its scene, with its statistics when it was decoded. Stops at a
// picture the decoders still owe.
static void refit_sparse_settle(int64_t horizon) {
  int done = 0;
  for (; done < refit_unit_count && refit_units[done].pts <= horizon; done++) {
    struct refit_sparse_unit *unit = &refit_units[done];
    bool decoded = unit->sampled || unit->validates;
    if (decoded && !unit->stats)
      break;
    if (refit_raw->frames && unit->refresh) {
      refit_validation_write();
      refit_close_raw_into(refit_sparse_emit);
    }
    if (!refit_raw->frames) {
      refit_raw->first_frame = refit_paired;
      refit_raw->first_pts = unit->pts;
    }
    need(!refit_paired || unit->pts > last_pts, "rising coded presentation times");
    last_pts = unit->pts;
    if (!refit_paired)
      refit_first_pts = unit->pts;
    need(++refit_paired <= REFIT_MAX_TITLE_FRAMES, "bounded title frame count");
    refit_raw->frames++;
    refit_raw->end_pts = refit_end_pts = unit->end;
    if (!decoded)
      continue;
    if (unit->sampled) {
      refit_stats_merge(&refit_raw->fit, &unit->stats[0]);
      refit_stats_merge(&refit_raw->held_out, &unit->stats[1]);
      need(printf("{\"kind\":\"sparse_picture\",\"frame\":%lld,\"held_out\":",
                  (long long)(refit_paired - 1)) > 0 &&
               refit_stats_json(stdout, &unit->stats[1]) && fputs("}\n", stdout) != EOF,
           "sampled picture write");
      refit_sampled++;
    } else {
      if (refit_validation_interval != unit->interval)
        refit_validation_write();
      if (!refit_validation_pictures) {
        refit_validation_interval = unit->interval;
        refit_validation_frame = refit_paired - 1;
      }
      if (refit_last_validated != unit->interval) {
        refit_last_validated = unit->interval;
        refit_validated++;
      }
      refit_stats_merge(refit_validation, &unit->stats[1]);
      refit_validation_pictures++;
    }
    free(unit->stats);
    refit_units_held--;
  }
  refit_unit_count -= done;
  memmove(refit_units, refit_units + done, (size_t)refit_unit_count * sizeof(refit_units[0]));
}

// refit_frame's end in this pass: the picture's statistics wait in its unit.
static void refit_sparse_picture(const AVFrame *bl, bool refresh) {
  for (int i = 0; i < refit_unit_count; i++) {
    struct refit_sparse_unit *unit = &refit_units[i];
    if (unit->pts != bl->pts)
      continue;
    need((unit->sampled || unit->validates) && !unit->stats, "one decode per coded picture");
    refit_content(unit->refresh == refresh && unit->end == bl->pts + bl->duration,
                  "coded and decoded picture facts agree");
    need(!unit->sampled || (bl->flags & AV_FRAME_FLAG_KEY), "sampled picture is independent");
    need(++refit_units_held <= REFIT_SPARSE_HELD, "bounded held picture statistics");
    unit->stats = malloc(2 * sizeof(*unit->stats));
    need(unit->stats != NULL, "picture statistics allocation");
    for (int k = 0; k < 2; k++) {
      refit_stats_finish_frame(refit_frame_stats[k]);
      unit->stats[k] = *refit_frame_stats[k];
    }
    return;
  }
  need(0, "decoded picture without a coded one");
}

static void refit_sparse_packet(const AVFormatContext *input, const AVStream *stream,
                                AVPacket *packet) {
  const AVCodecParameters *par = stream->codecpar;
  refit_content(par->extradata_size >= 23 && par->extradata[0] == 1,
                "length-prefixed coded access units");
  need(packet->size > 0 && packet->pts != AV_NOPTS_VALUE && packet->duration > 0 &&
           packet->pts <= INT64_MAX - packet->duration,
       "coded access unit PTS and positive duration");
  unsigned width = 1u + (par->extradata[21] & 3);
  need_pairing(!refit_missing_el(packet->data, (size_t)packet->size, width),
               "missing enhancement-layer picture in coded AU");
  struct refit_unit_facts facts = refit_unit_read(packet->data, (size_t)packet->size, width);
  int64_t settled = INT64_MIN;
  if (facts.random_access) {
    if (refit_interval >= 0) {
      need(packet->pts > refit_interval_pts, "rising random-access presentation times");
      // Nothing coded from here on presents before the previous
      // random-access picture.
      settled = refit_interval_pts;
    }
    refit_interval_begin(input);
    refit_interval_pts = packet->pts;
  }
  // What the decoders of a dense run cannot decode is not in its output.
  if (refit_interval < 0 || facts.skipped)
    return;
  // Leading pictures present in the interval before. The title's first have
  // none, and belong to its first.
  bool leading = packet->pts < refit_interval_pts && refit_interval > 0;
  int64_t interval = leading ? refit_interval - 1 : refit_interval;
  struct refit_sparse_unit unit = {
      .pts = packet->pts,
      .end = packet->pts + packet->duration,
      .interval = interval,
      .refresh = facts.refresh,
      .sampled = facts.random_access,
      .validates = !facts.random_access &&
                   (leading ? refit_previous_validates : refit_interval_validates),
  };
  need(refit_unit_count < REFIT_SPARSE_WINDOW, "bounded random-access interval");
  int at = refit_unit_count++;
  for (; at > 0 && refit_units[at - 1].pts > unit.pts; at--)
    refit_units[at] = refit_units[at - 1];
  need(!at || refit_units[at - 1].pts != unit.pts, "distinct coded presentation times");
  refit_units[at] = unit;
  if (unit.sampled || unit.validates) {
    if (refit_gap || (facts.restarts && refit_interval > 0)) {
      need(unit.sampled, "a random-access picture after a gap");
      refit_drain();
      avcodec_flush_buffers(layers[0].decoder);
      avcodec_flush_buffers(layers[1].decoder);
    }
    send_layer(&layers[0], packet);
    send_layer(&layers[1], packet);
    refit_gap = false;
  } else if (!leading) {
    // No later picture refers to a leading one.
    refit_gap = true;
  }
  if (settled != INT64_MIN)
    refit_sparse_settle(settled);
}

static bool refit_sparse_emit(const struct refit_scene *scene, void *unused) {
  (void)unused;
  return refit_scene_line(scene, "sparse_scene");
}

static void refit_sparse_finish(void) {
  refit_sparse_settle(INT64_MAX);
  refit_content(refit_unit_count == 0, "every sampled picture decodes");
  refit_validation_write();
  refit_close_raw_into(refit_sparse_emit);
  need(refit_pool_finish(refit_pooled, refit_sparse_emit, NULL), "scene statistics write");
  double median = refit_median(refit_lengths, refit_lengths_count);
  need(printf("{\"kind\":\"sparse_summary\",\"frames\":%lld,\"scenes\":%lld,\"rpu_scenes\":%lld,"
              "\"median_scene_frames\":%.17g,\"degenerate\":%s,\"sampled\":%lld,"
              "\"intervals\":%lld,\"stride\":%lld,\"validated_intervals\":%lld,"
              "\"first_pts\":%lld,\"end_pts\":%lld,\"time_base\":\"%d/%d\"}\n",
              (long long)refit_paired, (long long)refit_pooled->emitted,
              (long long)refit_pooled->rpu_scenes, median,
              median < REFIT_MIN_SCENE_FRAMES ? "true" : "false", (long long)refit_sampled,
              (long long)(refit_interval + 1), (long long)refit_stride,
              (long long)refit_validated, (long long)refit_first_pts, (long long)refit_end_pts,
              source_time_base.num, source_time_base.den) > 0,
       "sparse summary write");
}

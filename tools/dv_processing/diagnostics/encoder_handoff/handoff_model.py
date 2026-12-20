"""Per-frame traffic of each route that hands composed frames to an encoder.

Three quantities are kept apart, because PROPOSAL §5.6 warns against reading
one as another:

- **logical payload**: the bytes of one exported frame times the frame rate.
  At 3840x2160, 24 fps, yuv420p10le (16-bit containers) that is
  597,196,800 B/s, the figure quoted in §5.6. It is a property of the frame
  format, not of any bus.
- **modelled copies**: what each stage of a route moves per frame, from the
  traced source (README "Current route"). A model, labelled with where each
  stage was read and whether the byte count is traced or assumed.
- **measured traffic**: counters captured on a node during a run
  (handoff_metrics). The model never fills a measured value.

Subtitle burn is its own route. The reconstructed FEL recipe refuses a
subtitle burn (plurx-core transcode/vod.rs, `vod_completed_reconstructed_pipe_args`
and the segment recipe check), so burn traffic never rides on the FEL pipe
and must be measured on its own runs.
"""

from dataclasses import dataclass, field
from fractions import Fraction

# Where bytes cross. device_internal stays in GPU memory; host_copy is a
# CPU memcpy-equivalent (read and write of the same bytes count once each).
CROSSINGS = ("device_to_host", "host_to_device", "host_copy", "disk_write", "disk_read", "device_internal")

FEL_ROUTES = (
    "fel-streaming-nvenc",
    "fel-streaming-vaapi",
    "fel-finite-rgb48",
    "device-vaapi-dmabuf",
    "device-nvenc-cuda",
)
BURN_ROUTES = ("burn-cpu-overlay",)
ROUTES = FEL_ROUTES + BURN_ROUTES


@dataclass(frozen=True)
class Raster:
    width: int
    height: int
    fps: Fraction

    def __post_init__(self):
        if self.width <= 0 or self.height <= 0 or self.width % 2 or self.height % 2:
            raise ValueError("4:2:0 raster needs positive even dimensions")
        if self.fps <= 0:
            raise ValueError("frame rate must be positive")

    @property
    def pixels(self):
        return self.width * self.height

    def yuv420_16bit_bytes(self):
        """yuv420p10le or p010le: 1.5 samples per pixel, 2 bytes each."""
        return self.pixels * 3

    def yuv420_packed10_bytes(self):
        """The same samples with no container padding (10 of 16 bits)."""
        return self.pixels * 3 * 10 // 16

    def rgb48_bytes(self):
        return self.pixels * 6

    def rgba32f_bytes(self):
        return self.pixels * 16


@dataclass(frozen=True)
class Stage:
    name: str
    crossing: str
    bytes_per_frame: int
    reference: str
    certainty: str  # "traced" from source, or "assumed" (library internals)

    def __post_init__(self):
        if self.crossing not in CROSSINGS:
            raise ValueError(f"unknown crossing {self.crossing}")
        if self.certainty not in ("traced", "assumed"):
            raise ValueError("certainty is traced or assumed")


@dataclass(frozen=True)
class RouteModel:
    route: str
    raster: Raster
    stages: tuple = field(default_factory=tuple)
    subtitle_burn: bool = False
    note: str = ""

    def logical_payload_bytes_per_frame(self):
        if self.route == "fel-finite-rgb48":
            return self.raster.rgb48_bytes()
        return self.raster.yuv420_16bit_bytes()

    def logical_payload_bytes_per_second(self):
        return Fraction(self.logical_payload_bytes_per_frame()) * self.raster.fps

    def bytes_per_frame(self, crossing):
        return sum(s.bytes_per_frame for s in self.stages if s.crossing == crossing)

    def summary(self):
        fps = self.raster.fps
        return {
            "route": self.route,
            "subtitle_burn": self.subtitle_burn,
            "raster": {"width": self.raster.width, "height": self.raster.height,
                       "fps": f"{fps.numerator}/{fps.denominator}"},
            "logical_payload": {
                "bytes_per_frame": self.logical_payload_bytes_per_frame(),
                "bytes_per_second": float(self.logical_payload_bytes_per_second()),
                "packed_10bit_bytes_per_frame": self.raster.yuv420_packed10_bytes(),
                "kind": "logical payload, not bus traffic",
            },
            "modelled_copies": {
                "kind": "model from traced source; not a measurement",
                "per_frame": {c: self.bytes_per_frame(c) for c in CROSSINGS},
                "per_second": {c: float(self.bytes_per_frame(c) * fps) for c in CROSSINGS},
                "stages": [s.__dict__ for s in self.stages],
            },
            "note": self.note,
        }


HELPER = "tools/dv_processing"
SEGMENT = "crates/plurxd-media-core/src/dv_segment.rs"
VOD = "crates/plurx-core/src/transcode/vod.rs"
BURN = "crates/plurx-core/src/transcode/mod.rs"


def _streaming(raster, upload_ref, mapped):
    frame = raster.yuv420_16bit_bytes()
    stages = [
        Stage("compose and convert to three R16 planes", "device_internal", frame,
              f"{HELPER}/yuv420p10.h dv_yuv10_export_color", "traced"),
        Stage("plane download", "device_to_host", frame,
              f"{HELPER}/yuv420p10.h pl_tex_download", "traced"),
    ]
    if not mapped:
        # Without host-mapped buffers pl_tex_download(.ptr) stages through a
        # driver-visible buffer and copies out on the host.
        stages.append(Stage("staging copy out of the download buffer", "host_copy", frame,
                            "libplacebo pl_tex_download(.ptr)", "assumed"))
    stages += [
        Stage("NUT packet write into the encoder pipe", "host_copy", frame,
              f"{HELPER}/segment_decode_render.c write_frame", "traced"),
        Stage("encoder reads the pipe", "host_copy", frame,
              f"{SEGMENT} streaming NUT on fd3", "traced"),
        Stage("planar yuv420p10le to p010le repack (read)", "host_copy", frame,
              f"{VOD} reconstructed filter format=p010le", "traced"),
        Stage("planar yuv420p10le to p010le repack (write)", "host_copy", frame,
              f"{VOD} reconstructed filter format=p010le", "traced"),
        Stage("encoder input upload", "host_to_device", frame, upload_ref, "traced"),
    ]
    return stages


def route_model(route, raster, mapped=True, subtitle_burn=False):
    """The modelled stages of one route. Refuses burn on any FEL route."""
    if route not in ROUTES:
        raise ValueError(f"unknown route {route}")
    if subtitle_burn and route in FEL_ROUTES:
        raise ValueError("the reconstructed FEL recipe refuses a subtitle burn; measure burn on its own route")
    if route in BURN_ROUTES and not subtitle_burn:
        raise ValueError("the burn route exists only for subtitle-burn runs")
    frame = raster.yuv420_16bit_bytes()
    if route == "fel-streaming-nvenc":
        stages = _streaming(raster, "ffmpeg hevc_nvenc copies system-memory p010le into its input surface", mapped)
        note = "Production streaming window: helper -> NUT pipe -> ffmpeg -> NVENC."
    elif route == "fel-streaming-vaapi":
        stages = _streaming(raster, f"{VOD} hwupload=extra_hw_frames=4", mapped)
        note = "Production streaming window on VA-API: helper -> NUT pipe -> ffmpeg hwupload -> hevc_vaapi."
    elif route == "fel-finite-rgb48":
        rgba, rgb = raster.rgba32f_bytes(), raster.rgb48_bytes()
        stages = [
            Stage("RGBA32F render download", "device_to_host", rgba,
                  f"{HELPER}/fel_renderer.h full renderer frame download", "traced"),
            Stage("CPU pack RGBA32F to rgb48 (read)", "host_copy", rgba,
                  f"{HELPER}/rgb48.h dv_pack_rgba_rgb48", "traced"),
            Stage("CPU pack RGBA32F to rgb48 (write)", "host_copy", rgb,
                  f"{HELPER}/rgb48.h dv_pack_rgba_rgb48", "traced"),
            Stage("reconstructed.rgb48le written", "disk_write", rgb,
                  f"{SEGMENT} finite segment renderer output", "traced"),
            Stage("mux reads rgb48le", "disk_read", rgb, f"{SEGMENT} timestamped NUT mux", "traced"),
            Stage("mux writes NUT intermediate", "disk_write", rgb, f"{SEGMENT} timestamped NUT mux", "traced"),
            Stage("encoder reads NUT intermediate", "disk_read", rgb, f"{SEGMENT} DV segment encoder", "traced"),
            Stage("rgb48 to 4:2:0 10-bit conversion (read)", "host_copy", rgb, "encoder filter graph", "assumed"),
            Stage("rgb48 to 4:2:0 10-bit conversion (write)", "host_copy", frame, "encoder filter graph", "assumed"),
            Stage("encoder input upload", "host_to_device", frame, "encoder", "assumed"),
        ]
        note = "Finite qualification/probe contract; not the streaming window."
    elif route == "device-vaapi-dmabuf":
        stages = [
            Stage("compose and convert into a P010-layout image", "device_internal", frame,
                  "candidate: Y R16 + CbCr RG16 planes exported as DMA-BUF", "assumed"),
            Stage("VA surface imported from the DMA-BUF (no copy)", "device_internal", 0,
                  "candidate: vaCreateSurfaces with DRM PRIME descriptors", "assumed"),
        ]
        note = "Candidate: in-process hevc_vaapi on the render device; frame never leaves VRAM."
    elif route == "device-nvenc-cuda":
        stages = [
            Stage("compose and convert into a P010-layout image", "device_internal", frame,
                  "candidate: exportable Vulkan memory", "assumed"),
            Stage("copy into the registered NVENC input (device to device)", "device_internal", frame,
                  "candidate: cuImportExternalMemory + NVENC CUDA input", "assumed"),
        ]
        note = "Candidate: in-process NVENC fed from CUDA-imported Vulkan memory."
    else:  # burn-cpu-overlay
        stages = [
            Stage("decoded frame download for the CPU overlay", "device_to_host", frame,
                  f"{BURN} overlay draws in system memory", "assumed"),
            Stage("overlay reads the main picture", "host_copy", frame, f"{BURN} overlay=...:format=yuv420p10", "traced"),
            Stage("overlay writes the composite", "host_copy", frame, f"{BURN} overlay=...:format=yuv420p10", "traced"),
            Stage("encoder input upload after the composite", "host_to_device", frame,
                  f"{BURN} upload suffix after the composite", "traced"),
        ]
        note = "Subtitle burn on Linux; never combined with the FEL recipe today."
    return RouteModel(route, raster, tuple(stages), subtitle_burn, note)

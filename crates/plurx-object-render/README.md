# plurx-object-render

Renders Dolby TrueHD object audio (presentation 3) to 12-channel 7.1.4 PCM
(FFmpeg order FL FR FC LFE BL BR SL SR TFL TFR TBL TBR, 48 kHz, s24le). It
decodes access units with the `truehd` crate, reads object positions and gains
from the OAMD metadata, and pans each object onto the 7.1.4 speakers with a
constant-power Cartesian panner. There is no I/O: callers push access units and
receive bytes.

## Label rule

The output is always labelled "7.1.4 PCM (object render)". Never call it
"Dolby Atmos" in any user-facing text: it is a Plurx rendering of the objects,
not a Dolby decode.

## Not rendered yet

Object size, zone constraints and screen-referenced positions are ignored.
Objects are panned as point sources at their OAMD position.

## Failing closed

The upstream decoder is experimental. Callers must treat any `RenderError`
(including `Unsupported` and `Discontinuity`) as the end of the render and never
keep its output. Plurx ends the session's producer, so playback fails over
rather than continuing with no audio. Bump `RENDERER_VERSION` whenever output bytes change,
and repeat the render golden check when upgrading the `truehd` or `oamd` pins.

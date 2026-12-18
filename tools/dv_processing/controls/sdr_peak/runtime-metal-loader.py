#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Prepare a local-only runtime loader when the offline Metal compiler is absent."""

from pathlib import Path
import sys

root = Path(sys.argv[1]) / "libavfilter"
makefile = root / "Makefile"
lines = makefile.read_text().splitlines(keepends=True)
dependency = "metal/vf_tonemap_videotoolbox.metallib.o"
assert sum(dependency in line for line in lines) == 1
makefile.write_text("".join(line for line in lines if dependency not in line))

path = root / "vf_tonemap_videotoolbox.m"
text = path.read_text()
start = text.index("    lib_data = dispatch_data_create(")
end = text.index("    if (ns_error)", start)
text = text[:start] + """    NSString *shader_path = @(getenv("CINEMA_PEAK_METAL_SOURCE"));
    NSString *shader = [NSString stringWithContentsOfFile:shader_path
                                                encoding:NSUTF8StringEncoding error:&ns_error];
    if (shader)
        ctx->mtl_library = [ctx->mtl_device newLibraryWithSource:shader options:nil error:&ns_error];
""" + text[end:]
path.write_text(text.replace("    dispatch_data_t lib_data;\n", ""))

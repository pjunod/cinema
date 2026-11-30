"""Exercise exclusive window metadata boundaries with actual decoded pictures.

Run inside the existing control image after generating valid/invalid-area RPUs
and compiling make_movie and the current renderer. All outputs use a new child
directory so earlier control evidence stays intact.
"""
import argparse
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import subprocess


TIMESTAMPS = 'setts=pts=N/(24*TB):dts=N/(24*TB):duration=1/(24*TB)'


def control_ffmpeg(binary, *args):
    subprocess.run([binary, '-nostdin', '-v', 'error', '-threads', '1',
                    *map(str, args)], check=True, timeout=60)


def author_gops(root, work, ffmpeg, cases, raster='64x64', *, bt2020_pq=False):
    color_tags = ('-color_primaries', 'bt2020', '-colorspace', 'bt2020nc',
                  '-color_trc', 'smpte2084') if bt2020_pq else ()
    encoder_params = 'pools=none:frame-threads=1:bframes=0:keyint=18:log-level=error'
    if bt2020_pq:
        # The EL-dropped Annex B remux infers Profile 8 compatibility
        # from the coded base-layer SPS, independently of container tags.
        encoder_params += ':colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc'
    for layer, color in [('bl', 'gray'), ('el', 'black')]:
        ffmpeg('-f', 'lavfi', '-i', f'color=c={color}:s={raster}:r=24',
               '-frames:v', '18', '-pix_fmt', 'yuv420p10le', '-c:v', 'libx265',
               '-x265-params', encoder_params,
               *color_tags,
               work / f'{layer}.mkv')
    for case in cases:
        subprocess.run([str(root / 'make_movie'), str(work / 'bl.mkv'),
                        str(work / 'el.mkv'), str(root / case / 'rpus'),
                        str(work / f'{case}.mkv'), 'normal'],
                       check=True, timeout=30, stdout=subprocess.DEVNULL)


def author_valid_source(root, work, ffmpeg_binary, ffprobe, mkvmerge):
    work.mkdir()

    def ffmpeg(*args):
        control_ffmpeg(ffmpeg_binary, *args)

    # The playback fixture must offer a real Auto encode rung.
    author_gops(root, work, ffmpeg, ['valid'], raster='640x360', bt2020_pq=True)
    # Append complete GOPs without losing the Matroska Profile 7 mapping.
    # The clip retains an exclusive boundary after the last 48-picture window.
    source = work / 'source.mkv'
    appended = work / 'appended.mkv'
    gop = work / 'valid.mkv'
    repeats = 49
    pictures = 18 * repeats
    subprocess.run([mkvmerge, '--quiet', '-o', str(appended),
                    str(gop), *[f'+{gop}'] * (repeats - 1)],
                   check=True, timeout=60)

    # Appending individual millisecond-scale GOPs accumulates roundoff.
    # Assign the single video track one continuous 24 fps timestamp grid
    # while retaining the Matroska Profile 7 mapping and coded pictures.
    timestamps = work / 'timestamp-grid.txt'
    with timestamps.open('w', encoding='ascii') as output:
        output.write('# timestamp format v2\n')
        for frame in range(pictures):
            ns = round(Fraction(frame * 1_000_000_000, 24))
            ms, fractional_ms = divmod(ns, 1_000_000)
            output.write(f'{ms}.{fractional_ms:06d}\n')
    subprocess.run([mkvmerge, '--quiet', '-o', str(source),
                    '--timestamps', f'0:{timestamps}', str(appended)],
                   check=True, timeout=60)

    probe = json.loads(subprocess.check_output(
        [ffprobe, '-v', 'error', '-select_streams', 'v:0', '-show_packets',
         '-show_streams', '-show_entries', 'stream:packet=pts',
         '-of', 'json', source], timeout=30))
    stream, = probe['streams']
    config = [record for record in stream.get('side_data_list', [])
              if record.get('side_data_type') == 'DOVI configuration record']
    assert len(config) == 1 and config[0]['dv_profile'] == 7, config
    assert all(config[0][flag] == 1 for flag in (
        'bl_present_flag', 'el_present_flag', 'rpu_present_flag')), config
    pts = sorted(int(packet['pts']) for packet in probe['packets'])
    tick = Fraction(stream['time_base'])
    assert len(pts) == len(set(pts)) == pictures, len(pts)
    assert pts[0] == 0 and stream['avg_frame_rate'] == '24/1', stream
    for frame, timestamp in enumerate(pts):
        actual = timestamp * tick
        expected = Fraction(frame, 24)
        assert abs(actual - expected) <= tick, (frame, actual, expected)
        if frame % 48 == 0:
            assert actual == expected, (frame, actual, expected)


def test_exclusive_window_metadata_boundary():
    root = Path('/work')
    work = root / 'exclusive-boundary'
    work.mkdir()
    env = os.environ | {
        'LD_LIBRARY_PATH': '/work/prefix/lib/aarch64-linux-gnu',
        'VK_ICD_FILENAMES': '/usr/share/vulkan/icd.d/lvp_icd.aarch64.json',
        'XDG_RUNTIME_DIR': '/work/runtime',
    }
    (root / 'runtime').mkdir(exist_ok=True)
    (root / 'runtime').chmod(0o700)

    def ffmpeg(*args):
        control_ffmpeg('ffmpeg', *args)

    author_gops(root, work, ffmpeg, ['valid', 'invalid-area'])
    ffmpeg('-i', work / 'valid.mkv', '-map', '0:v:0', '-c:v', 'copy',
           '-bsf:v', TIMESTAMPS, work / 'valid18.mkv')
    (work / 'repeat.txt').write_text('file valid18.mkv\n' * 3)
    ffmpeg('-f', 'concat', '-safe', '0', '-i', work / 'repeat.txt',
           '-map', '0:v:0', '-frames:v', '48', '-c:v', 'copy',
           '-bsf:v', TIMESTAMPS, work / 'first48.mkv')
    ffmpeg('-i', work / 'invalid-area.mkv', '-map', '0:v:0', '-c:v', 'copy',
           '-bsf:v', TIMESTAMPS, work / 'last18.mkv')
    (work / 'concat.txt').write_text('file first48.mkv\nfile last18.mkv\n')
    source = work / 'source.mkv'
    ffmpeg('-f', 'concat', '-safe', '0', '-i', work / 'concat.txt',
           '-map', '0:v:0', '-c:v', 'copy', source)
    results = []
    for base_only in [False, True]:
        for later in [False, True]:
            output = work / f'{"base" if base_only else "fel"}-{int(later)}'
            output.mkdir()
            with source.open('rb') as src, (output / 'out.nut').open('xb') as out:
                command = [str(root / 'bin/segment_decode_render'),
                           f'/proc/self/fd/{src.fileno()}', '.', '0', '64', '64',
                           '64', '64', '64', '0', 'bt2020-pq-master-clip',
                           f'/proc/self/fd/{out.fileno()}',
                           '2/1' if later else '0/1',
                           '11/4' if later else '2/1', '512']
                if base_only:
                    command[7:9] = ['0', '0']
                    command.append('base-rpu')
                completed = subprocess.run(command, cwd=output, env=env,
                                           pass_fds=(src.fileno(), out.fileno()),
                                           capture_output=True, timeout=60)
            (output / 'stdout').write_bytes(completed.stdout)
            (output / 'stderr').write_bytes(completed.stderr)
            events = [json.loads(line) for line in completed.stdout.splitlines()]
            if later:
                assert completed.returncode == 1, completed.stderr.decode()
                reason = (b'invalid base active area' if base_only
                          else b'invalid active area metadata')
                assert reason in completed.stderr, completed.stderr.decode()
                assert not any(e['kind'] == 'window_complete' for e in events)
            else:
                assert completed.returncode == 0, completed.stderr.decode()
                receipt = next(e for e in events if e['kind'] == 'window_complete')
                assert receipt['frames'] == 48 and receipt['boundary_observed']
                assert receipt['boundary_pts_ticks'] == 2000
                decoded = subprocess.check_output([
                    'ffmpeg', '-nostdin', '-v', 'error', '-threads', '1', '-i',
                    str(output / 'out.nut'), '-pix_fmt', 'rgb48le', '-f',
                    'rawvideo', 'pipe:1'], timeout=30)
                assert len(decoded) == 48 * 64 * 64 * 6
            results.append({'base_only': base_only, 'later_window': later,
                            'exit': completed.returncode})
    (work / 'receipt.json').write_text(json.dumps({
        'source_sha256': hashlib.sha256(source.read_bytes()).hexdigest(),
        'cases': results,
    }, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--author-valid-only', type=Path, metavar='FRESH_DIRECTORY')
    parser.add_argument('--controls', type=Path, default=Path('/work'),
                        help='existing make_movie and valid/rpus output directory')
    parser.add_argument('--ffmpeg', default='ffmpeg')
    parser.add_argument('--ffprobe', default='ffprobe')
    parser.add_argument('--mkvmerge', default='mkvmerge')
    args = parser.parse_args()
    if args.author_valid_only is None:
        test_exclusive_window_metadata_boundary()
    else:
        author_valid_source(args.controls, args.author_valid_only,
                            args.ffmpeg, args.ffprobe, args.mkvmerge)

#!/usr/bin/env python3
"""GPU composition stage (fel_compose.h) against the CCM 001 reference
(fel_reference_composer.h), code for code.

Each case runs controls/fel_compose_control and
diagnostics/fel_quality/fel_reference_compose on the same parameters and
layers and compares the composed 4:2:0 planes (hdr_bit_depth codes).
Acceptance: the composed codes are identical on every sample of every case.
The plan's milestone 5.3 allows 1 code (12-bit); this control is stricter
because the stage is integer arithmetic, and because a 1-code allowance
passes a stage that drops clause 5.4.3.3's rounding or the floor of negative
residuals (both found by mutating the shader), which is the half-code bias
milestone 5.2 measured in today's composition.

Cases:
- synthetic: seeded vectors that span what the stage admits: 2-9 pivots,
  polynomial and MMR (orders 1-3) pieces, coefficients up to clause 5.3.3's
  integer-part bounds (polynomial -64..63, MMR -65536..65535) and cases one
  step outside them, which both must refuse, a clamp that binds and one that
  cannot, an EL at
  BL size and at half size, 8- and 10-bit layers, 10- and 12-bit output,
  denominators 15-32, pictures whose edges exercise every filter tap, and
  (odd seeds) each layer's Cb and Cr in one texture, as a mapped decoder
  surface delivers them.
- capture: real frames from a layer capture (capture_layers.c bl.yuv,
  el.yuv, events.jsonl, metadata.jsonl with MMR coefficients); needs numpy.

--control may be the GPU control (controls/fel_compose_control.c) or the
shader's CPU port (controls/fel_compose_cpu_port.py), which takes the same
arguments.

usage: run_fel_compose_parity.py --control BIN --oracle BIN --work DIR
           [--synthetic N] [--capture DIR --frames F ...]... --out RESULT.json
           [--share-report REDACTED.json]
"""
import argparse
import array
from fractions import Fraction
import hashlib
import json
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

try:  # numpy speeds up 4K captures; both modes can use the standard library
    import numpy as np
except ImportError:
    np = None

ACCEPT_CODES = 0
PLAN_ACCEPT_CODES = 1


def frc1(p):
    """frc1 text from a synthetic parameter dict (the oracle's CLI format)."""
    out = ['frc1', p['denom'], p['bl'], p['el'], p['hdr'], 0]
    for c in range(3):
        m = p['map'][c]
        out += [len(m['pivots']), *m['pivots']]
        for piece in m['pieces']:
            if piece['idc'] == 0:
                coef = piece['coef'] + [0] * (3 - len(piece['coef']))
                out += [0, piece['order'], *coef[:3], 1, 0] + [0] * 21
            else:
                out += [1, 1, 0, 0, 0, piece['order'], piece['coef'][0], *piece['coef'][1:22]]
        n = p['nlq'][c]
        out += [n['offset'], n['slope'], n['threshold'], n['max']]
    return ' '.join(map(str, out)) + '\n'


def synthetic_case(seed):
    rng = random.Random(seed)
    unused = random.Random(f'{seed}/unused')
    bl = rng.choice([10, 10, 10, 8])
    el = rng.choice([10, 10, 10, 8])
    hdr = rng.choice([12, 12, 12, 10])
    denom = rng.choice([23, 23, 23, el + 5, 32])
    one = 1 << denom
    polynomial_only = seed % 5 == 0
    extreme = rng.random() < 0.2   # coefficients anywhere inside clause 5.3.3's ranges
    def coefficient(scale, mmr=False):
        if extreme:
            bound = (65536 if mmr else 64) * one
            return rng.choice([-bound, bound - 1, rng.randint(-bound, bound - 1)])
        return int(rng.uniform(-scale, scale) * one)
    p = {'denom': denom, 'bl': bl, 'el': el, 'hdr': hdr, 'map': [], 'nlq': []}
    top = (1 << bl) - 1
    for c in range(3):
        n = rng.randint(2, 9)
        inner = sorted(rng.sample(range(1, top), n - 2))
        lo = rng.choice([0, 0, rng.randint(0, 40)])
        hi = rng.choice([top, top, rng.randint(top - 40, top)])
        pivots = sorted([lo] + [min(max(v, lo), hi) for v in inner] + [hi])
        pieces = []
        for _ in range(n - 1):
            if c > 0 and not polynomial_only and rng.random() < 0.5:
                order = rng.randint(1, 3)
                # The constant carries the level; small cross terms keep most
                # samples inside 0..0xFFFF, so clipping does not hide them.
                constant = int(rng.uniform(0.1, 0.9) * one) if not extreme else coefficient(1, True)
                coef = [constant] + [coefficient(0.15, True) for _ in range(7 * order)]
                # Coefficients past the order mean nothing, so half the vectors
                # fill them: a composer that adds one must differ.
                tail = [int(unused.uniform(-0.15, 0.15) * one) if seed % 2 else 0 for _ in range(22 - len(coef))]
                pieces.append({'idc': 1, 'order': order, 'coef': coef + tail})
            else:
                order = rng.randint(1, 2)
                coef = [coefficient(0.3), int(rng.uniform(0.5, 1.5) * one) if not extreme else coefficient(1)]
                if order == 2:
                    coef.append(coefficient(0.5))
                pieces.append({'idc': 0, 'order': order, 'coef': coef})
        p['map'].append({'pivots': pivots, 'pieces': pieces})
    # One coefficient one step past its clause 5.3.3 bound: both must refuse.
    p['out_of_spec'] = rng.random() < 0.08
    if p['out_of_spec']:
        piece = rng.choice([q for m in p['map'] for q in m['pieces']])
        piece['coef'][0] = (65536 if piece['idc'] else 64) * one
    for c in range(3):
        eltop = (1 << el) - 1
        up = 11 - el
        bind = rng.random() < 0.4
        p['nlq'].append({'offset': rng.choice([1 << (el - 1), rng.randint(0, eltop)]),
                         'slope': rng.randint(0, (1 << denom) - 1) if denom < 51 else rng.randint(0, 1 << 40),
                         'threshold': rng.randint(0, (1 << max(denom - 2, 1)) - 1),
                         'max': rng.randint(1, 1 << (denom - 8)) if bind else (1 << (denom + 1)) - 1})
        assert p['nlq'][-1]['threshold'] < 1 << (63 - up)
    scale = rng.choice([1, 2])
    w, h = rng.choice([(64, 64), (96, 64), (128, 72), (36, 20), (40, 8)])
    if scale == 2:
        w, h = 4 * (w // 4), 4 * (h // 4)
    ew, eh = w // scale, h // scale
    def picture(width, height, depth, centre=None, spread=None):
        top_code = (1 << depth) - 1
        planes = []
        for c in range(3):
            pw, ph = (width, height) if c == 0 else (width // 2, height // 2)
            if centre is None:
                plane = [rng.randint(0, top_code) for _ in range(pw * ph)]
            else:
                plane = [min(max(centre[c] + rng.randint(-spread, spread), 0), top_code) for _ in range(pw * ph)]
            planes += plane
        return array.array('H', planes)
    blp = picture(w, h, bl)
    centres = [n['offset'] for n in p['nlq']]
    elp = picture(ew, eh, el, centres if rng.random() < 0.7 else None, rng.choice([2, 20, 300]))
    return p, (w, h, ew, eh), blp, elp


def read_codes(path):
    if np is not None:
        return np.fromfile(path, dtype='<u2').astype(np.int64)
    codes = array.array('H')
    codes.frombytes(path.read_bytes())
    if sys.byteorder != 'little':
        codes.byteswap()
    return codes


def compare(a, b, top):
    if np is not None:
        d = np.abs(a - b)
        return {'samples': int(b.size), 'max_code_diff': int(d.max()), 'differing': int((d > 0).sum()),
                'distinct_codes': int(np.unique(b).size), 'clipped_fraction': float(((b == 0) | (b == top)).mean())}
    d = [abs(x - y) for x, y in zip(a, b)]
    return {'samples': len(b), 'max_code_diff': max(d), 'differing': sum(1 for x in d if x),
            'distinct_codes': len(set(b)), 'clipped_fraction': sum(1 for x in b if x in (0, top)) / len(b)}


def capture_rows(path, kind=None):
    rows = {}
    for line in path.read_text().splitlines():
        row = json.loads(line)
        if kind is not None and row.get('kind') != kind:
            continue
        frame = row['frame']
        if type(frame) is not int or frame < 0 or frame in rows:
            raise ValueError('invalid or duplicate capture frame index')
        rows[frame] = row
    return rows


def verified_bytes(path, offset, size, digest):
    if type(offset) is not int or offset < 0:
        raise ValueError(f'invalid {path.name} offset')
    with path.open('rb') as stream:
        stream.seek(offset)
        data = stream.read(size)
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f'{path.name} does not match the selected frame digest')
    return data


def capture_inputs(capture, pair, meta, time_base, work):
    """Snapshot the same verified BL/EL picture for both composer processes."""
    if (type(meta['pts_ticks']) is not int or Fraction(pair['pts']) != meta['pts_ticks'] * time_base
            or Fraction(pair['duration']) <= 0
            or pair['rpu_sha256'] != meta['rpu_sha256']):
        raise ValueError('metadata does not identify the selected capture frame')
    rpu_size = pair['rpu_size']
    if type(rpu_size) is not int or not 2 < rpu_size <= 4098:
        raise ValueError('invalid captured RPU size')
    verified_bytes(capture / 'rpus.bin', pair['rpu_offset'], rpu_size, pair['rpu_sha256'])
    geometry = []
    for layer in ('bl', 'el'):
        width, height = pair[f'{layer}_width'], pair[f'{layer}_height']
        if (type(width) is not int or type(height) is not int
                or not 0 < width <= 4096 or not 0 < height <= 2160 or width % 2 or height % 2):
            raise ValueError(f'invalid {layer} capture geometry')
        geometry.extend((width, height))
        name = f'{layer}.yuv'
        data = verified_bytes(capture / name, pair[f'{layer}_offset'], width * height * 3,
                              pair[f'{layer}_sha256'])
        (work / name).write_bytes(data)
    return geometry


def run(args, name, params, bl_path, el_path, geometry, expect_refusal=False, interleaved=False):
    w, h, ew, eh = geometry
    pfile = args.work / 'frame.params'
    pfile.write_text(params)
    stage_out, ref_out = args.work / 'stage.raw', args.work / 'reference.raw'
    for path in (stage_out, ref_out):
        path.unlink(missing_ok=True)
    common = [str(pfile), str(bl_path), str(el_path), '0', str(w), str(h), str(ew), str(eh)]
    ref = subprocess.run([str(args.oracle), *common, str(ref_out)], capture_output=True, text=True, timeout=900)
    # Interleaved Cb and Cr use one texture per layer, as in a mapped P010 surface.
    stage = subprocess.run([str(args.control), *common, str(stage_out)] + (['interleaved'] if interleaved else []),
                           capture_output=True, text=True, timeout=900)
    if ref.returncode or stage.returncode or expect_refusal:
        both = (expect_refusal and ref.returncode == stage.returncode == 2
                and 'coefficient outside clause 5.3.3' in stage.stderr
                and any(reason in ref.stderr for reason in ('poly_coef_int outside', 'mmr_constant_int outside')))
        return {'case': name, 'expected_refusal': expect_refusal, 'status': 'both refused' if both else 'FAIL',
                'reference': ref.stderr.strip() or f'exit {ref.returncode}',
                'stage': stage.stderr.strip() or f'exit {stage.returncode}'}

    n = w * h
    top = (1 << int(params.split()[4])) - 1
    for output in (stage_out, ref_out):
        if not output.is_file() or output.stat().st_size != n * 3:
            return {'case': name, 'status': 'FAIL', 'error': f'{output.name} has an invalid frame size'}
    a, b = read_codes(stage_out), read_codes(ref_out)
    if int(max(a) if np is None else a.max()) > top or int(max(b) if np is None else b.max()) > top:
        return {'case': name, 'status': 'FAIL', 'error': 'output sample exceeds the declared bit depth'}

    row = {'case': name, 'width': w, 'height': h, 'el_width': ew, 'el_height': eh,
           'interleaved_chroma': interleaved, 'planes': {}}
    for plane, (lo, hi) in {'Y': (0, n), 'Cb': (n, n * 5 // 4), 'Cr': (n * 5 // 4, n * 3 // 2)}.items():
        # A match on a picture clipped flat would prove little.
        row['planes'][plane] = compare(a[lo:hi], b[lo:hi], top)
    worst = max(v['max_code_diff'] for v in row['planes'].values())
    row['status'] = 'match' if worst == 0 else 'within tolerance' if worst <= ACCEPT_CODES else 'FAIL'
    return row


def compare_cases(args, captures):
    rows = []
    for seed in range(args.synthetic):
        p, geometry, blp, elp = synthetic_case(seed)
        bl_path, el_path = args.work / 'bl.yuv', args.work / 'el.yuv'
        for picture, path in ((blp, bl_path), (elp, el_path)):
            if sys.byteorder != 'little':
                picture.byteswap()
            path.write_bytes(picture.tobytes())
        row = run(args, f'synthetic-{seed:03d}', frc1(p), bl_path, el_path, geometry, p['out_of_spec'],
                  interleaved=seed % 2 == 1)
        rows.append({**row, 'kind': 'synthetic', 'seed': seed})

    if captures:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'diagnostics' / 'fel_quality'))
        from fel_reference_params import params_text
    for capture, frames in captures:
        pairs = capture_rows(capture / 'events.jsonl', 'accepted_source_pair')
        metas = capture_rows(capture / 'metadata.jsonl')
        summary = json.loads((capture / 'summary.json').read_text())
        time_base = Fraction(summary['time_base'])
        if summary['capture_complete'] is not True or time_base <= 0 or len(pairs) != summary['selected_frames']:
            raise ValueError('incomplete source capture')
        for frame in frames:
            pair, meta = pairs[frame], metas[frame]
            geometry = capture_inputs(capture, pair, meta, time_base, args.work)
            params = params_text(meta)
            label = f'{capture.parent.name}-{capture.name}'
            row = run(args, f'{label}-{frame:03d}', params, args.work / 'bl.yuv', args.work / 'el.yuv', geometry,
                      interleaved=frame % 2 == 1)
            rows.append({**row, 'kind': 'capture', 'frame': frame, 'pts': pair['pts'],
                         'bl_sha256': pair['bl_sha256'], 'el_sha256': pair['el_sha256'],
                         'rpu_sha256': pair['rpu_sha256'], 'params_sha256': hashlib.sha256(params.encode()).hexdigest()})
    return rows


def share_report(result):
    # Build this separately. Local case labels and subprocess messages can
    # contain paths, titles, credentials or source fingerprints.
    counts = {}
    for kind in ('synthetic', 'capture'):
        rows = [row for row in result['cases'] if row['kind'] == kind]
        counts[kind] = {status: sum(row['status'] == status for row in rows)
                        for status in ('match', 'within tolerance', 'both refused', 'FAIL')}
    return {'schema': 'plurx-fel-compose-parity-share-v1', 'scope': 'offline_composer_parity',
            'method': 'ccm001-integer-v1', 'acceptance_codes': ACCEPT_CODES,
            'verdict': result['verdict'], 'cases_by_kind_and_status': counts}


def binary_sha(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        while block := stream.read(1024 * 1024):
            digest.update(block)
    return digest.hexdigest()


def write_receipt(path, receipt):
    def private_file(path, flags):
        return os.open(path, flags, 0o600)

    with open(path, 'x', opener=private_file) as stream:
        stream.write(json.dumps(receipt, indent=1) + '\n')


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--control', required=True, type=Path)
    ap.add_argument('--oracle', required=True, type=Path)
    ap.add_argument('--work', required=True, type=Path)
    ap.add_argument('--synthetic', type=int, default=0, help='number of seeded synthetic cases')
    ap.add_argument('--capture', type=Path, action='append', default=[])
    ap.add_argument('--frames', type=int, nargs='+', action='append', default=[])
    ap.add_argument('--out', required=True, type=Path, help='new private receipt path')
    ap.add_argument('--share-report', type=Path, help='explicitly write a new redacted report locally')
    args = ap.parse_args()
    if len(args.frames) != len(args.capture):
        ap.error('give --frames once after each --capture')
    if args.synthetic < 0 or any(min(frames) < 0 for frames in args.frames):
        ap.error('case counts and frame indexes must be non-negative')
    if not args.synthetic and not args.capture:
        ap.error('select at least one synthetic or captured frame')
    if args.out.exists() or (args.share_report and
                             (args.share_report.exists() or args.share_report.resolve() == args.out.resolve())):
        ap.error('use new, distinct paths for the private receipt and the redacted report')

    try:
        captures = {}
        for path, frames in zip(args.capture, args.frames):
            capture = path.resolve(strict=True)
            selected = captures.setdefault(capture, [])
            for frame in frames:
                if frame in selected:
                    raise ValueError('capture frame selected more than once')
                selected.append(frame)
        args.control = args.control.resolve(strict=True)
        args.oracle = args.oracle.resolve(strict=True)
        binaries = {key: binary_sha(getattr(args, key)) for key in ('control', 'oracle')}
        if binaries['control'] == binaries['oracle']:
            raise ValueError('control and reference must be different executables')
        work = args.work
        work.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='fel-parity-', dir=work) as private:
            args.work = Path(private)
            rows = compare_cases(args, captures.items())
        if any(binary_sha(getattr(args, key)) != digest for key, digest in binaries.items()):
            raise ValueError('a composer executable changed during comparison')
        failed = [r['case'] for r in rows if r['status'] not in ('match', 'within tolerance', 'both refused')]
        result = {'schema': 'plurx-fel-compose-parity-v1', 'method': 'ccm001-integer-v1',
                  'scope': 'offline_composer_parity', 'executables_sha256': binaries,
                  'acceptance_codes': ACCEPT_CODES, 'plan_acceptance_codes': PLAN_ACCEPT_CODES,
                  'cases': rows, 'failed': failed, 'verdict': 'fail' if failed else 'pass'}
        write_receipt(args.out, result)
        if args.share_report:
            write_receipt(args.share_report, share_report(result))
    except (OSError, KeyError, TypeError, ValueError, ZeroDivisionError, AssertionError,
            subprocess.SubprocessError) as error:
        ap.exit(2, f'FEL comparison: {error}\n')
    print(json.dumps({'verdict': result['verdict'], 'cases': len(rows), 'failed': len(failed)}))
    return 1 if failed else 0


if __name__ == '__main__':
    raise SystemExit(main())

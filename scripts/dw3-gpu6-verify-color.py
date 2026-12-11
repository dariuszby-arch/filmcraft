#!/usr/bin/env python3
"""Validate the actual opt-in filter against analytical SDR BT.709 code values.

All colour patches are generated here from numerical constants, with no external
assets. This checks conversion correctness, not physical GPU speed or NVENC.
Run with a working Vulkan ICD and a FFmpeg executable supporting libplacebo.
"""
import argparse
import array
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--ffmpeg', required=True)
parser.add_argument('--device', default='NVIDIA', help='Vulkan device substring')
args = parser.parse_args()
source = Path(__file__).resolve().parents[1] / 'crates/export/src/external_hevc/vulkan.rs'
filter_graph = re.search(r'const FILTER: &str = "([^"]+)";', source.read_text()).group(1)
patches = [(0, 0, 0), (1, 1, 1), (.5, .5, .5), (1, 0, 0),
           (0, 1, 0), (0, 0, 1), (1, 1, 0), (0, 1, 1),
           (1, 0, 1), (.4, .4, .4), (.4005, .4005, .4005), (.18, .18, .18),
           (.7, .3, .2), (.1, .6, .9), (.8, .75, .7), (.02, .02, .02)]
quantized = [tuple(round(c * 65535) for c in rgb) for rgb in patches]
width = height = 128
raw = array.array('H')
for y in range(height):
    for x in range(width):
        raw.extend(quantized[(y // 32) * 4 + x // 32])
if sys.byteorder != 'little':
    raw.byteswap()
with tempfile.TemporaryDirectory(prefix='filmcraft-color-') as tmp:
    inp, out = Path(tmp) / 'patches.rgb48', Path(tmp) / 'result.p010'
    inp.write_bytes(raw.tobytes())
    subprocess.run([args.ffmpeg, '-hide_banner', '-nostdin', '-loglevel', 'error', '-y',
                    '-init_hw_device', f'vulkan=fc_vk:{args.device}', '-filter_hw_device', 'fc_vk',
                    '-f', 'rawvideo', '-pix_fmt', 'rgb48le', '-s', f'{width}x{height}', '-r', '25',
                    '-i', str(inp), '-vf', filter_graph, '-frames:v', '1',
                    '-c:v', 'rawvideo', '-pix_fmt', 'p010le', '-f', 'rawvideo', str(out)],
                   check=True, timeout=30)
    converted = array.array('H'); converted.frombytes(out.read_bytes())
if sys.byteorder != 'little':
    converted.byteswap()
assert len(converted) == width * height * 3 // 2, 'wrong output frame size'
assert all(c % 64 == 0 for c in converted), 'not P010 storage'
results = []
for i, rgb in enumerate(quantized):
    x, y = (i % 4) * 32 + 16, (i // 4) * 32 + 16
    uv = width * height + (y // 2) * width + (x // 2) * 2
    actual = [converted[y * width + x] >> 6, converted[uv] >> 6, converted[uv + 1] >> 6]
    r, g, b = [v / 65535 for v in rgb]
    luma = .2126 * r + .7152 * g + .0722 * b
    expected = [64 + 876 * luma, 512 + 896 * (b - luma) / (2 * (1 - .0722)),
                512 + 896 * (r - luma) / (2 * (1 - .2126))]
    error = max(abs(a - e) for a, e in zip(actual, expected))
    results.append({'rgb16': rgb, 'actual_y_cb_cr': actual, 'max_code_error': round(error, 4)})
    assert error <= 2, (i, actual, expected)
assert results[9]['actual_y_cb_cr'][0] != results[10]['actual_y_cb_cr'][0], 'nearby 10-bit greys collapsed'
print(json.dumps({'device_request': args.device, 'physical_gpu_speed_test': False,
                  'filter': filter_graph, 'patches': results, 'checks': 'BT.709 limited-range; P010 alignment; nearby 10-bit greys'}, indent=2))

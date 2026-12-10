#!/usr/bin/env python3
"""CPU conversion benchmark on generated media; no GPU or camera file required."""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--ffmpeg', action='append', required=True, help='Repeat for each executable')
p.add_argument('--frames', type=int, default=32)
p.add_argument('--threads', type=int, default=4)
p.add_argument('--runs', type=int, default=3)
p.add_argument('--output', type=Path, required=True)
a = p.parse_args()
if min(a.frames, a.threads, a.runs) < 1:
    p.error('frames, threads and runs must be positive')
binaries = [str(Path(x).resolve()) for x in a.ffmpeg]
results = {'width': 3840, 'height': 2160, 'frames': a.frames, 'filter_threads': a.threads,
           'description': 'CPU RGB48 full-range to P010 limited BT709; includes raw file IO', 'runs': []}
with tempfile.TemporaryDirectory(prefix='filmcraft-main10-bench-') as tmp:
    frame = str(Path(tmp) / 'generated-rgb48.raw')
    subprocess.run([binaries[0], '-v', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=3840x2160:rate=25',
                    '-frames:v', '1', '-pix_fmt', 'rgb48le', '-c:v', 'rawvideo', '-threads', '1',
                    '-f', 'rawvideo', '-y', frame], check=True, timeout=60)
    versions = {b: subprocess.check_output([b, '-version'], text=True).splitlines()[0] for b in binaries}
    # Alternate executables each round to reduce order/thermal bias. Times are observations,
    # never test assertions; compare only on an otherwise idle machine.
    for run in range(a.runs):
        for binary in binaries if run % 2 == 0 else list(reversed(binaries)):
            cmd = [binary, '-hide_banner', '-benchmark', '-filter_threads', str(a.threads),
                   '-stream_loop', '-1', '-f', 'rawvideo', '-pixel_format', 'rgb48le',
                   '-video_size', '3840x2160', '-framerate', '25', '-i', frame,
                   '-frames:v', str(a.frames), '-vf',
                   'scale=in_range=pc:out_range=tv:out_color_matrix=bt709:flags=lanczos,format=p010le',
                   '-c:v', 'rawvideo', '-threads', '1', '-f', 'rawvideo', '-y', os.devnull]
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=180, check=True)
            time_match = re.search(r'bench:.*rtime=([\d.]+)s', out.stderr)
            frames = re.findall(r'frame=\s*(\d+)', out.stderr)
            if not time_match or not frames or int(frames[-1]) != a.frames:
                raise RuntimeError('Incomplete benchmark: ' + out.stderr[-2000:])
            record = {'version': versions[binary], 'run': run,
                      'wall_seconds': float(time_match[1]), 'command': cmd}
            results['runs'].append(record)
            print(json.dumps({k: v for k, v in record.items() if k != 'command'}), flush=True)
results['medians'] = {v: statistics.median(r['wall_seconds'] for r in results['runs'] if r['version'] == v)
                      for v in versions.values()}
a.output.write_text(json.dumps(results, indent=2) + '\n')
print(json.dumps(results['medians'], indent=2))

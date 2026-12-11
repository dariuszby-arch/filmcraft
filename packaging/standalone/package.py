#!/usr/bin/env python3
"""Package prebuilt GPU6 executables with a pinned external FFmpeg executable.

This downstream distributor was explicitly requested by the FilmCraft DW owner.
FFmpeg executes as a separate process; its source is neither read nor linked.
No external binary, image or third-party source is committed to this repository.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import zipfile

HERE = Path(__file__).resolve().parent
LOCK = json.loads((HERE / 'ffmpeg-lock.json').read_text())

def sha(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()

def link(src, dest):
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.exists(): dest.unlink()
    try: os.link(src, dest)
    except OSError: shutil.copy2(src, dest)

def notice(platform):
    return (f"FilmCraft DW GPU6 ONEFILE\nFFmpeg {LOCK['version']} ({platform})\n"
            "FFmpeg remains an unmodified separate executable, under GNU GPLv3 or later.\n"
            "Copyright belongs to the FFmpeg authors and the included library authors.\n"
            "This binary build is from FFmpeg-Builds. Its original licence is included.\n"
            f"Original binary release: {LOCK['release']}\n"
            f"FFmpeg source at the corresponding revision: {LOCK['source']}\n"
            f"Build scripts and dependency source locations: {LOCK['build_recipes']}\n"
            "The editor and standalone launcher source is available at:\n"
            "https://github.com/dariuszby-arch/filmcraft/tree/packaging/dw3-gpu6-standalone\n")

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('platform', choices=['linux', 'windows'])
    p.add_argument('--work', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--appdir', type=Path)
    p.add_argument('--appimage-runtime', type=Path)
    p.add_argument('--ffmpeg', type=Path)
    p.add_argument('--ffmpeg-license', type=Path)
    p.add_argument('--mksquashfs', type=Path)
    p.add_argument('--editor-dir', type=Path)
    p.add_argument('--ffmpeg-archive', type=Path)
    p.add_argument('--gcab', type=Path)
    p.add_argument('--sha2-license', type=Path)
    a = p.parse_args(); a.work.mkdir(parents=True, exist_ok=True); a.out.parent.mkdir(parents=True, exist_ok=True)
    if a.platform == 'linux':
        if sha(a.ffmpeg) != LOCK['linux']['ffmpeg_sha256']: raise ValueError('Linux FFmpeg digest mismatch')
        stage = a.work / 'FilmCraft.AppDir'
        if stage.exists(): shutil.rmtree(stage)
        shutil.copytree(a.appdir, stage, symlinks=True, copy_function=os.link)
        link(a.ffmpeg, stage / 'usr/bin/ffmpeg')
        (stage / 'AppRun').unlink(missing_ok=True)
        shutil.copy2(HERE / 'AppRun', stage / 'AppRun'); (stage / 'AppRun').chmod(0o755)
        shutil.copy2(a.ffmpeg_license, stage / 'FFmpeg_LICENSE_GPLv3.txt')
        (stage / 'FFmpeg_ORIGIN.txt').write_text(notice('linux64'))
        (stage / 'INSTRUKCJA_PL.md').unlink(missing_ok=True)
        (stage / 'INSTRUKCJA_PL.md').write_text(
            'FilmCraft DW GPU6 ONEFILE — MX Linux\n\n'
            'Uruchom bezpośrednio ten AppImage. FFmpeg 8.1 znajduje się wewnątrz.\n'
            'Dla eksportu GPU: HEVC Main10, NVIDIA NVENC, GPU Rendering zaznaczone,\n'
            'Color conversion = GPU (experimental), Conversion GPU = NVIDIA/Auto.\n'
            'Testy fizycznej GTX 1050 odnoszą się do GPU6; nowy pakiet wymaga ponownego testu.\n')
        payload = a.work / 'payload.squashfs'
        subprocess.run([str(a.mksquashfs), str(stage), str(payload), '-noappend', '-comp', 'gzip', '-processors', '2', '-all-root'], check=True)
        offset = int(subprocess.check_output([str(a.appimage_runtime), '--appimage-offset']))
        with a.out.open('wb') as out, a.appimage_runtime.open('rb') as runtime:
            out.write(runtime.read(offset))
            with payload.open('rb') as src: shutil.copyfileobj(src, out)
        a.out.chmod(0o755)
        payload.unlink()
    else:
        if sha(a.ffmpeg_archive) != LOCK['windows']['archive_sha256']: raise ValueError('Windows FFmpeg archive digest mismatch')
        stage = a.work / 'runtime'; stage.mkdir(exist_ok=True)
        with zipfile.ZipFile(a.ffmpeg_archive) as z:
            # Only original executables and licence text are read; never third-party source.
            for name, suffix in [('ffmpeg.exe', '/bin/ffmpeg.exe'), ('FFmpeg_LICENSE_GPLv3.txt', '/LICENSE.txt')]:
                entry = next(i for i in z.infolist() if i.filename.endswith(suffix))
                with z.open(entry) as src, (stage/name).open('wb') as out: shutil.copyfileobj(src, out)
        for name in ['filmcraft.exe', 'filmcraft-cli.exe', 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'ATTRIBUTION.md', 'ICON_LICENSE.txt']:
            link(a.editor_dir / name, stage / name)
        if not a.sha2_license: raise ValueError('Provide the sha2 0.10.9 MIT licence for the launcher')
        shutil.copy2(a.sha2_license, stage/'Launcher_SHA2_LICENSE-MIT.txt')
        # No portable.txt in the immutable runtime cache: editor preferences remain in AppData.
        (stage/'FFmpeg_ORIGIN.txt').write_text(notice('win64'))
        (stage/'INSTRUKCJA_PL.txt').write_text(
            'FilmCraft DW GPU6 ONEFILE — Windows\n\n'
            'Uruchom bezpośrednio pobrany EXE. Nie rozpakowuj go ręcznie.\n'
            'FFmpeg 8.1 jest dołączony, bez dodatkowego pobierania i BAT.\n'
            'Składniki przygotowują się automatycznie w LocalAppData/FilmCraftDW/runtime.\n'
            'Dane edytora pozostają w zwykłym katalogu AppData/FilmCraft.\n'
            'Kompilacja krzyżowa: test natywny Windows i GPU wymaga sprawdzenia na komputerze Windows.\n')
        files = sorted(x for x in stage.iterdir() if x.is_file())
        subprocess.run([str(a.gcab), '-czn', str(a.out), *[x.name for x in files]], cwd=stage, check=True)
        manifest = a.work / 'manifest.rs'
        lines = [f'pub const TAG: &str = "GPU6-{sha(a.out)[:20]}";', 'pub const FILES: &[FileSpec] = &[']
        entries = []
        for f in files:
            digest = sha(f); entries.append({'name':f.name,'bytes':f.stat().st_size,'sha256':digest})
            lines.append(f'FileSpec {{ name: {json.dumps(f.name)}, bytes: {f.stat().st_size}, sha256: "{digest}" }},')
        lines.append('];'); manifest.write_text('\n'.join(lines)+'\n')
        (a.work/'runtime-manifest.json').write_text(json.dumps(entries, indent=2))
    print(a.out)

if __name__ == '__main__': main()

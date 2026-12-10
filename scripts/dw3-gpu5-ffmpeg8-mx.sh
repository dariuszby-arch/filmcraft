#!/usr/bin/env bash
# Private, pinned FFmpeg for MX 23. No system package or driver changes.
set -euo pipefail
cache="${XDG_CACHE_HOME:-$HOME/.cache}/filmcraft-dw/ffmpeg8-22b33bc196"
archive_sha='29e752328512a07c005c119a08569aec1698e4250479730aad0e06da7a5cc3d9'
bin_sha='581d63a9c1b53b34760cf1ca43c31d95884d5a62877f26ad1865c6028e64dca7'
probe_sha='e874c1269dbb61f4a488360cd2e12b8fd184274efcaf219e3c983ac5edcc12c4'
url='https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-10-15-30/ffmpeg-n8.1.4-18-g22b33bc196-linux64-gpl-8.1.tar.xz'
top='ffmpeg-n8.1.4-18-g22b33bc196-linux64-gpl-8.1'
valid_file() { [[ -f "$2" ]] && printf '%s  %s\n' "$1" "$2" | sha256sum --check --status; }
prepare() {
    mkdir -p -- "$cache/bin"
    if ! valid_file "$bin_sha" "$cache/bin/ffmpeg" || ! valid_file "$probe_sha" "$cache/bin/ffprobe"; then
        local work
        work=$(mktemp -d "$cache/download.XXXXXX")
        trap 'rm -rf -- "$work"' RETURN
        echo 'Pobieranie prywatnego FFmpeg 8.1 (okolo 62 MB)...'
        curl -fL --retry 2 --connect-timeout 20 --max-time 300 "$url" -o "$work/package.tar.xz"
        valid_file "$archive_sha" "$work/package.tar.xz" || { echo 'Blad sumy SHA256 archiwum.' >&2; return 1; }
        tar -xOf "$work/package.tar.xz" "$top/bin/ffmpeg" > "$work/ffmpeg"
        tar -xOf "$work/package.tar.xz" "$top/bin/ffprobe" > "$work/ffprobe"
        tar -xOf "$work/package.tar.xz" "$top/LICENSE.txt" > "$work/LICENSE.txt"
        valid_file "$bin_sha" "$work/ffmpeg" && valid_file "$probe_sha" "$work/ffprobe" || { echo 'Blad sumy SHA256 programu.' >&2; return 1; }
        chmod 755 "$work/ffmpeg" "$work/ffprobe"
        mv -f -- "$work/ffmpeg" "$cache/bin/ffmpeg"
        mv -f -- "$work/ffprobe" "$cache/bin/ffprobe"
        mv -f -- "$work/LICENSE.txt" "$cache/LICENSE.txt"
        printf '%s\n' "$url" > "$cache/ORIGIN.txt"
        rm -rf -- "$work"
        trap - RETURN
    fi
    "$cache/bin/ffmpeg" -version | sed -n '1p'
}
mode="${1:---launch}"
case "$mode" in
    --prepare) prepare ;;
    --path) prepare; printf '%s\n' "$cache/bin/ffmpeg" ;;
    --launch|--launch-debug)
        here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
        app="${2:-$here/FilmCraft_DW3_GPU5_MX23_NVIDIA_Intel_x86_64_TEST.AppImage}"
        [[ -f "$app" ]] || { echo "Nie znaleziono AppImage: $app" >&2; exit 2; }
        prepare
        export FILMCRAFT_FFMPEG="$cache/bin/ffmpeg"
        export RUST_LOG='warn,filmcraft*=info'
        [[ "$mode" != '--launch-debug' ]] || export RUST_LOG='warn,filmcraft*=debug'
        chmod u+x -- "$app"
        exec "$app"
        ;;
    --test-new)
        clip="${2:-}"
        [[ -f "$clip" ]] || { echo 'Podaj plik: bash START_FilmCraft_GPU5_FFmpeg8_MX.sh --test-new /sciezka/film.mp4' >&2; exit 2; }
        prepare
        log="$PWD/FilmCraft_GPU5_FFmpeg8_test.log"
        {
            "$cache/bin/ffmpeg" -version | sed -n '1p'
            "$cache/bin/ffprobe" -v error -select_streams v:0 -show_entries stream=codec_name,width,height,pix_fmt,avg_frame_rate,color_space,color_transfer,color_primaries:format=duration -of default=noprint_wrappers=1 "$clip"
            common=(-hide_banner -benchmark -hwaccel cuda -hwaccel_output_format cuda -i "$clip" -t 25 -map 0:v:0 -an -sn -dn)
            encode=(-c:v hevc_nvenc -preset p4 -surfaces 8 -rc-lookahead 0 -bf 0 -b:v 20M -f null -)
            echo 'TEST A: NVDEC -> NVENC'
            "$cache/bin/ffmpeg" "${common[@]}" "${encode[@]}"
            echo 'TEST B: NVDEC -> RAM -> RGB48 -> P010 -> NVENC'
            "$cache/bin/ffmpeg" "${common[@]}" -vf 'hwdownload,format=p010le,format=rgb48le,scale=in_range=pc:out_range=tv:out_color_matrix=bt709:flags=lanczos,format=p010le' "${encode[@]}"
        } 2>&1 | tee "$log"
        echo "Zapisano: $log"
        ;;
    *) echo 'Opcje: --prepare | --path | --launch [AppImage] | --launch-debug [AppImage] | --test-new plik.mp4' >&2; exit 2 ;;
esac

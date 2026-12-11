# FilmCraft DW GPU6 — one-file distribution

This downstream packaging preserves the GPU6 editor/CLI binaries at commit
`6edab1e5563b6d9ef13c08bb20048ef41dd8d08b`. It changes distribution and launch,
not the renderer, colour filter, export options or memory limits.

- MX: one AppImage containing the pinned FFmpeg executable. Its internal AppRun
  selects that executable and prepends its own bin directory to PATH, overriding
  an old FILMCRAFT_FFMPEG value. No external start script or download is required.
- Windows: one GUI EXE containing the editor, CLI, FFmpeg and notices in a CAB.
  Windows' expand tool prepares a versioned per-user runtime cache automatically.
  SHA256 verifies each payload file before reuse. An OS file lock serializes first
  launches and is released on process exit; incomplete extraction is not published.
  Cache repair preserves the editor's normal AppData preferences. An existing
  portable.txt beside the outer EXE selects that folder's data directory as before.
  `--cli` forwards subsequent arguments to the included CLI; native GUI arguments
  are forwarded unchanged, with the caller's working directory preserved.

FFmpeg executes as an unchanged separate process. It is not linked into the
editor or launcher. The owner explicitly requested this downstream bundle;
the upstream Craft release policy is not changed. Exact binary checksums,
original release, licence and source/build locations are in ffmpeg-lock.json;
the original licence and origin notice accompany the packaged runtime.
No external binary or third-party source is committed here.

## Build

Use `package.py --help`. Inputs are a prebuilt GPU6 AppDir or Windows directory
with stripped executables, and the pinned FFmpeg binary/archive from the original
release. Packaging checks the FFmpeg hashes before including bytes. The base
AppImage supplies its runtime header; mksquashfs uses gzip for that runtime.

For Windows, `package.py windows` creates runtime.cab, manifest.rs and a JSON
manifest. Build this independent Rust utility with:

```sh
FILMCRAFT_RUNTIME_CAB=/absolute/runtime.cab \
FILMCRAFT_RUNTIME_MANIFEST=/absolute/manifest.rs \
cargo build --release --manifest-path packaging/standalone/Cargo.toml \
  --target x86_64-pc-windows-gnu
```

The standalone crate has its own Cargo.lock; no editor rebuild is needed.
Without a payload, a normal development build reports that it cannot launch.

## Checks

`cargo test --manifest-path packaging/standalone/Cargo.toml` covers reuse,
same-size corruption, failed extraction, path escape rejection and concurrent
first launches, with spaces in the runtime path. Clippy runs on the host and
Windows target. Test the final AppImage with an invalid explicit override and a
failing system-FFmpeg sentinel, then check its log selects the internal executable.
Validate the final EXE's machine/subsystem, embedded CAB and every extracted
payload hash with an independent CAB reader. Cross-compilation and host tests do
not replace native Windows cold/warm-launch or physical QSV/NVENC tests.

Public specifications used for the launcher:
https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/expand
https://doc.rust-lang.org/std/fs/struct.File.html#method.lock

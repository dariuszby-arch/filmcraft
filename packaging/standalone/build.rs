use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=FILMCRAFT_RUNTIME_CAB");
    println!("cargo:rerun-if-env-changed=FILMCRAFT_RUNTIME_MANIFEST");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR missing")?);
    if let (Some(cab), Some(manifest)) = (env::var_os("FILMCRAFT_RUNTIME_CAB"), env::var_os("FILMCRAFT_RUNTIME_MANIFEST")) {
        println!("cargo:rerun-if-changed={}", PathBuf::from(&cab).display());
        println!("cargo:rerun-if-changed={}", PathBuf::from(&manifest).display());
        // Binaries remain unmodified separate executables. No FFmpeg source is read or linked.
        println!("cargo:rustc-env=FILMCRAFT_EMBEDDED_CAB={}", fs::canonicalize(cab)?.display());
        fs::copy(manifest, out.join("manifest.rs"))?;
    } else {
        fs::write(out.join("runtime.cab"), [])?;
        println!("cargo:rustc-env=FILMCRAFT_EMBEDDED_CAB={}", out.join("runtime.cab").display());
        fs::write(out.join("manifest.rs"), "pub const TAG: &str = \"unpackaged\"; pub const FILES: &[FileSpec] = &[];")?;
    }
    Ok(())
}

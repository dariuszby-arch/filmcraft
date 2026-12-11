//! One-file packaging support for the downstream FilmCraft DW distribution.
//! Uses Windows' documented expand command for CAB extraction; no archive parser
//! or FFmpeg code is linked. Extraction is verified before publishing the cache.
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

pub struct FileSpec {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}
include!(concat!(env!("OUT_DIR"), "/manifest.rs"));

fn safe_file(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none() && !name.contains(['\\', ':'])
}

pub fn verify(folder: &Path, files: &[FileSpec]) -> bool {
    !files.is_empty()
        && files.iter().all(|spec| {
            if !safe_file(spec.name) {
                return false;
            }
            let path = folder.join(spec.name);
            let Ok(meta) = path.symlink_metadata() else {
                return false;
            };
            if !meta.file_type().is_file() || meta.len() != spec.bytes {
                return false;
            }
            let Ok(mut file) = File::open(path) else {
                return false;
            };
            let mut hash = Sha256::new();
            let mut buffer = [0; 65536];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => hash.update(&buffer[..n]),
                    Err(_) => return false,
                }
            }
            format!("{:x}", hash.finalize()) == spec.sha256
        })
}

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Valid cache entries are immutable. First launches share an operating-system file
/// lock, released even after a crash, and publish only a verified directory.
pub fn ensure_runtime(root: &Path, tag: &str, files: &[FileSpec], extract: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<PathBuf> {
    if tag.is_empty()
        || !tag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        || files.is_empty()
        || files.iter().any(|f| !safe_file(f.name))
    {
        return Err(io::Error::other("Invalid standalone runtime manifest"));
    }
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(root.with_extension("lock"))?;
    lock.lock()?;
    let target = root.join(tag);
    if verify(&target, files) {
        return Ok(target);
    }
    let mut staging = None;
    for i in 0..100 {
        let path = root.join(format!("{tag}-extract-{}-{i}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => {
                staging = Some(Staging(path));
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let stage = staging.ok_or_else(|| io::Error::other("Cannot create a runtime staging directory"))?;
    extract(&stage.0)?;
    if !verify(&stage.0, files) {
        return Err(io::Error::other("Bundled runtime verification failed"));
    }
    // Another first launch may have finished while this process was extracting.
    if verify(&target, files) {
        return Ok(target);
    }
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    match fs::rename(&stage.0, &target) {
        Ok(()) => Ok(target),
        Err(_) if verify(&target, files) => Ok(target),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    fn folder() -> PathBuf {
        let p = std::env::temp_dir().join(format!("fc runtime test {} {}", std::process::id(), SERIAL.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn specs() -> Vec<FileSpec> {
        vec![FileSpec { name: "filmcraft.exe", bytes: 6, sha256: "1553cc62ff246044c683a61e203e65541990e7fcd4af9443d22b9557ecc9ac54" }]
    }
    fn extract(p: &Path) -> io::Result<()> {
        fs::write(p.join("filmcraft.exe"), b"editor")
    }
    #[test]
    fn cache_is_reused_and_same_size_corruption_is_repaired() {
        let root = folder();
        let files = specs();
        let path = ensure_runtime(&root, "test", &files, extract).unwrap();
        ensure_runtime(&root, "test", &files, |_| panic!("a verified cache must not be extracted again")).unwrap();
        fs::write(path.join("filmcraft.exe"), b"broken").unwrap();
        assert!(!verify(&path, &files));
        assert_eq!(ensure_runtime(&root, "test", &files, extract).unwrap(), path);
        assert!(verify(&path, &files));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn failed_extraction_is_not_published_and_cannot_escape_the_cache() {
        let root = folder();
        let files = specs();
        assert!(
            ensure_runtime(&root, "test", &files, |p| {
                fs::write(p.join("filmcraft.exe"), b"part")?;
                Err(io::Error::other("interrupted"))
            })
            .is_err()
        );
        assert!(!root.join("test").exists());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        assert!(ensure_runtime(&root, "../escape", &files, extract).is_err());
        for name in ["../escape", "sub/file", "sub\\file", "C:escape", "/absolute"] {
            let files = [FileSpec { name, bytes: 0, sha256: "" }];
            assert!(ensure_runtime(&root, "test", &files, |_| Ok(())).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn concurrent_first_launches_publish_a_verified_runtime() {
        let root = folder();
        std::thread::scope(|scope| {
            let jobs: Vec<_> = (0..6).map(|_| scope.spawn(|| ensure_runtime(&root, "test", &specs(), extract))).collect();
            for job in jobs {
                assert!(verify(&job.join().unwrap().unwrap(), &specs()));
            }
        });
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}

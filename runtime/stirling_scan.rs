//! Derived runtime files must never be fed back into the guest shader scanner.
use std::path::{Path, PathBuf};

pub(crate) fn normalized(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

/// Component comparison is deliberate: cache-old is not a child of cache.
/// Walked paths inherit the canonical root's prefix; no per-file filesystem
/// canonicalization is required. Windows path components are case insensitive.
fn within(path: &Path, dir: &Path) -> bool {
    let mut candidate = path.components();
    dir.components().all(|component| {
        candidate.next().is_some_and(|other| {
            if cfg!(windows) {
                component.as_os_str().eq_ignore_ascii_case(other.as_os_str())
            } else {
                component == other
            }
        })
    })
}

pub(crate) struct ScanExclusions {
    dirs: Vec<PathBuf>,
    exe: Option<PathBuf>,
}

impl ScanExclusions {
    pub(crate) fn new(cache: &Path, executable: Option<&Path>) -> Self {
        let mut dirs = vec![normalized(cache)];
        // The executable-local D3D12 directory holds the host SDK, not the
        // title's guest shaders. Other directories with this name are untouched.
        if let Some(parent) = executable.and_then(Path::parent) {
            dirs.push(normalized(&parent.join("D3D12")));
        }
        Self { dirs, exe: executable.map(normalized) }
    }

    pub(crate) fn excludes(&self, path: &Path) -> bool {
        self.dirs.iter().any(|dir| within(path, dir)) ||
            self.exe.as_ref().is_some_and(|exe| within(path, exe) && within(exe, path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_subtree_not_sibling_or_title() {
        let root = normalized(Path::new("synthetic-title"));
        let cache = root.join("cache");
        let exe = root.join("StirlingPrototype.exe");
        let x = ScanExclusions::new(&cache, Some(&exe));
        assert!(x.excludes(&cache));
        assert!(x.excludes(&cache.join("shaders").join("00").join("blob")));
        assert!(x.excludes(&cache.join("pipelines").join("a.pso")));
        assert!(x.excludes(&root.join("D3D12").join("D3D12Core.dll")));
        assert!(x.excludes(&exe));
        assert!(!x.excludes(&root));
        assert!(!x.excludes(&root.join("shaders.rpf")));
        assert!(!x.excludes(&root.join("cache-old").join("shader.bin")));
        assert!(!x.excludes(&root.join("game").join("D3D12").join("guest.bin")));
        #[cfg(windows)]
        assert!(x.excludes(&root.join("CACHE").join("Shaders").join("blob")));
    }

    #[test]
    fn external_cache_is_also_excluded() {
        let root = normalized(Path::new("synthetic-title"));
        let cache = normalized(Path::new("synthetic-external-cache"));
        let x = ScanExclusions::new(&cache, None);
        assert!(x.excludes(&cache.join("shaders").join("one")));
        assert!(!x.excludes(&root.join("cache").join("guest.bin")));
    }
}

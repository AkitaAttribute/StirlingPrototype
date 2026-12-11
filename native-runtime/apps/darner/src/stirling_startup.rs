use std::path::{Path, PathBuf};

pub(crate) fn mark(cache: &Path) -> PathBuf {
    cache.join("warmed").join("stirling-startup-virtual-table-v1")
}

// This is a startup scheduling policy, not a claim of shader compatibility.
// Runtime translation keys and native D3D12 validation remain authoritative.
fn native_exists(dir: &Path) -> bool {
    use std::io::Read;
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let Ok(kind) = entry.file_type() else { return false };
        let path = entry.path();
        if kind.is_dir() { return native_exists(&path); }
        if !kind.is_file() { return false; }
        let len = entry.metadata().map_or(0, |m| m.len());
        if path.extension().and_then(|s| s.to_str()) == Some("pso") && len > 40 {
            let mut magic = [0u8; 8];
            return std::fs::File::open(&path).and_then(|mut f| f.read_exact(&mut magic)).is_ok()
                && &magic == b"STIRPS01";
        }
        entry.file_name().to_string_lossy().starts_with("host-pipelines.bin") && len > 0
    })
}

fn has_shader_data(dir: &Path) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let Ok(kind) = entry.file_type() else { return false };
        if kind.is_dir() { return has_shader_data(&entry.path()); }
        kind.is_file() && entry.metadata().is_ok_and(|m| m.len() > 0)
    })
}

/// The ABI epoch is intentionally independent of the executable's hash.
/// Rebuilding host-only code must not prompt for another preload.
pub(crate) fn automatic_needed(cache: &Path) -> bool {
    !(mark(cache).is_file() &&
        (native_exists(&cache.join("pipelines")) || has_shader_data(&cache.join("shaders"))))
}

pub(crate) fn recorded_inventory(cache: &Path) -> bool {
    let dir = cache.join("pipelines");
    ["known-pipelines.bin", "known-shaders.bin", "early-pipelines.txt"].iter()
        .all(|name| dir.join(name).metadata().is_ok_and(|m| m.is_file() && m.len() > 0))
}

pub(crate) fn scope(explicit: bool) -> &'static str {
    if explicit { "--all" } else { "--used" }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previous_abi_cache_does_not_suppress_migration_and_current_cache_survives_updates() {
        let cache = std::env::temp_dir().join(format!("stirling-startup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::create_dir_all(cache.join("pipelines/adapter/driver/aa")).unwrap();
        assert!(automatic_needed(&cache));
        let pso = cache.join("pipelines/adapter/driver/aa/a.pso");
        std::fs::write(&pso, [0u8; 41]).unwrap();
        assert!(automatic_needed(&cache));
        let mut blob = b"STIRPS01".to_vec();
        blob.extend([0; 33]);
        std::fs::write(&pso, blob).unwrap();
        // Legacy native files and an old startup mark are not proof of
        // preparation for the virtual-table ABI.
        std::fs::create_dir_all(mark(&cache).parent().unwrap()).unwrap();
        std::fs::write(cache.join("warmed/stirling-startup"), []).unwrap();
        assert!(automatic_needed(&cache));
        std::fs::write(mark(&cache), []).unwrap();
        assert!(!automatic_needed(&cache)); // current ABI pass completed
        assert!(!automatic_needed(&cache)); // ordinary host-only update
        std::fs::remove_file(pso).unwrap();
        assert!(automatic_needed(&cache));
        assert!(automatic_needed(&cache)); // marker alone is not enough
        std::fs::create_dir_all(cache.join("shaders/aa")).unwrap();
        std::fs::write(cache.join("shaders/aa/translation"), b"cached").unwrap();
        assert!(!automatic_needed(&cache)); // completed cold pass without recipes
        std::fs::remove_dir_all(cache.join("shaders")).unwrap();
        assert!(automatic_needed(&cache)); // cleared cache
        std::fs::remove_dir_all(cache).unwrap();
    }
    #[test]
    fn recorded_only_requires_all_three_recipe_inputs() {
        let cache = std::env::temp_dir().join(format!("stirling-startup-inventory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let dir = cache.join("pipelines");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!recorded_inventory(&cache));
        std::fs::write(dir.join("known-pipelines.bin"), b"recipe").unwrap();
        std::fs::write(dir.join("known-shaders.bin"), b"shader").unwrap();
        assert!(!recorded_inventory(&cache));
        std::fs::write(dir.join("early-pipelines.txt"), b"used").unwrap();
        assert!(recorded_inventory(&cache));
        std::fs::remove_dir_all(cache).unwrap();
    }
    #[test]
    fn automatic_never_falls_back_to_full_inventory() {
        assert_eq!(scope(false), "--used");
        assert_eq!(scope(true), "--all");
    }
}

//! Per-pipeline persistent native D3D12 state, isolated by adapter and driver.
//! Kept independently of the executable and translator's global version.
//! Existing pipeline names include DXIL, root signature, graphics state and
//! primed static sampler places; unprimed samplers never enter this cache.
use super::*;
use std::io::{Read, Write};

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static SCOPE: OnceLock<Option<PathBuf>> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static STORES: AtomicU64 = AtomicU64::new(0);
static REJECTS: AtomicU64 = AtomicU64::new(0);
static FAILS: AtomicU64 = AtomicU64::new(0);
static SERIAL: AtomicU64 = AtomicU64::new(0);
const MAGIC: &[u8; 8] = b"STIRPS01";
const HEADER: usize = 40;
const MAX_BLOB: usize = 128 * 1024 * 1024;

pub(super) fn configure(dir: PathBuf) {
    let _ = ROOT.set(std::path::absolute(&dir).unwrap_or(dir));
}

fn enabled() -> bool {
    std::env::var_os("DARNER_STIRLING_PSO").is_none_or(|v| v != "0")
}

fn scope() -> Option<&'static Path> {
    if !enabled() || ROOT.get().is_none() { return None; }
    SCOPE.get_or_init(|| {
        let root = ROOT.get()?;
        let host = crate::host::host()?;
        let adapter = device_adapter(&host.device)?;
        let driver = host.driver();
        if driver == 0 { return None; }
        let dir = adapter_dir(&root.join("stirling-pso-v1"), &adapter)
            .join(format!("driver-{driver:016x}"));
        tracing::info!(target: "stirling::pso", path=%dir.display(), "persistent native pipeline cache");
        Some(dir)
    }).as_deref()
}

fn valid_name(name: &str) -> bool {
    name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn file_in(dir: &Path, name: &str) -> Option<PathBuf> {
    if !valid_name(name) { return None; }
    Some(dir.join(&name[..2]).join(format!("{name}.pso")))
}

pub(super) fn path(name: &str) -> Option<PathBuf> {
    file_in(scope()?, name)
}

fn encode(blob: &[u8]) -> Option<Vec<u8>> {
    if blob.is_empty() || blob.len() > MAX_BLOB { return None; }
    let mut data = Vec::new();
    data.try_reserve_exact(HEADER + blob.len()).ok()?;
    data.extend_from_slice(MAGIC);
    data.extend_from_slice(blake3::hash(blob).as_bytes());
    data.extend_from_slice(blob);
    Some(data)
}

fn decode(data: &[u8]) -> Option<&[u8]> {
    if data.len() <= HEADER || data.len() > HEADER + MAX_BLOB || &data[..8] != MAGIC { return None; }
    let blob = &data[HEADER..];
    (blake3::hash(blob).as_bytes().as_slice() == &data[8..HEADER]).then_some(blob)
}

fn read(path: &Path) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let size = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if size <= HEADER || size > HEADER + MAX_BLOB { return None; }
    let mut data = Vec::new();
    data.try_reserve_exact(size).ok()?;
    file.take((size + 1) as u64).read_to_end(&mut data).ok()?;
    if data.len() != size { return None; }
    Some(data)
}

fn report(counter: &AtomicU64, kind: &str) {
    let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_multiple_of(256) {
        tracing::info!(target: "stirling::pso", event=kind, hits=HITS.load(Ordering::Relaxed),
            stored=STORES.load(Ordering::Relaxed), rejected=REJECTS.load(Ordering::Relaxed),
            write_failures=FAILS.load(Ordering::Relaxed), "persistent pipeline cache counters");
    }
}

pub(super) fn load(
    path: &Path, name: &str,
    load: &impl Fn(&ID3D12PipelineLibrary1, PCWSTR) -> windows::core::Result<ID3D12PipelineState>,
) -> Option<ID3D12PipelineState> {
    let data = read(path)?;
    let Some(blob) = decode(&data) else {
        report(&REJECTS, "checksum");
        return None;
    };
    let device = crate::host::host()?.device.cast::<ID3D12Device1>().ok()?;
    // The serialized bytes stay alive until the library is dropped. The
    // returned pipeline state is a distinct D3D12 COM object.
    let library = match make(&device, blob) {
        Ok(library) => library,
        Err(_) => { report(&REJECTS, "library rejected"); return None; }
    };
    let wide = HSTRING::from(name);
    let result = load(&library, PCWSTR(wide.as_ptr()));
    drop(library);
    match result {
        Ok(pso) => { report(&HITS, "hit"); Some(pso) }
        Err(_) => { report(&REJECTS, "pipeline rejected"); None }
    }
}

fn publish(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| std::io::Error::other("no cache parent"))?;
    std::fs::create_dir_all(parent)?;
    let n = SERIAL.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp-{}-{n}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result
}

fn save(path: &Path, name: &str, pso: &ID3D12PipelineState) -> Option<()> {
    let device = crate::host::host()?.device.cast::<ID3D12Device1>().ok()?;
    let library = make(&device, &[]).ok()?;
    let wide = HSTRING::from(name);
    // SAFETY: valid pipeline, name and live library.
    unsafe { library.StorePipeline(PCWSTR(wide.as_ptr()), pso) }.ok()?;
    let size = unsafe { library.GetSerializedSize() };
    if size == 0 || size > MAX_BLOB { return None; }
    let mut bytes = zeroed(size)?;
    // SAFETY: buffer has precisely the reported serialization size.
    unsafe { library.Serialize(&mut bytes) }.ok()?;
    let data = encode(&bytes)?;
    publish(path, &data).ok()
}

pub(super) fn persist(path: &Path, name: &str, pso: &ID3D12PipelineState) -> bool {
    let _guard = same_name(name);
    if save(path, name, pso).is_some() {
        report(&STORES, "saved");
        true
    } else {
        report(&FAILS, "save failed");
        false
    }
}

// Only final atomic filenames count; temporary/interrupted files do not.
// Each blob is checked again before D3D12 is allowed to consume it.
fn names_in(dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    for shard in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !shard.file_type().is_ok_and(|t| t.is_dir()) { continue; }
        for entry in std::fs::read_dir(shard.path()).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("pso") { continue; }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else { continue; };
            if file_in(dir, name).as_deref() != Some(path.as_path()) { continue; }
            if entry.metadata().is_ok_and(|m| m.is_file() && m.len() > HEADER as u64 && m.len() <= (HEADER + MAX_BLOB) as u64) {
                names.insert(name.to_owned());
            }
        }
    }
    names
}

pub(super) fn names() -> Option<HashSet<String>> {
    Some(names_in(scope()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stirling_pso_integrity_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let name = "0123456789abcdef0123456789abcdef";
        let path = file_in(dir.path(), name).unwrap();
        let blob = b"native driver bytes";
        let data = encode(blob).unwrap();
        assert_eq!(decode(&data), Some(blob.as_slice()));
        assert!(decode(&data[..HEADER]).is_none());
        let mut corrupt = data.clone();
        corrupt[HEADER] ^= 1;
        assert!(decode(&corrupt).is_none());
        assert!(file_in(dir.path(), "../unsafe").is_none());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path.with_extension("tmp-123-1"), &data).unwrap();
        assert!(names_in(dir.path()).is_empty());
        publish(&path, &data).unwrap();
        assert_eq!(names_in(dir.path()), HashSet::from([name.to_owned()]));
        assert_eq!(decode(&read(&path).unwrap()), Some(blob.as_slice()));
        publish(&path, &encode(b"updated").unwrap()).unwrap();
        assert_eq!(decode(&read(&path).unwrap()), Some(b"updated".as_slice()));
    }
}

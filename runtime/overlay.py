import argparse
import json
import pathlib
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent
PIN = json.loads((ROOT / "upstream.json").read_text(encoding="utf-8"))["revision"]

def replace_once(path, old, new):
    data = path.read_text(encoding="utf-8")
    if data.count(old) != 1:
        raise RuntimeError(f"Integration contract changed: {path}: {data.count(old)} matches")
    path.write_text(data.replace(old, new, 1), encoding="utf-8", newline="\n")

def apply(source):
    actual = subprocess.check_output(["git", "-C", str(source), "rev-parse", "HEAD"], text=True).strip()
    if actual != PIN:
        raise RuntimeError(f"Expected {PIN}, got {actual}")
    app = source / "apps/darner/src/main.rs"
    replace_once(app, "fn main() -> Result<()> {\n    let command_line: Vec<_> = std::env::args_os().collect();",
        """fn main() -> Result<()> {
    let command_line: Vec<_> = std::env::args_os().collect();
    #[cfg(target_arch = "x86_64")]
    if !command_line.iter().skip(1).any(|a| a == "--help" || a == "-h" || a == "--version" || a == "-V") {
        let id = std::arch::x86_64::__cpuid(0);
        if (id.ebx, id.edx, id.ecx) != (0x756e6547, 0x49656e69, 0x6c65746e) {
            let error = anyhow::anyhow!("StirlingPrototype requires an Intel x86-64 CPU");
            #[cfg(windows)]
            play::record_startup_error(&error);
            return Err(error);
        }
    }
    if std::env::var_os("DARNER_HOME").is_none() {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            unsafe { std::env::set_var("DARNER_HOME", PathBuf::from(base).join("StirlingPrototype")); }
        }
    }""")
    replace_once(app, "darner_core::renamed::carry_over_with(!only_looking);", "let _ = only_looking;")
    play = source / "apps/darner/src/play.rs"
    replace_once(play, 'let logs = std::path::absolute(home.join("logs")).context("resolving the play log directory")?;',
        'let logs = here.clone();')
    replace_once(play, 'let log = log_file(&home()?.join("logs"))?;',
        'let executable = std::env::current_exe()?;\n        let directory = executable.parent().context("resolving executable directory")?;\n        let log = log_file(directory)?;')
    replace_once(play, 'const LOG_PREFIX: &str = "darner-play-";', 'const LOG_PREFIX: &str = "stirling-";')
    replace_once(play, '.filter_map(|e| Some((log_stamp(&e.file_name().to_string_lossy())?.to_owned(), e.path())))',
        '.filter(|e| e.file_name().to_string_lossy().starts_with(LOG_PREFIX))\n        .filter_map(|e| Some((log_stamp(&e.file_name().to_string_lossy())?.to_owned(), e.path())))')
    replace_once(play, 'check_for_update(update_check_off(&menu, &o.more, update_check.as_deref()));',
        'let _ = update_check;\n    check_for_update(true);')
    gpu = source / "crates/darner-gpu/src"
    policy = gpu / "stirling_policy.rs"
    policy.write_text((ROOT / "stirling_policy.rs").read_text(encoding="utf-8"), encoding="utf-8")
    replace_once(gpu / "lib.rs", "#[cfg(windows)]\nmod ahead;", "#[cfg(windows)]\nmod stirling_policy;\n#[cfg(windows)]\nmod ahead;")
    replace_once(gpu / "residency.rs",
        """pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    if critical {
        bytes.min(16 << 20)
    } else if pressure || (limited && staging >= GIB) {
        bytes.min(64 << 20)
    } else {
        bytes
    }
}""",
        """pub(crate) fn prefetch_limit(bytes: u64, pressure: bool, critical: bool, limited: bool, staging: u64) -> u64 {
    crate::stirling_policy::transfer_budget(bytes, pressure, critical, limited, staging)
}""")
    shader_host = source / "crates/darner-shader/src/emit/host.rs"
    replace_once(shader_host, "let Ok(desc) = adapter.GetDesc1() else { continue };\n            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {",
        "let Ok(desc) = adapter.GetDesc1() else { continue };\n            if desc.VendorId != 0x10de || desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {")
    replace_once(shader_host, "D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;",
        'return Err("StirlingPrototype requires a working NVIDIA D3D12 adapter".to_owned());')
    replace_once(gpu / "host.rs", 'D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)\n                    .context("D3D12CreateDevice(default adapter, FL 12_0, ID3D12Device)")?;',
        'anyhow::bail!("StirlingPrototype requires a working NVIDIA D3D12 adapter");')
    print(f"Applied Stirling runtime overlay to {actual}")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=pathlib.Path)
    apply(parser.parse_args().source.resolve())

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
    let commit = sample_commit(crate::host::coarse_ms());
    crate::stirling_policy::transfer_budget_with_headroom(bytes, pressure, critical, limited, staging,
        headroom(), (commit != u64::MAX).then_some(commit))
}""")
    panel = gpu / "host/panel.rs"
    replace_once(panel, """fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("DARNER_PANEL"))
}""", """fn asked() -> bool {
    true
}""")
    replace_once(panel, """        ]);
    }
    if parts.game {""", """        ]);
        let (p99, low) = super::stirling_frame_tail();
        if p99 > 0.0 && low > 0.0 {
            groups.last_mut().unwrap().push(StatRow::Metric {
                label: "P99 / 1% LOW".to_owned(),
                value: format!("{p99:.1} MS / {low:.1}"),
                color: theme::MUTED, bold: false, small: true,
            });
        }
    }
    if parts.game {""")
    replace_once(gpu / "host.rs", "fn frame_times_line(intervals: &mut Vec<f32>) {",
        """static STIRLING_FRAME_TAIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn stirling_frame_tail() -> (f32, f32) {
    let packed = STIRLING_FRAME_TAIL.load(std::sync::atomic::Ordering::Relaxed);
    (f32::from_bits((packed >> 32) as u32), f32::from_bits(packed as u32))
}

fn frame_times_line(intervals: &mut Vec<f32>) {""")
    replace_once(gpu / "host.rs", "    intervals.sort_unstable_by(f32::total_cmp);",
        """    intervals.sort_unstable_by(f32::total_cmp);
    if let Some((p99, low)) = crate::stirling_policy::frame_tail(intervals) {
        let packed = (u64::from(p99.to_bits()) << 32) | u64::from(low.to_bits());
        STIRLING_FRAME_TAIL.store(packed, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(target: "stirling::performance", p99_ms = p99, low_1pct_fps = low, "rendered frame tail");
    }""")
    shader_host = source / "crates/darner-shader/src/emit/host.rs"
    replace_once(shader_host, "let Ok(desc) = adapter.GetDesc1() else { continue };\n            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {",
        "let Ok(desc) = adapter.GetDesc1() else { continue };\n            if desc.VendorId != 0x10de || desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {")
    replace_once(shader_host, "D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).map_err(err)?;",
        'return Err("StirlingPrototype requires a working NVIDIA D3D12 adapter".to_owned());')
    replace_once(gpu / "host.rs", 'D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)\n                    .context("D3D12CreateDevice(default adapter, FL 12_0, ID3D12Device)")?;',
        'anyhow::bail!("StirlingPrototype requires a working NVIDIA D3D12 adapter");')

    # A compatibility baseline must not drive the title simulation at an uncapped 1000 Hz.
    # Keep the normal menu, but map its old uncapped sentinel to a 60 Hz baseline.
    replace_once(source / "apps/darner/src/play.rs", "long, default_value_t = 1000, value_parser = clap::value_parser!(u32).range(1..=1000))]", "long, default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=1000))]")
    replace_once(source / "apps/darner/src/play.rs", "        .unwrap_or(o.fps);\n    let reflex = match saved(\"DARNER_REFLEX\") {", "        .unwrap_or(o.fps);\n    let fps = if fps == 1000 { 60 } else { fps };\n    let reflex = match saved(\"DARNER_REFLEX\") {")
    replace_once(source / "crates/darner-gpu/src/host/menu.rs", "values: &[(\"1000\", \"menu.value.none\"), (\"120\", \"120\"), (\"60\", \"60\"), (\"30\", \"menu.option.frame_rate_cap.30\")]", "values: &[(\"120\", \"120\"), (\"60\", \"60\"), (\"30\", \"menu.option.frame_rate_cap.30\")]")
    replace_once(source / "apps/darner/src/play.rs", "r\"play $env:DARNER_MENU_EXE --res '1440' --dlss 'quality' --fg-type 'auto' --fps 1000\"", "r\"play $env:DARNER_MENU_EXE --res '1440' --dlss 'quality' --fg-type 'auto' --fps 60\"")
    replace_once(source / "apps/darner/src/play.rs", "assert_eq!(get(\"DARNER_FRAME_INTERVAL_US\"), Some(\"1000\"));", "assert_eq!(get(\"DARNER_FRAME_INTERVAL_US\"), Some(\"16667\"));")
    replace_once(source / "apps/darner/src/play.rs", "(Some(\"series-x\"), Some(\"1000\")));", "(Some(\"series-x\"), Some(\"60\")));")
    replace_once(source / "crates/darner-gpu/src/pipeline/make.rs", "std::env::var(\"DARNER_PIPELINE_COMPUTE_WAIT_MS\").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(3000);", "std::env::var(\"DARNER_PIPELINE_COMPUTE_WAIT_MS\").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(8000);")
    replace_once(source / "crates/darner-gpu/src/pipeline/make.rs", "fn compute_room(frame: u64) -> bool {\n    let mut spent = COMPUTE_SPENT.lock().unwrap_or_else(|e| e.into_inner());", "fn compute_room(frame: u64) -> bool {\n    if held_room().is_some_and(|room| room < Duration::from_secs(2)) {\n        return false;\n    }\n    let mut spent = COMPUTE_SPENT.lock().unwrap_or_else(|e| e.into_inner());")
    replace_once(source / "crates/darner-gpu/src/pipeline/make.rs", "                if p.made.get().is_none() {\n                    dropped(p, frame);\n                }\n            }\n        }\n    }\n    if p.screen", "                if p.made.get().is_none() {\n                    if p.graphics.is_none() && (p.screen || p.scene_input) {\n                        tracing::warn!(target: \"stirling::render\", frame, key = %p.key, \"scene compute pipeline missing at dispatch; scene initialization may be incomplete\");\n                    }\n                    dropped(p, frame);\n                }\n            }\n        }\n    }\n    if p.screen")
    replace_once(source / "apps/darner/src/play.rs", "    let no_dlss_note = s.remove(NO_DLSS_NOTE).unwrap_or_default();\n    for line in auto_switches(&mut s, &menu, o) {\n        println!(\"{line}\");\n    }", "    let no_dlss_note = s.remove(NO_DLSS_NOTE).unwrap_or_default();\n    for line in auto_switches(&mut s, &menu, o) {\n        println!(\"{line}\");\n    }\n    for (key, value) in [\n        (\"DARNER_DYNAMIC_SLOTS\", \"262144\"),\n        (\"DARNER_DIRECT_DYNAMIC_CBV\", \"1\"),\n        (\"DARNER_FAST_LIST_VIEWS\", \"1\"),\n        (\"DARNER_LIST_VIEWS_FRAME\", \"1\"),\n        (\"DARNER_SUBMIT_SPLIT\", \"1\"),\n        (\"DARNER_PRESENT_QUEUE\", \"0\"),\n        (\"DARNER_GPU_DETILE\", \"1\"),\n        (\"DARNER_FILL_AHEAD\", \"1\"),\n        (\"DARNER_JOIN_COPIES\", \"1\"),\n        (\"DARNER_NEW_BATCH\", \"1\"),\n        (\"DARNER_CARD_REHASH_RUNS\", \"1\"),\n        (\"DARNER_WIDE_MERGE\", \"1\"),\n        (\"DARNER_UPLOAD_QUEUE\", \"8\"),\n        (\"DARNER_SEND_PASS_AWAY\", \"1\"),\n        (\"DARNER_NONCOHERENT_NO_BACK\", \"0\"),\n        (\"DARNER_TEXTURE_NO_WAIT\", \"0\"),\n        (\"DARNER_EXACT_NO_WAIT\", \"0\"),\n        (\"DARNER_THIN_UPLOAD_WAIT_US\", \"150000\"),\n        (\"DARNER_PRELOAD_SCHEDULE\", \"1\"),\n        (\"DARNER_PRELOAD_RESUME\", \"1\"),\n        (\"DARNER_PRECOMPILE_SKIP_DONE\", \"1\"),\n        (\"DARNER_STIRLING_PSO\", \"1\"),\n        (\"DARNER_KEEP_OLD_SHADERS\", \"1\"),\n        (\"DARNER_LIBRARY_KEEP_OLD\", \"1\"),\n        (\"DARNER_PRELOAD_KEEP_MARKS\", \"1\"),\n        (\"DARNER_EXACT64\", \"068786c4b7e04851+0ffd3b911e35e7d0+1069ceb574bc92ca+34992f2b65a789a5+3c9d23fa83d63d43+4031c6c05fa7ec48+441c0b3940ddfa2d+6547aeeef562cc81+7168dd781ca7efb9+71883e40620a567a+780546beec578f2c+81c535cf85fd9fd5+cdaa46da629ca631+0f9382de73901605+5964b734c70b91eb+be1e7049f0bd75d0+c44697c4f620d86e+ca91c1392fd098a4+d5f6125b52723fc9+f76abe011ea678b3+dbdbf36298727135\"),\n        (\"DARNER_LICM_CBUF\", \"2\"),\n        (\"DARNER_LEAVE_OUT\", \"731a39171b568298\"),\n    ] {\n        s.insert(key.to_owned(), value.to_owned());\n    }\n    println!(\"Stirling experimental renderer: descriptor headroom, ordered textures, GPU detile, split submission, exact wave lowering, persistent preload\");")
    replace_once(source / "apps/darner/src/play.rs", "    let by_content = shared_marks(&s).then(|| shared_mark(&home)).flatten();", "    let by_content = stirling_preload_mark(&home, &program, &s);")
    replace_once(source / "apps/darner/src/play.rs", "fn shared_mark_in(home: &Path, translator: &str, card: &str, driver: i64) -> PathBuf {", "fn stirling_preload_mark(home: &Path, _program: &Path, settings: &BTreeMap<String, String>) -> Option<PathBuf> {\n    let translator = darner_hle::modules::d3d12x::shader_translator_id()?;\n    let card = darner_shader::emit::host::hardware_adapter().map(|(_, name, _)| name)?;\n    let mut h = blake3::Hasher::new();\n    for value in [\"stirling-preload-v2\", translator.as_str(), card.as_str()] {\n        h.update(value.as_bytes());\n        h.update(&[0]);\n    }\n    h.update(&darner_shader::emit::host::adapter_driver().to_le_bytes());\n    for (key, value) in settings {\n        if matches!(key.as_str(), \"DARNER_JOIN_COPIES\" | \"DARNER_NEW_BATCH\" | \"DARNER_CARD_REHASH_RUNS\" | \"DARNER_WIDE_MERGE\" | \"DARNER_UPLOAD_QUEUE\" | \"DARNER_SEND_PASS_AWAY\" | \"DARNER_PRECOMPILE_SKIP_DONE\" | \"DARNER_PRELOAD_SCHEDULE\" | \"DARNER_PRELOAD_RESUME\" | \"DARNER_PRELOAD_KEEP_MARKS\") { continue; }\n        if !key.starts_with(\"DARNER_MENU_\") || matches!(key.as_str(), \"DARNER_MENU_CONSOLE\" | \"DARNER_MENU_RES\" | \"DARNER_MENU_DLSS\" | \"DARNER_MENU_RT\" | \"DARNER_MENU_S_RES\" | \"DARNER_MENU_S_OUT\") {\n            h.update(key.as_bytes());\n            h.update(&[0]);\n            h.update(value.as_bytes());\n            h.update(&[0]);\n        }\n    }\n    Some(home.join(\"warmed\").join(format!(\"stirling-{}\", &h.finalize().to_hex().as_str()[..24])))\n}\n\nfn shared_mark_in(home: &Path, translator: &str, card: &str, driver: i64) -> PathBuf {")
    replace_once(source / "apps/darner/src/warm.rs", "const AT_ONCE: usize = 40;", "const AT_ONCE: usize = 96;")
    replace_once(source / "apps/darner/src/warm.rs", "        let chunks: Vec<&[usize]> = todo.chunks(AT_ONCE).collect();", "        let timings = std::fs::read_to_string(dir.join(\"slow-pipelines.txt\")).unwrap_or_default();\n        let costs = schedule::recorded_ms(&timings);\n        let ranges = schedule::cost_chunks(&todo, |n| costs.get(keys[*n].as_str()).copied(), AT_ONCE);\n        let chunks: Vec<&[usize]> = ranges.into_iter().map(|range| &todo[range]).collect();")
    replace_once(source / "apps/darner/src/warm/schedule.rs", "pub struct Queue {", "pub fn cost_chunks<T>(items: &[T], estimate: impl Fn(&T) -> Option<f64>, max_items: usize) -> Vec<Range<usize>> {\n    let mut ranges = Vec::new();\n    let mut start = 0;\n    let mut cost = 0.0;\n    for (i, item) in items.iter().enumerate() {\n        let ms = estimate(item).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(250.0);\n        if i > start && (i - start >= max_items.max(1) || cost + ms > 12_000.0) {\n            ranges.push(start..i);\n            start = i;\n            cost = 0.0;\n        }\n        cost += ms;\n    }\n    if start < items.len() {\n        ranges.push(start..items.len());\n    }\n    ranges\n}\n\n#[test]\nfn stirling_cost_chunks_cover_all_items_without_stranding_expensive_work() {\n    let work = [30_000.0, 11_000.0, 2_000.0, 20.0, 20.0, 20.0];\n    assert_eq!(cost_chunks(&work, |n| Some(*n), 2), [0..1, 1..2, 2..4, 4..6]);\n    assert!(cost_chunks::<u32>(&[], |_| None, 0).is_empty());\n    assert_eq!(cost_chunks(&[1, 2, 3], |_| None, 0), [0..1, 1..2, 2..3]);\n}\n\npub struct Queue {")
    replace_once(source / "crates/darner-gpu/src/descriptor/host.rs", "            if HIGHEST.fetch_max(index, std::sync::atomic::Ordering::Relaxed) < index {\n                tracing::warn!(\n                    index,\n                    count = self.count,\n                    for_draw,\n                    \"title slot past the host heap\"\n                );\n            }", "            static OVERFLOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n            let n = OVERFLOW.fetch_add(1, Ordering::Relaxed) + 1;\n            let high = HIGHEST.fetch_max(index, Ordering::Relaxed) < index;\n            if high || n.is_power_of_two() {\n                tracing::warn!(target: \"stirling::descriptor\", index, count = self.count, for_draw, overflow_requests = n, \"title slot past the host heap; descriptor virtualization required\");\n            }")
    replace_once(source / "apps/darner/src/preload_ui.rs", "    const PREFIX: &str = \"darner-preload-\";\n    let logs = crate::play::home().ok()?.join(\"logs\");", "    const PREFIX: &str = \"stirling-preload-\";\n    let exe = std::env::current_exe().ok()?;\n    let logs = exe.parent()?.to_path_buf();")
    replace_once(source / "crates/darner-gpu/src/residency.rs", "        // The limit itself is as before.\n        assert_eq!(prefetch_limit(192 << 20, true, false, true, 0), 64 << 20);\n        assert_eq!(prefetch_limit(192 << 20, false, false, true, 0), 192 << 20);\n        assert_eq!(prefetch_limit(192 << 20, false, false, true, GIB), 64 << 20);\n        assert_eq!(prefetch_limit(192 << 20, false, true, true, 0), 16 << 20);", "        let budget = |pressure, critical, staging| crate::stirling_policy::transfer_budget_with_headroom(192 << 20, pressure, critical, true, staging, Some(8 * GIB), Some(8 * GIB));\n        assert_eq!(budget(false, false, 0), 192 << 20);\n        assert!(budget(true, true, 0) <= budget(true, false, 0));\n        assert!(budget(false, false, GIB) <= budget(false, false, 0));")
    replace_once(source / "crates/darner-gpu/src/residency.rs", "    fn prefetch_respects_existing_budgets_and_resumes_after_recovery() {\n        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB), 64 << 20);\n        assert_eq!(prefetch_limit(512 << 20, false, false, true, GIB - 1), 512 << 20);\n        assert_eq!(prefetch_limit(512 << 20, false, false, false, 2 * GIB), 512 << 20);\n        assert_eq!(prefetch_limit(0, true, true, false, 0), 0);\n        assert_eq!(prefetch_limit(8 << 20, true, true, false, 0), 8 << 20);\n        assert_eq!(prefetch_limit(512 << 20, true, false, false, 0), 64 << 20);\n        assert_eq!(prefetch_limit(512 << 20, true, true, false, 0), 16 << 20);\n        assert_eq!(prefetch_limit(192 << 20, false, false, false, 0), 192 << 20);\n    }", "    fn stirling_prefetch_progress_and_recovery() {\n        for limited in [false, true] {\n            for demand in [0u64, 1, 8 << 20, 49 << 20, 84 << 20, 410 << 20, 512 << 20] {\n                let mut prior = demand;\n                for staging in [0u64, GIB / 4, GIB / 2, GIB - 1, GIB, 2 * GIB, u64::MAX] {\n                    let budget = |pressure, critical| crate::stirling_policy::transfer_budget_with_headroom(demand, pressure, critical, limited, staging, Some(4 * GIB), Some(4 * GIB));\n                    let ordinary = budget(false,false);\n                    let pressure = budget(true,false);\n                    let critical = budget(true,true);\n                    assert!(critical <= pressure && pressure <= ordinary && ordinary <= prior);\n                    if demand > 0 { assert!(critical > 0); }\n                    prior = ordinary;\n                }\n                assert_eq!(crate::stirling_policy::transfer_budget_with_headroom(demand,false,false,limited,0,Some(16 * GIB),Some(16 * GIB)), demand);\n            }\n        }\n    }")
    replace_once(source / "crates/darner-gpu/src/host/send.rs", "            for &(a, from, n) in copy_runs {\n                // SAFETY: the caller's; live buffers, ranges inside them.\n                { let _m = crate::marks::copy(list, \"ours: send, buffer refresh\"); unsafe { list.CopyBufferRegion(&shadow.buffer, a as u64, source, from, n as u64) }; }\n            }", "            let mut emitted = 0u64;\n            for (a, from, n) in crate::stirling_policy::coalesced_runs(copy_runs) {\n                // SAFETY: only adjacent source/destination ranges in this immutable snapshot join.\n                { let _m = crate::marks::copy(list, \"ours: send, buffer refresh\"); unsafe { list.CopyBufferRegion(&shadow.buffer, a as u64, source, from, n as u64) }; }\n                emitted += 1;\n            }\n            let eliminated = (copy_runs.len() as u64).saturating_sub(emitted);\n            if eliminated != 0 {\n                static SAVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);\n                let before = SAVED.fetch_add(eliminated, std::sync::atomic::Ordering::Relaxed);\n                let after = before.saturating_add(eliminated);\n                if before == 0 || after / 4096 != before / 4096 {\n                    tracing::info!(target:\"stirling::transfer\", saved_copy_commands = after, \"coalesced contiguous snapshot uploads\");\n                }\n            }")
    replace_once(source / "crates/darner-shader/src/emit/mod.rs", "            if !exact && skipped && lower::exact64() {", "            if !exact && (skipped || exact_only) && lower::exact64() {")
    replace_once(source / "apps/darner/src/translate.rs", "                let mut failed = lock(&run.failed);\n                failed.entry(why).or_insert_with(|| (0, hash.to_hex()[..16].to_owned())).0 += 1;", "                println!(\"stirling precompile refusal content_hash={} reason={why}\", &hash.to_hex()[..16]);\n                let mut failed = lock(&run.failed);\n                failed.entry(why).or_insert_with(|| (0, hash.to_hex()[..16].to_owned())).0 += 1;")
    pso_module = gpu / "pipeline/library/stirling_pso.rs"
    pso_module.parent.mkdir(parents=True, exist_ok=True)
    pso_module.write_text((ROOT / "stirling_pso.rs").read_text(encoding="utf-8"), encoding="utf-8", newline="\n")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "static DIR: OnceLock<PathBuf> = OnceLock::new();", "mod stirling_pso;\nstatic DIR: OnceLock<PathBuf> = OnceLock::new();\npub(super) fn configure_persistent(dir: PathBuf) { stirling_pso::configure(dir); }\npub(super) fn persistent_names() -> Option<HashSet<String>> { stirling_pso::names() }")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "pub fn use_pipeline_cache(dir: PathBuf) {\n    let _ = DIR.set(dir);\n}", "pub fn use_pipeline_cache(dir: PathBuf) {\n    stirling_pso::configure(dir.clone());\n    let _ = DIR.set(dir);\n}")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "    let wide = HSTRING::from(name);\n    let Some(library) = library().filter(|_| !STATIC_SAMPLERS.get()) else {", "    let wide = HSTRING::from(name);\n    let single = (!STATIC_SAMPLERS.get() && !never_load()).then(|| stirling_pso::path(name)).flatten();\n    if let Some(path) = &single {\n        let began = std::time::Instant::now();\n        let _same = same_name(name);\n        let _call = call(\"persistent load\", name);\n        if let Some(pso) = stirling_pso::load(path, name, &load) {\n            LOADED.fetch_add(1, Ordering::Relaxed);\n            LOAD_US.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);\n            return Ok(pso);\n        }\n    }\n    // Warm workers must not each accumulate the monolithic library in memory.\n    let legacy = if single.is_some() && DIR.get().is_none() { None } else { library().filter(|_| !STATIC_SAMPLERS.get()) };\n    let Some(library) = legacy else {")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "        let _call = call(\"make\", name);\n        return create();", "        let _call = call(\"make\", name);\n        let pso = create()?;\n        if let Some(path) = &single { let _ = stirling_pso::persist(path, name, &pso); }\n        return Ok(pso);")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "            LOADED.fetch_add(1, Ordering::Relaxed);\n            note_live(&wide, &pso);", "            LOADED.fetch_add(1, Ordering::Relaxed);\n            if let Some(path) = &single { let _ = stirling_pso::persist(path, name, &pso); }\n            note_live(&wide, &pso);")
    replace_once(source / "crates/darner-gpu/src/pipeline/library.rs", "    note_live(&wide, &pso);\n    let _all = one_call();", "    if let Some(path) = &single {\n        if stirling_pso::persist(path, name, &pso) { return Ok(pso); }\n    }\n    note_live(&wide, &pso);\n    let _all = one_call();")
    replace_once(source / "crates/darner-gpu/src/pipeline/known.rs", "pub fn use_translations(dir: PathBuf) {\n    crate::shader_cache::use_shader_cache(dir);\n}", "pub fn use_translations(dir: PathBuf) {\n    super::library::configure_persistent(dir.with_file_name(\"pipelines\"));\n    crate::shader_cache::use_shader_cache(dir);\n}\n\n/// Successfully published content-named native pipeline files for this adapter and driver.\npub fn persistent_names() -> Option<HashSet<String>> { super::library::persistent_names() }")
    replace_once(source / "apps/darner/src/warm.rs", "    let done = if library_there { done_names(&listed, &marks) } else { HashSet::new() };", "    let persisted = known::persistent_names();\n    let done = if let Some(names) = &persisted {\n        println!(\"Stirling persistent cache: {} native pipeline files; legacy driver-only marks are not treated as durable\", names.len());\n        names.iter().map(String::as_str).collect::<HashSet<_>>()\n    } else if library_there { done_names(&listed, &marks) } else { HashSet::new() };")
    replace_once(source / "apps/darner/src/warm.rs", "    let shared = shared_on() && used;", "    let shared = shared_on() && used && known::persistent_names().is_none();")
    replace_once(source / "apps/darner/src/warm.rs", "    known::use_library(cfg.cache_subdir(\"shaders\")?);\n    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();", "    known::use_translations(cfg.cache_subdir(\"shaders\")?);\n    if let Some(names) = known::persistent_names().filter(|names| !names.is_empty()) {\n        println!(\"into the pipeline library: 0 pipelines (native states already persisted individually), 1 threads\");\n        println!(\"Stirling persistent cache: {} native pipeline states on disk\", names.len());\n        return Ok(());\n    }\n    known::use_library(cfg.cache_subdir(\"shaders\")?);\n    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();")
    replace_once(source / "apps/darner/src/play.rs", "                e.file_name().to_string_lossy().starts_with(\"host-pipelines.bin\") && e.metadata().is_ok_and(|m| m.len() > 0)", "                (e.file_name().to_string_lossy().starts_with(\"host-pipelines.bin\") || e.path().extension().and_then(|s| s.to_str()) == Some(\"pso\")) && e.metadata().is_ok_and(|m| m.len() > 0)")
    replace_once(source / "apps/darner/src/main.rs", "    if !only_looking {\n        // SAFETY: no other thread is started yet.\n        for line in unsafe { darner_core::folders::apply() } {", "    if !only_looking {\n        // Set before folder picks so an earlier AppData cache selection cannot override it.\n        // No directories are created for --help or --version.\n        let executable = std::env::current_exe()?;\n        let cache = darner_core::folders::local_cache_for(&executable)\n            .ok_or_else(|| anyhow::anyhow!(\"Cannot determine executable-local cache directory\"))?;\n        unsafe {\n            std::env::set_var(\"DARNER_CACHE_DIR\", &cache);\n            std::env::remove_var(\"DARNER_CACHE_DIR_PICKED\");\n            std::env::set_var(\"DARNER_LIBRARY_DIR\", cache.join(\"pipelines\"));\n        }\n        println!(\"Stirling cache: {}\", cache.display());\n        // SAFETY: no other thread is started yet.\n        for line in unsafe { darner_core::folders::apply() } {")
    replace_once(source / "crates/darner-core/src/folders.rs", "pub fn cache_named() -> bool {\n    std::env::var_os(CACHE).is_some() && !picked(PICKED_CACHE)\n}", "pub fn local_cache_for(executable: &Path) -> Option<PathBuf> {\n    executable.parent().filter(|dir| !dir.as_os_str().is_empty()).map(|dir| dir.join(\"cache\"))\n}\n\npub fn cache_named() -> bool {\n    let Some(path) = std::env::var_os(CACHE) else { return false };\n    let local = std::env::current_exe().ok().and_then(|exe| local_cache_for(&exe));\n    if local.as_ref().is_some_and(|dir| same(dir, Path::new(&path))) { return false; }\n    !picked(PICKED_CACHE)\n}")
    replace_once(source / "crates/darner-core/src/folders.rs", "    #[test]\n    fn folders_compare_without_case_or_a_last_slash() {", "    #[test]\n    fn stirling_cache_is_sibling_of_executable() {\n        let exe = Path::new(\"game\").join(\"StirlingPrototype.exe\");\n        assert_eq!(local_cache_for(&exe), Some(Path::new(\"game\").join(\"cache\")));\n        assert!(local_cache_for(Path::new(\"StirlingPrototype.exe\")).is_none());\n    }\n\n    #[test]\n    fn folders_compare_without_case_or_a_last_slash() {")
    replace_once(source / "apps/darner/src/play.rs", "    let restart = s.contains_key(\"DARNER_WARMUP_RESTART\");\n    let named_cache = darner_core::folders::cache_named();", "    let cache = darner_core::folders::local_cache_for(&program)\n        .context(\"determining executable-local cache directory\")?;\n    s.insert(\"DARNER_CACHE_DIR\".to_owned(), cache.to_string_lossy().into_owned());\n    s.insert(\"DARNER_LIBRARY_DIR\".to_owned(), cache.join(\"pipelines\").to_string_lossy().into_owned());\n    let restart = s.contains_key(\"DARNER_WARMUP_RESTART\");\n    let named_cache = darner_core::folders::cache_named();")
    print(f"Applied Stirling runtime overlay to {actual}")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=pathlib.Path)
    apply(parser.parse_args().source.resolve())

"""Execute named tests against the checked-in game runtime; fail on missing tests."""
import argparse
import json
import subprocess
import os
import time
from pathlib import Path

GPU = [
    "sendprep_admission_bounds_repeated_failures_and_recovers",
    "sendprep_refresh_envelopes_cover_gaps_not_whole_allocations",
    "strict_texture_reuse_never_substitutes_unrelated_materials",
    "resident_texture_updates_keep_priority_across_repeated_notifications",
    "sendprep_balances_heavy_submissions_and_keeps_joined_boundaries",
    "sendprep_rejects_page_aliases_mutable_objects_and_unknown_work",
    "sendprep_rejects_reverse_and_write_write_hazards",
    "fog_classifier_cache_key_is_scoped",
    "take_before_waits_only_for_passes_opened_before_the_mark",
    "take_queued_leaves_open_passes_for_the_next_take",
    "take_inside_a_pass_does_not_wait_for_itself",
    "a_detached_pass_is_waited_for_and_ends_elsewhere",
    "remap_history_compacts_unpublished_bursts_without_evicting",
    "remap_history_concurrent_overflow_storm_keeps_lock_contention_bounded",
    "remapped_memory_makes_its_texture_slots_due",
    "queue_batch_remove_if_never_clobbers_newer_write_and_matches_unbatched",
    "queue_batch_concurrent_published_writes_and_removes_stay_consistent",
    "dynamic_slots_are_held_until_released",
    "dynamic_slots_are_given_back_only_to_the_heap_that_took_them",
    "releasing_dynamic_slots_removes_only_their_resource_owners",
    "dynamic_search_can_find_a_run_across_the_cursor",
    "dynamic_slots_for_portable_and_uncapped_hosts",
    "a_late_draw_cannot_reopen_the_next_frames_pipeline_wait_budget",
    "compute_budget_ignores_older_frames",
    "a_deferred_compile_exits_the_wait_without_a_timeout",
    "a_queued_worker_honours_a_deferral_by_the_asking_thread",
    "an_expired_global_driver_retry_with_no_worker_is_not_waited_for",
    "pipelines_left_out_are_counted_and_never_queued",
    "a_capped_draw_waits_once_then_drops",
    "a_pipeline_a_frame_waits_on_goes_first",
    "push_dirty_runs_coalesces_adjacent_and_overlapping_ranges",
    "a_range_stays_closed_until_every_flight_that_declared_it_is_done",
    "two_flights_overlapping_ranges_and_a_cpu_write_in_between",
    "take_batches_dirty_runs_for_whole_and_diff_paths",
    "a_range_taken_again_without_a_title_write_keeps_what_shaders_left",
    "a_word_the_title_sets_again_goes_up_although_another_range_was_taken_since",
    "quarantine_waits_for_both_frames_and_gpu_submissions",
    "exact_concurrent_misses_return_the_same_shadow_and_pool_losers",
    "card_limits_scale_with_local_vram_budget",
    "texture_prefetch_follows_commit_with_hysteresis",
    "stirling_prefetch_progress_and_recovery",
    "stirling_pso_integrity_and_resume",
    "either_constraint_enters_pressure_and_both_must_recover",
    "concurrent_persistent_allocation_does_not_poison_estimator",
    "overlapping_compiles_with_persistent_growth_isolate_transient_spike",
    "a_compile_put_off_for_memory_is_tried_again_not_recorded",
    "stirling_texture_queue_scaling",
    "stirling_dirty_range_scaling",
    "stirling_state_memo_preserves_root_aliases_and_epochs",
    "stirling_state_memo_never_drops_a_changed_setter",
    "stirling_worker_admission_scales_and_never_strands",
    "stirling_bounce_pool_best_fit_and_pressure",
    "a_state_call_written_again_is_a_repeat",
    "another_call_or_other_words_are_not",
    "work_is_done_each_time",
    "refresh_within_skips_covered_subranges_and_merges",
    "the_gate_sends_only_what_clears_it",
    "rounding_keeps_reusable_classes",
    "critical_path_classification_grain_preserves_exact_ranges",
    "cpu_feedback_preserves_urgent_progress_and_hysteresis",
    "frame_feedback_removes_speculation_not_urgent_capacity",
    "producer_events_invalidate_only_overlapping_live_certificates",
    "prepared_answers_preserve_only_proven_coverage",
    "ownership_versions_are_independent_and_cancel_preserves_last_commit",
    "native_compute_lane_completes_gpu_ordered_handoffs",
    "reusable_dirty_masks_preserve_all_requests_on_epoch_change",
    "concurrent_submit_asks_coalesce_without_losing_dirty_pages",
    "concurrent_submit_and_heap_tracked_serialize_without_deadlock_or_missed_pages",
    "fifo_epoch_snapshot_and_settle_gen_invalidation",
    "publishing_follows_title_order_whatever_ends_first",
    "lanes_pair_only_disjoint_neighbours_and_never_three",
    "lazy_then_fault_then_eager_then_lazy_again",
    "a_block_read_again_soon_gets_longer_windows_up_to_the_most",
]
SHADER = [
    "fog_classifier_patch_spans_and_exit_targets_are_exact",
    "fog_classifier_unsigned_bounds_exclude_padding_and_preserve_list_capacity",
    "a_sum_of_halves_over_the_wave_is_the_consoles_tree_bit_for_bit",
    "a_later_half_wave_exchange_preserves_an_earlier_unread_result",
    "a_sum_of_halves_where_not_every_lane_runs_on_a_wave_of_64",
    "a_wave_or_inside_a_lane_branch_needs_the_branch_wave_wide",
    "console_waves_of_one_group_meet_on_their_own_in_loops_of_their_own",
    "lds_unresolved_dynamic_waw_stays_wave64_by_default_and_lowers_only_with_opt_in",
    "the_builders_prefix_sum_lowers_exactly_on_32_lane_waves",
    "a_ballot_inside_a_wave_wide_branch_of_several_console_waves_stays_refused",
    "wave64_uav_write_then_read_without_lane_reads_or_lds_orders_across_halves",
    "wave64_uav_order_negative_controls_and_divergent_safety",
    "exact64_values",
    "stirling_optional_proof_budget_exhaustion_is_conservative",
    "lds_accesses_after_the_last_plain_write_need_no_meeting",
    "half_meet_orders_a_128_thread_lds_region",
    "divergent_broadcast_quad_read_is_guarded",
]
# These tests consume external game shader captures, not repository fixtures.
SHADER_CAPTURE = ["one_half_lds_runs_hold", "free_guards_are_exact"]


def run_group(root, package, features, names, output, captures=False):
    env = os.environ.copy()
    env.update(CARGO_PROFILE_RELEASE_LTO="false", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="16",
               CARGO_PROFILE_RELEASE_DEBUG="0", CARGO_PROFILE_RELEASE_OPT_LEVEL="2",
               CARGO_BUILD_JOBS="2")
    report = {"package": package, "profile": "release-opt2-no-lto", "tests": []}
    output.mkdir(parents=True, exist_ok=True)
    def save():
        (output / "summary.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    if package == "darner-shader" and not captures:
        report["external_fixture_tests"] = [
            {"name": name, "status": "NOT_RUN_EXTERNAL_FIXTURES",
             "reason": "Requires KEEP_OLD_DIR with captured .compute.cdxil shaders; use --group shader-capture"}
            for name in SHADER_CAPTURE
        ]
        for row in report["external_fixture_tests"]:
            print(f"{package}::{row['name']}: {row['status']}", flush=True)
    if captures:
        fixture_dir = env.get("KEEP_OLD_DIR")
        if not fixture_dir or not Path(fixture_dir).is_dir():
            raise ValueError("shader-capture requires KEEP_OLD_DIR pointing to actual captured shader files")
        env["KEEP_OLD_DIR"] = str(Path(fixture_dir).resolve())
        hashes = env.get("KEEP_OLD_HASHES", "191ecaed66eea3b1,ab5455fc6abb804f,65de113e23fa4fdd,b8f3f7979d6bbc50")
        requested = [h.strip() for h in hashes.split(",") if h.strip()]
        if not requested or any(not (Path(env["KEEP_OLD_DIR"]) / (h + ".compute.cdxil")).is_file() for h in requested):
            raise ValueError("shader-capture requires every requested shader fixture")
        env["KEEP_OLD_HASHES"] = ",".join(requested)
        if int(env.get("KEEP_OLD_SEEDS", "24")) <= 0:
            raise ValueError("KEEP_OLD_SEEDS must be positive")
    save()
    cmd = ["cargo", "+stable", "test", "--release", "--locked", "--target",
           "x86_64-pc-windows-msvc", "-p", package, "--features", features, "--lib",
           "--no-run", "--message-format=json"]
    start = time.perf_counter()
    result = subprocess.run(cmd, cwd=root, text=True, stdout=subprocess.PIPE, env=env)
    report["compile_seconds"] = time.perf_counter() - start
    report["compile_exit"] = result.returncode
    save()
    (output / "compiler.jsonl").write_text(result.stdout, encoding="utf-8")
    executables = []
    for line in result.stdout.splitlines():
        try:
            data = json.loads(line)
        except ValueError:
            continue
        if data.get("reason") == "compiler-message" and result.returncode:
            print(data.get("message", {}).get("rendered") or "", flush=True)
        if (data.get("reason") == "compiler-artifact" and data.get("executable")
                and data.get("profile", {}).get("test")
                and data.get("target", {}).get("name") == package.replace("-", "_")):
            executables.append(data["executable"])
    result.check_returncode()
    if len(executables) != 1:
        raise RuntimeError(f"Expected one {package} test target, got {executables}")
    exe = str((root / executables[0]).resolve())
    listed = subprocess.run([exe, "--list"], cwd=root, check=True, text=True,
                            stdout=subprocess.PIPE).stdout
    tests = [line.removesuffix(": test") for line in listed.splitlines() if line.endswith(": test")]
    (output / "available-tests.txt").write_text(listed, encoding="utf-8")
    for name in names:
        matches = [t for t in tests if t.rsplit("::",1)[-1] == name]
        if len(matches) != 1:
            report["tests"].append({"name": name, "status": "MISSING", "matches": matches})
            save()
            continue
        start = time.perf_counter()
        try:
            invocation = [exe, matches[0], "--exact", "--nocapture", "--test-threads=1"]
            if captures:
                invocation.append("--ignored")
            p = subprocess.run(invocation, cwd=root, text=True, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, env=env, timeout=1800 if captures else 180)
            log = p.stdout
            status = "PASS" if p.returncode == 0 and "1 passed; 0 failed" in log else "FAIL"
            if status == "PASS" and any(s in log.lower() for s in
                    ("skipped", "no host gpu", "no host descriptor", "no d3d12 device")):
                status = "SKIP_REPORTED"
            # These upstream tests can return early without printing when no host exists.
            if status == "PASS" and name in (
                    "remapped_memory_makes_its_texture_slots_due",
                    "dynamic_slots_are_held_until_released",
                    "dynamic_slots_are_given_back_only_to_the_heap_that_took_them",
                    "releasing_dynamic_slots_removes_only_their_resource_owners"):
                status = "HOST_DEPENDENT_UNVERIFIED"
        except subprocess.TimeoutExpired as e:
            log = (e.stdout or b"")
            if isinstance(log, bytes):
                log = log.decode(errors="replace")
            status = "TIMEOUT"
        (output / (name + ".txt")).write_text(log, encoding="utf-8")
        print(f"{package}::{name}: {status}\n{log}", flush=True)
        report["tests"].append({"name": name, "status": status,
                                "wall_seconds": time.perf_counter()-start})
        save()
    counts = {s: sum(t["status"] == s for t in report["tests"])
              for s in ("PASS","FAIL","MISSING","TIMEOUT","SKIP_REPORTED","HOST_DEPENDENT_UNVERIFIED")}
    print(f"{package}: {counts}", flush=True)
    if counts["FAIL"] or counts["MISSING"] or counts["TIMEOUT"]:
        raise SystemExit(1)

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("runtime", type=Path)
    p.add_argument("--group", choices=["gpu","shader","shader-capture"], required=True)
    p.add_argument("--output", type=Path, required=True)
    args = p.parse_args()
    package, features, names = ("darner-gpu","diagnostics",GPU) if args.group == "gpu" else ("darner-shader","host",SHADER_CAPTURE if args.group == "shader-capture" else SHADER)
    run_group(args.runtime.resolve(),package,features,names,args.output.resolve(), captures=args.group == "shader-capture")

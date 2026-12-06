"""Execute named tests against the pinned, patched runtime; fail on missing tests."""
import argparse
import json
import subprocess
from pathlib import Path

GPU = [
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
]
SHADER = [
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
]
def checked(cmd, cwd, **kw):
    return subprocess.run(cmd, cwd=cwd, check=True, text=True, **kw)

def run_group(root, package, features, names):
    command = ["cargo", "+stable", "test", "--release", "--locked", "--target",
               "x86_64-pc-windows-msvc", "-p", package, "--features", features, "--lib",
               "--no-run", "--message-format=json"]
    result = checked(command, root, stdout=subprocess.PIPE)
    executables = []
    for line in result.stdout.splitlines():
        try:
            data = json.loads(line)
        except ValueError:
            continue
        if (data.get("reason") == "compiler-artifact" and data.get("executable")
                and data.get("profile", {}).get("test")
                and data.get("target", {}).get("name") == package.replace("-", "_")):
            executables.append(data["executable"])
    if len(executables) != 1:
        raise RuntimeError(f"Expected one {package} test executable, got {executables}")
    exe = str(Path(executables[0]).resolve())
    listed = checked([exe, "--list"], root, stdout=subprocess.PIPE).stdout
    tests = [line.removesuffix(": test") for line in listed.splitlines() if line.endswith(": test")]
    for name in names:
        matches = [t for t in tests if t.rsplit("::",1)[-1] == name]
        if len(matches) != 1:
            raise RuntimeError(f"{package}: expected exactly one test named {name}, got {matches}")
        output = checked([exe, matches[0], "--exact", "--nocapture", "--test-threads=1"], root,
                         stdout=subprocess.PIPE).stdout
        print(output, flush=True)
        if "1 passed; 0 failed" not in output:
            raise RuntimeError(f"{matches[0]} did not pass one test")
    print(f"{package}: {len(names)} selected tests passed", flush=True)

if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("runtime", type=Path)
    args = p.parse_args()
    root = args.runtime.resolve()
    run_group(root, "darner-gpu", "diagnostics", GPU)
    run_group(root, "darner-shader", "host", SHADER)

# CPU acceptance

The same game executable now accepts the diagnostic environment setting STIRLING_TRANSFER_MODE=legacy; unset means compact by default. No guest shader cache/ABI change is required between these runs. Use equivalent warm-cache gameplay, not menus or startup. The normal log records total user+kernel process CPU milliseconds per frame, elapsed sample time and draw count; startup's first incomplete window is omitted. These are cumulative thread CPU times (a frame may consume more CPU milliseconds than elapsed time).

Compare route-trimmed logs using:
    python tests/compare_cpu.py legacy.log compact.log

The default provisional acceptance threshold is at least 15% reduction in total process CPU ms/frame, with no more than 5% FPS regression, at least 90 heavy samples in each capture and mean draw counts within 5%. This is a workload sanity check, not proof of identical route or visual correctness; explicitly inspect rendering, errors, memory and tail latency. A failed criterion is a failure to demonstrate a viable improvement, not a reason to change the baseline. This comparison isolates the packet format only, not the entire independent renderer.

The portable encoder benchmark uses 262117 exact ranges averaging 32 bytes. Its CPU timings are reported for diagnosis, not used as a shared-runner performance gate. It models encoding, not a live title.

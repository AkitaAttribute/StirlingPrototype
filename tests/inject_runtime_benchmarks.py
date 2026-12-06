"""Inject test-only benchmarks into the actual pinned source modules."""
import sys
from pathlib import Path
PATCHES = [
  [
    "crates/darner-gpu/src/descriptor/host.rs",
    "    #[test]\n    fn due_ordered_truncation_matches_full_sort() {",
    "    #[test]\n    fn stirling_texture_queue_scaling() {\n        use std::time::Instant;\n        for n in [5091u32,14434,33855] {\n            for iteration in 0..6 {\n                let mut queue = TextureQueue::default();\n                let start = Instant::now();\n                for i in 0..n { queue.written(100+i, 1, 0, false); }\n                let insert_ms = start.elapsed().as_secs_f64()*1000.0;\n                for i in (0..n).step_by(7) { queue.written(100+i,2,0,false); }\n                let mut expected: Vec<_> = queue.entries.iter().map(|e|(e.index,e.write)).collect();\n                expected.sort_unstable_by_key(|e|std::cmp::Reverse(e.1));\n                for max in [128usize,1024,n as usize] {\n                    let start = Instant::now();\n                    let (got, _) = queue.due_and_census(20).0.ordered(max);\n                    let elapsed = start.elapsed().as_secs_f64()*1000.0;\n                    let (mut first,mut last)=(0,expected.len());\n                    let mut oracle=Vec::new();\n                    while first<last && oracle.len()<max {\n                        oracle.push(expected[first]);first+=1;\n                        if first<last && oracle.len()<max {last-=1;oracle.push(expected[last]);}\n                    }\n                    assert_eq!(got,oracle);\n                    println!(\"runtime_bench=texture_queue resources={n} selected={} iteration={iteration} insert_ms={insert_ms:.6} elapsed_ms={elapsed:.6}\",got.len());\n                }\n            }\n        }\n    }\n\n"
  ],
  [
    "crates/darner-gpu/src/shadow.rs",
    "    #[test]\n    fn push_dirty_runs_coalesces_adjacent_and_overlapping_ranges() {",
    "    #[test]\n    fn stirling_dirty_range_scaling() {\n        use std::time::Instant;\n        for n in [41760usize, 63388, 98293] {\n            for pattern in [\"fragmented\", \"overlapping\"] {\n                let input: Vec<(usize, usize)> = (0..n).rev().map(|i| {\n                    let start = i * if pattern == \"fragmented\" { 8192 } else { 2048 };\n                    (start, start + 4096)\n                }).collect();\n                let want_count = if pattern == \"fragmented\" { n } else { 1 };\n                let want_bytes = if pattern == \"fragmented\" { n * 4096 } else { (n-1)*2048+4096 };\n                for iteration in 0..6 {\n                    let data = input.clone();\n                    let start = Instant::now();\n                    let merged = joined(std::hint::black_box(data));\n                    let elapsed = start.elapsed().as_secs_f64()*1000.0;\n                    assert_eq!(merged.len(), want_count);\n                    assert_eq!(merged.iter().map(|&(a,b)| b-a).sum::<usize>(), want_bytes);\n                    assert!(merged.windows(2).all(|w| w[0].1 < w[1].0));\n                    println!(\"runtime_bench=dirty_ranges pattern={pattern} inputs={n} iteration={iteration} output_ranges={} bytes={want_bytes} elapsed_ms={elapsed:.6}\", merged.len());\n                }\n            }\n        }\n    }\n\n"
  ]
]
root=Path(sys.argv[1])
for name, anchor, code in PATCHES:
    path=root/name
    source=path.read_text(encoding="utf-8")
    if source.count(anchor)!=1:
        raise RuntimeError("unexpected source anchor: "+name)
    path.write_text(source.replace(anchor,code+anchor),encoding="utf-8")

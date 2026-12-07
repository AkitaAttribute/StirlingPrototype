
    #[test]
    fn stirling_gpu_prediction_recovers_live_indirect_mismatches() {
        let mut warp = WarpHarness::new().expect("WARP required for recovery differential");
        let baseline = make_from(&warp.device, batch::SOURCE).expect("baseline indirect shader");
        let recovery = make_from(&warp.device, batch::RECOVERY_SOURCE).expect("GPU recovery shader");
        // Distinct payloads with matching dimensions, changed dimensions,
        // mixed kinds, an incomplete final group and oversized input.
        let records: Vec<(u32, [u32; 5])> = (0..70u32).map(|i| {
            match i % 7 {
                0 => (0, [3, 2, i, i+100, 0]),
                1 => (0, [3, 2, i, i+100, 0]),
                2 => (0, [4, 1, i, i+100, 0]),
                3 => (1, [2, 3, i, i+100, 9]),
                4 => (2, [1, 2, 3, 0, 0]),
                5 => (10, [2, u32::MAX, u32::MAX, 0, 0]),
                _ => (0, [u32::MAX, u32::MAX, i, i+100, 0]),
            }
        }).collect();
        let mut results = Vec::new();
        for pass in [&baseline, &recovery] {
            let (src, src_ptr, src_gpu) = warp.shared_buffer(64 << 10);
            let (budget, budget_ptr, budget_gpu) = warp.shared_buffer(256);
            let (back, back_ptr, _) = warp.shared_buffer(4096);
            let (_table, table_ptr, table_gpu) = warp.shared_buffer(batch::TABLE);
            let dst = warp.default_uav(64 << 10);
            unsafe {
                std::ptr::write_bytes(budget_ptr, 0, 256);
                for (i, (_, record)) in records.iter().enumerate() {
                    for (w, value) in record.iter().enumerate() {
                        src_ptr.cast::<u32>().add(i*8+w).write_volatile(*value);
                    }
                }
            }
            let mut table = unsafe { batch::Table::new(table_ptr, 0, [1,0,0,0]) };
            for (i, (kind, _)) in records.iter().enumerate() {
                assert_eq!(table.place(1, i as u64 * 32, *kind), Some(i as u64 * u64::from(batch::SLOT)));
            }
            batch::record(pass, &warp.list, (&dst, D3D12_RESOURCE_STATE_COMMON),
                (&budget, budget_gpu), (&[&src], [src_gpu;4]), table_gpu, true);
            unsafe {
                crate::barstat::rb(&warp.list, &[
                    transition(&dst, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COPY_SOURCE),
                ]);
                warp.list.CopyBufferRegion(&back, 0, &dst, 0, records.len() as u64 * 32);
                crate::barstat::rb(&warp.list, &[
                    transition(&dst, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON),
                ]);
            }
            warp.submit_and_wait();
            let output: Vec<Vec<u32>> = records.iter().enumerate().map(|(i,(kind,_))| {
                (0..batch::words(*kind).unwrap() as usize).map(|w| unsafe {
                    back_ptr.cast::<u32>().add(i*8+w).read_volatile()
                }).collect()
            }).collect();
            let notes: Vec<u32> = (0..7).map(|i| unsafe { budget_ptr.cast::<u32>().add(i).read_volatile() }).collect();
            results.push((output,notes));
        }
        assert_eq!(results[0].0, results[1].0, "recovery must preserve every live record word");
        assert_eq!(&results[0].1[..5], &results[1].1[..5], "budget and existing diagnostics must agree");
        assert!(results[1].1[5] > 0, "test must actually exercise reuse");
        assert!(results[1].1[6] > 0, "test must actually exercise GPU repair");
        assert_eq!(results[1].1[5]+results[1].1[6], 68, "two group seeds excluded");
        println!("GPU prediction: {} reused, {} repaired, 70 exact output records", results[1].1[5], results[1].1[6]);
    }


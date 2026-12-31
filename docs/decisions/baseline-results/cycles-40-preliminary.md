## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: 2f801260124824160720556158da0505927a48f3374dbd45fe463c3dafdba161, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.8 | 3.8 | 3.8 | 3.8 |
| complete_list_ms | 330.2 | 330.2 | 330.2 | 330.2 |
| snapshot_ready_ms | 332.0 | 332.0 | 332.0 | 332.0 |
| first_render_ms | 348.2 | 348.2 | 348.2 | 348.2 |
| rss_ready_kib | 100240 | 100240 | 100240 | 100240 |
| rss_loaded_kib | 135792 | 135792 | 135792 | 135792 |
| cpu_idle_percent | 0.1 | 0.1 | 0.1 | 0.1 |
| cpu_churn_percent | 25.9 | 25.9 | 25.9 | 25.9 |
| events_per_second | 100.1 | 100.1 | 100.1 | 100.1 |
| rss_churned_kib | 141776 | 141776 | 141776 | 141776 |
| rss_cycle_01_kib | 143392 | 143392 | 143392 | 143392 |
| rss_cycle_02_kib | 144688 | 144688 | 144688 | 144688 |
| rss_cycle_03_kib | 144768 | 144768 | 144768 | 144768 |
| rss_cycle_04_kib | 144896 | 144896 | 144896 | 144896 |
| rss_cycle_05_kib | 144944 | 144944 | 144944 | 144944 |
| rss_cycle_06_kib | 144944 | 144944 | 144944 | 144944 |
| rss_cycle_07_kib | 144960 | 144960 | 144960 | 144960 |
| rss_cycle_08_kib | 144976 | 144976 | 144976 | 144976 |
| rss_cycle_09_kib | 144976 | 144976 | 144976 | 144976 |
| rss_cycle_10_kib | 145024 | 145024 | 145024 | 145024 |
| rss_cycle_11_kib | 145040 | 145040 | 145040 | 145040 |
| rss_cycle_12_kib | 145040 | 145040 | 145040 | 145040 |
| rss_cycle_13_kib | 145040 | 145040 | 145040 | 145040 |
| rss_cycle_14_kib | 145056 | 145056 | 145056 | 145056 |
| rss_cycle_15_kib | 145056 | 145056 | 145056 | 145056 |
| rss_cycle_16_kib | 145088 | 145088 | 145088 | 145088 |
| rss_cycle_17_kib | 145088 | 145088 | 145088 | 145088 |
| rss_cycle_18_kib | 145088 | 145088 | 145088 | 145088 |
| rss_cycle_19_kib | 145088 | 145088 | 145088 | 145088 |
| rss_cycle_20_kib | 145104 | 145104 | 145104 | 145104 |
| rss_cycle_21_kib | 145104 | 145104 | 145104 | 145104 |
| rss_cycle_22_kib | 145104 | 145104 | 145104 | 145104 |
| rss_cycle_23_kib | 145104 | 145104 | 145104 | 145104 |
| rss_cycle_24_kib | 145104 | 145104 | 145104 | 145104 |
| rss_cycle_25_kib | 145136 | 145136 | 145136 | 145136 |
| rss_cycle_26_kib | 145136 | 145136 | 145136 | 145136 |
| rss_cycle_27_kib | 145136 | 145136 | 145136 | 145136 |
| rss_cycle_28_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_29_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_30_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_31_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_32_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_33_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_34_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_35_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_36_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_37_kib | 145152 | 145152 | 145152 | 145152 |
| rss_cycle_38_kib | 145168 | 145168 | 145168 | 145168 |
| rss_cycle_39_kib | 145168 | 145168 | 145168 | 145168 |
| rss_cycle_40_kib | 145168 | 145168 | 145168 | 145168 |
| requests | 4227.0 | 4227.0 | 4227.0 | 4227.0 |
| list_kib | 82610 | 82610 | 82610 | 82610 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 100.0 | 100.0 | 100.0 | 100.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 145344 | 145344 | 145344 | 145344 |
| peak_footprint_kib | 152529 | 152529 | 152529 | 152529 |



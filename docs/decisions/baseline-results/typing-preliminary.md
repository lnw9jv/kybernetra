## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: b0189651ca5d7c2422f161dd487db3d289580ac4c6c8899615c69b3611434d69, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one-varied app/all-varied
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.9 | 3.9 | 3.9 | 3.9 |
| complete_list_ms | 381.0 | 381.0 | 381.0 | 381.0 |
| snapshot_ready_ms | 383.0 | 383.0 | 383.0 | 383.0 |
| first_render_ms | 392.1 | 392.1 | 392.1 | 392.1 |
| rss_ready_kib | 100032 | 100032 | 100032 | 100032 |
| rss_loaded_kib | 136352 | 136352 | 136352 | 136352 |
| rss_plain_idle_kib | 140512 | 140512 | 140512 | 140512 |
| rss_sorted_idle_kib | 143072 | 143072 | 143072 | 143072 |
| rss_plain_churn_kib | 152192 | 152192 | 152192 | 152192 |
| rss_sorted_churn_kib | 152928 | 152928 | 152928 | 152928 |
| requests | 107.0 | 107.0 | 107.0 | 107.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 151.0 | 151.0 | 151.0 | 151.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 153024 | 153024 | 153024 | 153024 |
| peak_footprint_kib | 166305 | 166305 | 166305 | 166305 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.7 | 22.5 | 30.3 | 100.0% |
| type-sorted-idle | 60 | 60 | 15.2 | 24.7 | 37.8 | 100.0% |
| type-plain-churn | 60 | 60 | 17.5 | 40.8 | 46.6 | 100.0% |
| type-sorted-churn | 60 | 60 | 17.4 | 38.3 | 48.0 | 100.0% |

### app/all-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.8 | 3.8 | 3.8 | 3.8 |
| complete_list_ms | 344.8 | 344.8 | 344.8 | 344.8 |
| snapshot_ready_ms | 346.5 | 346.5 | 346.5 | 346.5 |
| first_render_ms | 362.9 | 362.9 | 362.9 | 362.9 |
| rss_ready_kib | 100512 | 100512 | 100512 | 100512 |
| rss_loaded_kib | 135872 | 135872 | 135872 | 135872 |
| rss_plain_idle_kib | 144080 | 144080 | 144080 | 144080 |
| rss_sorted_idle_kib | 144672 | 144672 | 144672 | 144672 |
| rss_plain_churn_kib | 150848 | 150848 | 150848 | 150848 |
| rss_sorted_churn_kib | 153392 | 153392 | 153392 | 153392 |
| requests | 109.0 | 109.0 | 109.0 | 109.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 150.0 | 150.0 | 150.0 | 150.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 153488 | 153488 | 153488 | 153488 |
| peak_footprint_kib | 166353 | 166353 | 166353 | 166353 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 13.2 | 22.7 | 33.8 | 100.0% |
| type-sorted-idle | 60 | 60 | 17.8 | 25.3 | 44.9 | 100.0% |
| type-plain-churn | 60 | 60 | 19.4 | 39.3 | 53.1 | 100.0% |
| type-sorted-churn | 60 | 60 | 18.4 | 36.9 | 48.2 | 100.0% |


## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: b0189651ca5d7c2422f161dd487db3d289580ac4c6c8899615c69b3611434d69, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one-varied app/all-varied
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 4.1 | 4.1 | 4.1 | 4.1 |
| complete_list_ms | 331.9 | 331.9 | 331.9 | 331.9 |
| snapshot_ready_ms | 333.3 | 333.3 | 333.3 | 333.3 |
| first_render_ms | 345.5 | 345.5 | 345.5 | 345.5 |
| rss_ready_kib | 100000 | 100000 | 100000 | 100000 |
| rss_loaded_kib | 135424 | 135424 | 135424 | 135424 |
| rss_plain_idle_kib | 141408 | 141408 | 141408 | 141408 |
| rss_sorted_idle_kib | 143440 | 143440 | 143440 | 143440 |
| rss_plain_churn_kib | 151120 | 151120 | 151120 | 151120 |
| rss_sorted_churn_kib | 151328 | 151328 | 151328 | 151328 |
| requests | 107.0 | 107.0 | 107.0 | 107.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 152.0 | 152.0 | 152.0 | 152.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 152352 | 152352 | 152352 | 152352 |
| peak_footprint_kib | 165265 | 165265 | 165265 | 165265 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.1 | 23.9 | 29.8 | 100.0% |
| type-sorted-idle | 60 | 60 | 16.8 | 24.7 | 47.5 | 100.0% |
| type-plain-churn | 60 | 60 | 17.3 | 35.4 | 41.0 | 100.0% |
| type-sorted-churn | 60 | 60 | 19.1 | 37.5 | 59.3 | 100.0% |

### app/all-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.7 | 3.7 | 3.7 | 3.7 |
| complete_list_ms | 351.3 | 351.3 | 351.3 | 351.3 |
| snapshot_ready_ms | 353.1 | 353.1 | 353.1 | 353.1 |
| first_render_ms | 367.6 | 367.6 | 367.6 | 367.6 |
| rss_ready_kib | 100480 | 100480 | 100480 | 100480 |
| rss_loaded_kib | 136496 | 136496 | 136496 | 136496 |
| rss_plain_idle_kib | 144240 | 144240 | 144240 | 144240 |
| rss_sorted_idle_kib | 145056 | 145056 | 145056 | 145056 |
| rss_plain_churn_kib | 150272 | 150272 | 150272 | 150272 |
| rss_sorted_churn_kib | 157696 | 157696 | 157696 | 157696 |
| requests | 109.0 | 109.0 | 109.0 | 109.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 149.0 | 149.0 | 149.0 | 149.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 157808 | 157808 | 157808 | 157808 |
| peak_footprint_kib | 170577 | 170577 | 170577 | 170577 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 16.0 | 23.2 | 48.4 | 100.0% |
| type-sorted-idle | 60 | 60 | 16.9 | 24.3 | 46.6 | 100.0% |
| type-plain-churn | 60 | 60 | 16.5 | 38.6 | 41.4 | 100.0% |
| type-sorted-churn | 60 | 60 | 17.4 | 35.0 | 48.3 | 100.0% |


## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: b0189651ca5d7c2422f161dd487db3d289580ac4c6c8899615c69b3611434d69, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one-varied app/all-varied
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 5.3 | 5.3 | 5.3 | 5.3 |
| complete_list_ms | 427.2 | 427.2 | 427.2 | 427.2 |
| snapshot_ready_ms | 429.0 | 429.0 | 429.0 | 429.0 |
| first_render_ms | 438.1 | 438.1 | 438.1 | 438.1 |
| rss_ready_kib | 100272 | 100272 | 100272 | 100272 |
| rss_loaded_kib | 136624 | 136624 | 136624 | 136624 |
| rss_plain_idle_kib | 141344 | 141344 | 141344 | 141344 |
| rss_sorted_idle_kib | 143840 | 143840 | 143840 | 143840 |
| rss_plain_churn_kib | 149440 | 149440 | 149440 | 149440 |
| rss_sorted_churn_kib | 151936 | 151936 | 151936 | 151936 |
| requests | 107.0 | 107.0 | 107.0 | 107.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 150.0 | 150.0 | 150.0 | 150.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 152032 | 152032 | 152032 | 152032 |
| peak_footprint_kib | 164929 | 164929 | 164929 | 164929 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.6 | 22.7 | 24.7 | 100.0% |
| type-sorted-idle | 60 | 60 | 15.7 | 24.7 | 35.1 | 100.0% |
| type-plain-churn | 60 | 60 | 14.6 | 31.2 | 36.5 | 100.0% |
| type-sorted-churn | 60 | 60 | 18.2 | 39.4 | 47.3 | 100.0% |

### app/all-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.6 | 3.6 | 3.6 | 3.6 |
| complete_list_ms | 331.8 | 331.8 | 331.8 | 331.8 |
| snapshot_ready_ms | 333.2 | 333.2 | 333.2 | 333.2 |
| first_render_ms | 337.8 | 337.8 | 337.8 | 337.8 |
| rss_ready_kib | 100432 | 100432 | 100432 | 100432 |
| rss_loaded_kib | 134288 | 134288 | 134288 | 134288 |
| rss_plain_idle_kib | 143280 | 143280 | 143280 | 143280 |
| rss_sorted_idle_kib | 144896 | 144896 | 144896 | 144896 |
| rss_plain_churn_kib | 149120 | 149120 | 149120 | 149120 |
| rss_sorted_churn_kib | 151520 | 151520 | 151520 | 151520 |
| requests | 109.0 | 109.0 | 109.0 | 109.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 148.0 | 148.0 | 148.0 | 148.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 151616 | 151616 | 151616 | 151616 |
| peak_footprint_kib | 164465 | 164465 | 164465 | 164465 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 17.8 | 23.6 | 45.9 | 100.0% |
| type-sorted-idle | 60 | 60 | 15.0 | 22.6 | 46.3 | 100.0% |
| type-plain-churn | 60 | 60 | 17.9 | 35.4 | 49.1 | 100.0% |
| type-sorted-churn | 60 | 60 | 17.4 | 37.0 | 45.8 | 100.0% |


## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: b0189651ca5d7c2422f161dd487db3d289580ac4c6c8899615c69b3611434d69, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one-varied app/all-varied
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.9 | 3.9 | 3.9 | 3.9 |
| complete_list_ms | 335.0 | 335.0 | 335.0 | 335.0 |
| snapshot_ready_ms | 336.6 | 336.6 | 336.6 | 336.6 |
| first_render_ms | 346.1 | 346.1 | 346.1 | 346.1 |
| rss_ready_kib | 99952 | 99952 | 99952 | 99952 |
| rss_loaded_kib | 135472 | 135472 | 135472 | 135472 |
| rss_plain_idle_kib | 141360 | 141360 | 141360 | 141360 |
| rss_sorted_idle_kib | 144128 | 144128 | 144128 | 144128 |
| rss_plain_churn_kib | 151968 | 151968 | 151968 | 151968 |
| rss_sorted_churn_kib | 152816 | 152816 | 152816 | 152816 |
| requests | 107.0 | 107.0 | 107.0 | 107.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 152.0 | 152.0 | 152.0 | 152.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 152912 | 152912 | 152912 | 152912 |
| peak_footprint_kib | 165761 | 165761 | 165761 | 165761 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.2 | 24.0 | 35.3 | 100.0% |
| type-sorted-idle | 60 | 60 | 16.8 | 23.9 | 46.0 | 100.0% |
| type-plain-churn | 60 | 60 | 15.8 | 37.2 | 46.1 | 100.0% |
| type-sorted-churn | 60 | 60 | 17.5 | 36.9 | 42.6 | 100.0% |

### app/all-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 4.4 | 4.4 | 4.4 | 4.4 |
| complete_list_ms | 325.7 | 325.7 | 325.7 | 325.7 |
| snapshot_ready_ms | 327.1 | 327.1 | 327.1 | 327.1 |
| first_render_ms | 337.9 | 337.9 | 337.9 | 337.9 |
| rss_ready_kib | 100816 | 100816 | 100816 | 100816 |
| rss_loaded_kib | 136560 | 136560 | 136560 | 136560 |
| rss_plain_idle_kib | 144144 | 144144 | 144144 | 144144 |
| rss_sorted_idle_kib | 145856 | 145856 | 145856 | 145856 |
| rss_plain_churn_kib | 152160 | 152160 | 152160 | 152160 |
| rss_sorted_churn_kib | 154080 | 154080 | 154080 | 154080 |
| requests | 109.0 | 109.0 | 109.0 | 109.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 153.0 | 153.0 | 153.0 | 153.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 154176 | 154176 | 154176 | 154176 |
| peak_footprint_kib | 176961 | 176961 | 176961 | 176961 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.9 | 24.4 | 27.7 | 100.0% |
| type-sorted-idle | 60 | 60 | 17.6 | 25.2 | 47.4 | 100.0% |
| type-plain-churn | 60 | 60 | 15.4 | 23.1 | 38.1 | 100.0% |
| type-sorted-churn | 60 | 60 | 15.3 | 22.9 | 39.3 | 100.0% |


## Baseline run

**Preliminary: one sample each, without a warm-up. Not evidence.**

- Machine: Mac16,13, Apple M4, 24 GiB, macOS 27.3.1 (26C91), display 5120 x 2880 (5K/UHD+ - Ultra High Definition Plus), 2880 x 1864 Retina
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), profile release
- Commit: b0189651ca5d7c2422f161dd487db3d289580ac4c6c8899615c69b3611434d69, dirty, fixture revision 1
- Command: baseline_run --preliminary app/one-varied app/all-varied
- One fresh client

Everything answers over loopback. The 100 pages of a list are asked for one after the other, so a cluster 30 ms away adds about 3 s to them.

### app/one-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.6 | 3.6 | 3.6 | 3.6 |
| complete_list_ms | 331.7 | 331.7 | 331.7 | 331.7 |
| snapshot_ready_ms | 333.0 | 333.0 | 333.0 | 333.0 |
| first_render_ms | 341.7 | 341.7 | 341.7 | 341.7 |
| rss_ready_kib | 100224 | 100224 | 100224 | 100224 |
| rss_loaded_kib | 136096 | 136096 | 136096 | 136096 |
| rss_plain_idle_kib | 142128 | 142128 | 142128 | 142128 |
| rss_sorted_idle_kib | 145104 | 145104 | 145104 | 145104 |
| rss_plain_churn_kib | 152192 | 152192 | 152192 | 152192 |
| rss_sorted_churn_kib | 154336 | 154336 | 154336 | 154336 |
| requests | 107.0 | 107.0 | 107.0 | 107.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 148.0 | 148.0 | 148.0 | 148.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 154736 | 154736 | 154736 | 154736 |
| peak_footprint_kib | 167409 | 167409 | 167409 | 167409 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 15.6 | 24.1 | 25.3 | 100.0% |
| type-sorted-idle | 60 | 60 | 13.7 | 22.1 | 48.5 | 100.0% |
| type-plain-churn | 60 | 60 | 14.5 | 21.9 | 40.3 | 100.0% |
| type-sorted-churn | 60 | 60 | 16.2 | 36.4 | 50.1 | 100.0% |

### app/all-varied

| Metric | 1 | median | min | max |
|---|---:|---:|---:|---:|
| first_response_ms | 3.8 | 3.8 | 3.8 | 3.8 |
| complete_list_ms | 349.3 | 349.3 | 349.3 | 349.3 |
| snapshot_ready_ms | 351.1 | 351.1 | 351.1 | 351.1 |
| first_render_ms | 354.7 | 354.7 | 354.7 | 354.7 |
| rss_ready_kib | 100624 | 100624 | 100624 | 100624 |
| rss_loaded_kib | 136912 | 136912 | 136912 | 136912 |
| rss_plain_idle_kib | 144528 | 144528 | 144528 | 144528 |
| rss_sorted_idle_kib | 145488 | 145488 | 145488 | 145488 |
| rss_plain_churn_kib | 152256 | 152256 | 152256 | 152256 |
| rss_sorted_churn_kib | 154608 | 154608 | 154608 | 154608 |
| requests | 109.0 | 109.0 | 109.0 | 109.0 |
| list_kib | 82508 | 82508 | 82508 | 82508 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 147.0 | 147.0 | 147.0 | 147.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 154704 | 154704 | 154704 | 154704 |
| peak_footprint_kib | 180401 | 180401 | 180401 | 180401 |

| Keys | pressed | painted | p50 ms | p95 ms | max ms | within 100 ms |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 60 | 60 | 18.4 | 25.4 | 46.3 | 100.0% |
| type-sorted-idle | 60 | 60 | 18.5 | 25.7 | 46.4 | 100.0% |
| type-plain-churn | 60 | 60 | 17.6 | 36.3 | 39.3 | 100.0% |
| type-sorted-churn | 60 | 60 | 18.4 | 36.8 | 47.1 | 100.0% |



# Medians of M6.0, M6.2 and M6.3

Each median uses five samples after warm-up. Differences use printed precision and percentage points for CPU. See the [procedure](../performance-baseline.md).

[Excluded attempt](current-2.md) lost window visibility during app/all warm-up and samples 1, 2, 3 and 5. The entire batch was repeated.

## 620df67 with harness 037bc07

[Raw A](old-1.md) · [Raw B](old-2.md)

### app/one

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.7 | 3.4 | -0.3 |
| complete_list_ms | 329.3 | 323.2 | -6.1 |
| snapshot_ready_ms | 330.8 | 324.6 | -6.2 |
| first_render_ms | 342.0 | 333.0 | -9.0 |
| rss_ready_kib | 99312 | 99360 | 48 |
| rss_loaded_kib | 124912 | 125328 | 416 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 20.1 | 19.7 | -0.4 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 130224 | 130736 | 512 |
| rss_cycle_01_kib | 131824 | 132752 | 928 |
| rss_cycle_02_kib | 131856 | 133072 | 1216 |
| rss_cycle_03_kib | 131888 | 133088 | 1200 |
| rss_cycle_04_kib | 132256 | 133088 | 832 |
| rss_cycle_05_kib | 132256 | 133136 | 880 |
| rss_cycle_06_kib | 132256 | 133136 | 880 |
| rss_cycle_07_kib | 132368 | 133136 | 768 |
| rss_cycle_08_kib | 132400 | 133136 | 736 |
| rss_cycle_09_kib | 132432 | 133152 | 720 |
| rss_cycle_10_kib | 132432 | 133152 | 720 |
| requests | 1137.0 | 1137.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 101.0 | 101.0 | 0.0 |
| frames | 101.0 | 100.0 | -1.0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 132624 | 133344 | 720 |
| peak_footprint_kib | 151009 | 144929 | -6080 |

### backend/all

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.3 | 3.1 | -0.2 |
| complete_list_ms | 283.7 | 283.8 | 0.1 |
| snapshot_ready_ms | 285.0 | 285.1 | 0.1 |
| rss_ready_kib | 9968 | 9936 | -32 |
| rss_loaded_kib | 32736 | 32944 | 208 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 14.4 | 13.5 | -0.9 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 38576 | 38672 | 96 |
| rss_cycle_01_kib | 38864 | 38912 | 48 |
| rss_cycle_02_kib | 39088 | 38928 | -160 |
| rss_cycle_03_kib | 39264 | 38944 | -320 |
| rss_cycle_04_kib | 39280 | 38992 | -288 |
| rss_cycle_05_kib | 39328 | 39216 | -112 |
| rss_cycle_06_kib | 39360 | 39232 | -128 |
| rss_cycle_07_kib | 39392 | 39264 | -128 |
| rss_cycle_08_kib | 39408 | 39264 | -144 |
| rss_cycle_09_kib | 39440 | 39280 | -160 |
| rss_cycle_10_kib | 39776 | 39296 | -480 |
| requests | 1135.0 | 1135.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 101.0 | 101.0 | 0.0 |
| peak_rss_kib | 39888 | 39408 | -480 |
| peak_footprint_kib | 30512 | 30496 | -16 |

### app/discovery

| Metric | A | B | B − A |
|---|---:|---:|---:|
| discovery_ms | 2.9 | 2.5 | -0.4 |
| rss_ready_kib | 94816 | 94848 | 32 |
| rss_loaded_kib | 102752 | 102528 | -224 |
| requests | 56.0 | 56.0 | 0.0 |
| list_kib | 0 | 0 | 0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 103072 | 102960 | -112 |
| peak_footprint_kib | 145329 | 145217 | -112 |

## 6ac971f

[Raw A](current-1.md) · [Raw B](current-3.md)

### app/one

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.4 | 3.4 | 0.0 |
| complete_list_ms | 324.3 | 313.7 | -10.6 |
| snapshot_ready_ms | 325.7 | 315.0 | -10.7 |
| first_render_ms | 340.1 | 333.7 | -6.4 |
| rss_ready_kib | 99680 | 99392 | -288 |
| rss_loaded_kib | 125808 | 124528 | -1280 |
| cpu_idle_percent | 0.0 | 0.2 | 0.2 |
| cpu_churn_percent | 20.1 | 23.1 | 3.0 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 131264 | 132016 | 752 |
| rss_cycle_01_kib | 133408 | 134768 | 1360 |
| rss_cycle_02_kib | 133424 | 134768 | 1344 |
| rss_cycle_03_kib | 134016 | 134768 | 752 |
| rss_cycle_04_kib | 134096 | 134800 | 704 |
| rss_cycle_05_kib | 134128 | 134992 | 864 |
| rss_cycle_06_kib | 134176 | 134992 | 816 |
| rss_cycle_07_kib | 134192 | 135008 | 816 |
| rss_cycle_08_kib | 134192 | 135024 | 832 |
| rss_cycle_09_kib | 134240 | 135456 | 1216 |
| rss_cycle_10_kib | 134288 | 135456 | 1168 |
| requests | 1137.0 | 1137.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 101.0 | 101.0 | 0.0 |
| frames | 100.0 | 101.0 | 1.0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 134576 | 135744 | 1168 |
| peak_footprint_kib | 151937 | 146497 | -5440 |

### backend/all

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.2 | 3.1 | -0.1 |
| complete_list_ms | 279.5 | 284.7 | 5.2 |
| snapshot_ready_ms | 280.7 | 286.2 | 5.5 |
| rss_ready_kib | 9888 | 9856 | -32 |
| rss_loaded_kib | 32800 | 32768 | -32 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 14.4 | 15.6 | 1.2 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 38608 | 38576 | -32 |
| rss_cycle_01_kib | 38912 | 38864 | -48 |
| rss_cycle_02_kib | 38976 | 38928 | -48 |
| rss_cycle_03_kib | 39008 | 38976 | -32 |
| rss_cycle_04_kib | 39248 | 38976 | -272 |
| rss_cycle_05_kib | 39280 | 39072 | -208 |
| rss_cycle_06_kib | 39296 | 39072 | -224 |
| rss_cycle_07_kib | 39296 | 39072 | -224 |
| rss_cycle_08_kib | 39344 | 39088 | -256 |
| rss_cycle_09_kib | 39344 | 39552 | 208 |
| rss_cycle_10_kib | 39360 | 39552 | 192 |
| requests | 1135.0 | 1135.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 101.0 | 101.0 | 0.0 |
| peak_rss_kib | 39456 | 39632 | 176 |
| peak_footprint_kib | 30448 | 30384 | -64 |

### app/all

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.5 | 3.7 | 0.2 |
| complete_list_ms | 329.8 | 324.6 | -5.2 |
| snapshot_ready_ms | 331.2 | 326.3 | -4.9 |
| first_render_ms | 340.5 | 339.6 | -0.9 |
| rss_ready_kib | 100016 | 100016 | 0 |
| rss_loaded_kib | 126528 | 125872 | -656 |
| cpu_idle_percent | 0.1 | 0.0 | -0.1 |
| cpu_churn_percent | 21.9 | 23.3 | 1.4 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 131584 | 132048 | 464 |
| rss_cycle_01_kib | 132656 | 132944 | 288 |
| rss_cycle_02_kib | 132720 | 132944 | 224 |
| rss_cycle_03_kib | 132720 | 132944 | 224 |
| rss_cycle_04_kib | 132736 | 132992 | 256 |
| rss_cycle_05_kib | 132736 | 132992 | 256 |
| rss_cycle_06_kib | 132736 | 132992 | 256 |
| rss_cycle_07_kib | 132752 | 132992 | 240 |
| rss_cycle_08_kib | 133152 | 133024 | -128 |
| rss_cycle_09_kib | 133152 | 133024 | -128 |
| rss_cycle_10_kib | 133152 | 133040 | -112 |
| requests | 1139.0 | 1139.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 101.0 | 101.0 | 0.0 |
| frames | 101.0 | 100.0 | -1.0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 133408 | 133328 | -80 |
| peak_footprint_kib | 146881 | 144881 | -2000 |

### app/discovery

| Metric | A | B | B − A |
|---|---:|---:|---:|
| discovery_ms | 2.6 | 2.5 | -0.1 |
| rss_ready_kib | 94720 | 94704 | -16 |
| rss_loaded_kib | 99152 | 99056 | -96 |
| requests | 56.0 | 56.0 | 0.0 |
| list_kib | 0 | 0 | 0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 99536 | 99456 | -80 |
| peak_footprint_kib | 128785 | 129137 | 352 |

## dfc50b6, with search, filter and sort

[Raw A](filter-1.md) · [Raw B](filter-2.md) · [6ac971f again, the same evening](current-4.md)

These three ran on battery power and with the built-in display alone. M6.0 had a 5K
display too. Compare the three with each other first.

### app/one

| Metric | 6ac971f again | A | B |
|---|---:|---:|---:|
| first_response_ms | 3.3 | 3.2 | 3.2 |
| complete_list_ms | 312.5 | 311.8 | 307.3 |
| snapshot_ready_ms | 313.8 | 313.6 | 309.0 |
| first_render_ms | 325.3 | 326.9 | 318.4 |
| rss_ready_kib | 98736 | 99088 | 99184 |
| rss_loaded_kib | 125104 | 135232 | 134608 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 28.1 | 32.1 | 31.5 |
| events_per_second | 100.1 | 100.1 | 100.1 |
| rss_churned_kib | 130288 | 140064 | 141024 |
| rss_cycle_01_kib | 131856 | 141792 | 141792 |
| rss_cycle_02_kib | 132448 | 141808 | 141840 |
| rss_cycle_03_kib | 132448 | 141968 | 141840 |
| rss_cycle_04_kib | 132448 | 141984 | 141840 |
| rss_cycle_05_kib | 132480 | 142000 | 141856 |
| rss_cycle_06_kib | 132480 | 142016 | 141856 |
| rss_cycle_07_kib | 132496 | 142064 | 141872 |
| rss_cycle_08_kib | 132512 | 142080 | 141872 |
| rss_cycle_09_kib | 132512 | 142080 | 141872 |
| rss_cycle_10_kib | 132768 | 142080 | 141888 |
| requests | 1137.0 | 1137.0 | 1137.0 |
| list_kib | 82610 | 82610 | 82610 |
| snapshots | 101.0 | 101.0 | 100.0 |
| frames | 100.0 | 100.0 | 100.0 |
| display_scale | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 133072 | 142240 | 142032 |
| peak_footprint_kib | 156129 | 151441 | 153009 |

## b018965, for the targets of M6.3

[Raw A](m63-1.md) · [Raw B](m63-2.md) · 6ac971f in turn with it, the same evening:
[raw A](current-5.md) · [raw B](current-6.md)

2026-12-30, 22:35 to 23:38, in the order main, 6ac971f, main, 6ac971f. On mains power,
with the 5K display and the built-in one, as in M6.0. No sample was rejected. Runs of
one commit differ by up to 49 ms in first paint (`app/all` on 6ac971f), more than the
two commits do, so no change of the load times can be told from chance.

### app/one

| Metric | 6ac971f A | 6ac971f B | b018965 A | b018965 B |
|---|---:|---:|---:|---:|
| first_response_ms | 3.3 | 3.4 | 3.4 | 3.3 |
| complete_list_ms | 320.0 | 332.3 | 320.6 | 324.7 |
| snapshot_ready_ms | 321.3 | 333.8 | 322.4 | 326.4 |
| first_render_ms | 333.4 | 348.2 | 334.3 | 339.6 |
| rss_ready_kib | 99648 | 99616 | 100064 | 100016 |
| rss_loaded_kib | 123808 | 125632 | 137248 | 136928 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 20.4 | 22.2 | 24.9 | 21.6 |
| events_per_second | 100.1 | 100.1 | 100.1 | 100.1 |
| rss_churned_kib | 129952 | 132064 | 142608 | 141440 |
| rss_cycle_02_kib | 132960 | 135232 | 143504 | 144800 |
| rss_cycle_10_kib | 133648 | 135648 | 144128 | 145072 |
| requests | 1137.0 | 1137.0 | 1137.0 | 1137.0 |
| list_kib | 82610 | 82610 | 82610 | 82610 |
| snapshots | 101.0 | 101.0 | 100.0 | 100.0 |
| frames | 100.0 | 100.0 | 100.0 | 100.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 133936 | 135936 | 144288 | 145248 |
| peak_footprint_kib | 158449 | 150305 | 154337 | 152497 |

### backend/all

| Metric | 6ac971f A | 6ac971f B | b018965 A | b018965 B |
|---|---:|---:|---:|---:|
| first_response_ms | 3.3 | 3.4 | 3.2 | 3.0 |
| complete_list_ms | 296.4 | 321.1 | 280.1 | 279.9 |
| snapshot_ready_ms | 297.8 | 322.4 | 281.7 | 281.5 |
| rss_ready_kib | 9888 | 9888 | 9904 | 9904 |
| rss_loaded_kib | 32880 | 34736 | 43568 | 43504 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 13.2 | 14.4 | 18.1 | 15.5 |
| events_per_second | 100.1 | 100.1 | 100.1 | 100.1 |
| rss_churned_kib | 38848 | 38736 | 49568 | 49568 |
| rss_cycle_02_kib | 39344 | 39296 | 49984 | 50016 |
| rss_cycle_10_kib | 39648 | 39472 | 50832 | 50064 |
| requests | 1135.0 | 1135.0 | 1135.0 | 1135.0 |
| list_kib | 82610 | 82610 | 82610 | 82610 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| peak_rss_kib | 39872 | 40256 | 50944 | 50848 |
| peak_footprint_kib | 30848 | 31824 | 41344 | 41376 |

### app/all

| Metric | 6ac971f A | 6ac971f B | b018965 A | b018965 B |
|---|---:|---:|---:|---:|
| first_response_ms | 3.2 | 3.6 | 3.6 | 3.6 |
| complete_list_ms | 320.1 | 371.2 | 330.0 | 336.5 |
| snapshot_ready_ms | 321.5 | 372.7 | 331.5 | 338.1 |
| first_render_ms | 336.5 | 385.4 | 338.9 | 355.6 |
| rss_ready_kib | 100096 | 100288 | 100560 | 100496 |
| rss_loaded_kib | 125088 | 126096 | 135872 | 137008 |
| cpu_idle_percent | 0.0 | 0.1 | 0.0 | 0.0 |
| cpu_churn_percent | 20.5 | 21.5 | 22.6 | 24.1 |
| events_per_second | 100.1 | 100.1 | 100.1 | 100.1 |
| rss_churned_kib | 130640 | 131504 | 142208 | 143856 |
| rss_cycle_02_kib | 133376 | 133680 | 144832 | 147216 |
| rss_cycle_10_kib | 133792 | 133888 | 145024 | 147296 |
| requests | 1139.0 | 1139.0 | 1139.0 | 1139.0 |
| list_kib | 82610 | 82610 | 82610 | 82610 |
| snapshots | 101.0 | 101.0 | 101.0 | 101.0 |
| frames | 100.0 | 100.0 | 100.0 | 100.0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 134064 | 134160 | 145184 | 147472 |
| peak_footprint_kib | 145105 | 145777 | 153441 | 154913 |

### app/discovery

| Metric | 6ac971f A | 6ac971f B | b018965 A | b018965 B |
|---|---:|---:|---:|---:|
| discovery_ms | 2.6 | 2.7 | 3.8 | 2.8 |
| rss_ready_kib | 94928 | 95088 | 95056 | 95008 |
| rss_loaded_kib | 103440 | 103344 | 99936 | 103328 |
| requests | 56.0 | 56.0 | 56.0 | 56.0 |
| list_kib | 0 | 0 | 0 | 0 |
| display_scale | 2.0 | 2.0 | 2.0 | 2.0 |
| peak_rss_kib | 103856 | 103744 | 100256 | 104160 |
| peak_footprint_kib | 145729 | 145617 | 128705 | 145873 |

### Memory over a longer run

Two clients of `app/one` on b018965 grew by 1,152 and 1,280 KiB between the medians of
cycles 2 to 4 and 8 to 10, over the 1 MiB that asks for a longer look. One client was
then switched 40 times: 139,328 KiB after the first, 143,040 at most, 133,616 after the
last. It does not keep growing.

## 2f80126, refresh

[Raw A](refresh-1.md) · [Raw B](refresh-2.md)

2026-12-31, 20:47 to 21:10, on mains power, with the 5K display and the built-in one, as
in M6.0. No sample was rejected.

### app/refresh

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_render_ms | 333.6 | 334.0 | 0.4 |
| rss_loaded_kib | 136800 | 137056 | 256 |
| refresh_01_ms | 301.7 | 303.0 | 1.3 |
| refresh_02_ms | 297.2 | 301.4 | 4.2 |
| refresh_05_ms | 302.0 | 297.2 | -4.8 |
| refresh_10_ms | 300.0 | 300.0 | 0.0 |
| refresh_15_ms | 298.0 | 298.1 | 0.1 |
| refresh_20_ms | 300.3 | 300.3 | 0.0 |
| rss_refresh_01_kib | 153536 | 153376 | -160 |
| rss_refresh_02_kib | 154480 | 154256 | -224 |
| rss_refresh_03_kib | 154480 | 154272 | -208 |
| rss_refresh_04_kib | 154464 | 154432 | -32 |
| rss_refresh_10_kib | 154560 | 154576 | 16 |
| rss_refresh_18_kib | 154640 | 154656 | 16 |
| rss_refresh_19_kib | 154640 | 154656 | 16 |
| rss_refresh_20_kib | 154704 | 154688 | -16 |
| rss_refresh_before_kib | 154720 | 154736 | 16 |
| rss_refresh_peak_kib | 154720 | 154736 | 16 |
| rss_refresh_rise_kib | 0 | 0 | 0 |
| requests | 2632.0 | 2632.0 | 0.0 |
| peak_rss_kib | 155168 | 155104 | -64 |
| peak_footprint_kib | 168657 | 167489 | -1168 |

- **Time:** the medians of the 20 rounds are 296.0 to 304.5 ms in A and 296.6 to 303.8 in
  B. The slowest of all 200 took 312.7 ms. Later rounds are no slower than the first.
- **Memory:** the median of rounds 18 to 20 is 160 KiB over that of 2 to 4 in A, and 384
  in B. No single client grew by more than 512 KiB, so none asks for a longer run.
- The first refresh takes about 16 MiB, which is kept, and the later ones take almost
  none. That fits the old rows staying until the new list is complete; what holds the
  memory was not looked into.

### app/one

| Metric | A | B | B − A |
|---|---:|---:|---:|
| first_response_ms | 3.2 | 3.4 | 0.2 |
| complete_list_ms | 313.0 | 313.7 | 0.7 |
| snapshot_ready_ms | 314.6 | 315.1 | 0.5 |
| first_render_ms | 333.4 | 325.5 | -7.9 |
| rss_ready_kib | 100272 | 100240 | -32 |
| rss_loaded_kib | 136272 | 136688 | 416 |
| cpu_idle_percent | 0.0 | 0.0 | 0.0 |
| cpu_churn_percent | 26.5 | 26.0 | -0.5 |
| events_per_second | 100.1 | 100.1 | 0.0 |
| rss_churned_kib | 141600 | 141728 | 128 |
| rss_cycle_02_kib | 144736 | 143328 | -1408 |
| rss_cycle_10_kib | 144992 | 144800 | -192 |
| requests | 1137.0 | 1137.0 | 0.0 |
| list_kib | 82610 | 82610 | 0 |
| snapshots | 100.0 | 100.0 | 0.0 |
| frames | 100.0 | 100.0 | 0.0 |
| display_scale | 2.0 | 2.0 | 0.0 |
| peak_rss_kib | 145168 | 144992 | -176 |
| peak_footprint_kib | 152449 | 152529 | 80 |

Within all its targets. CPU during changes was 26.5% and 26.0%, over the 24.9% and 21.6%
of b018965. They were measured on different days, so this does not tell a change of the
code from one of the machine.

One client of B grew by 1,136 KiB between the medians of cycles 2 to 4 and 8 to 10, over
the 1 MiB that asks for a longer look; the medians of the batches grew by 224 and 816.
[Another client](cycles-40-preliminary.md) was then switched 40 times: 144,768 KiB after
the third, 145,024 after the tenth and 145,168 after the last. It does not keep growing.

## Typing, 927e420

[Raw A](typing-1.md) · [Raw B](typing-2.md)

2026-12-31, 09:18 to 09:38, on mains power, with the 5K display and the built-in one. No
sample was rejected. All 4,800 keys were painted before the next, and all within 100 ms.
In milliseconds, of 300 keys each:

### app/one-varied

| Keys | A p50 | A p95 | A max | B p50 | B p95 | B max |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 14.8 | 22.3 | 32.7 | 15.0 | 23.6 | 33.3 |
| type-sorted-idle | 15.9 | 24.2 | 50.4 | 16.0 | 24.8 | 48.0 |
| type-plain-churn | 14.0 | 22.4 | 48.6 | 15.0 | 23.4 | 50.1 |
| type-sorted-churn | 14.8 | 23.2 | 48.1 | 15.4 | 23.3 | 46.8 |

### app/all-varied

| Keys | A p50 | A p95 | A max | B p50 | B p95 | B max |
|---|---:|---:|---:|---:|---:|---:|
| type-plain-idle | 17.2 | 25.4 | 34.9 | 16.5 | 24.9 | 38.0 |
| type-sorted-idle | 17.9 | 25.9 | 47.5 | 17.5 | 25.2 | 46.0 |
| type-plain-churn | 16.2 | 24.8 | 45.0 | 16.2 | 24.4 | 45.6 |
| type-sorted-churn | 16.3 | 24.5 | 45.5 | 16.3 | 24.3 | 44.6 |

[Five single runs](typing-preliminary.md) from uncommitted sources came before, and are no
evidence. All of their 2,400 keys were in time too, but the 95th percentile during changes
was up to 40.8 ms, higher than in either batch here. Why was not looked into.

Memory rises with the first typing and then levels off. In a separate check of one
client each, from the uncommitted sources, 720 keys with a sort: 145,824 KiB after the first 60 and 146,544 after the last while idle,
151,936 and 150,240 with changes, 155,792 at most.

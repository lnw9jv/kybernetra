# Medians of M6.0 and M6.2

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

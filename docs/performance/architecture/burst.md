# Supplementary post-burst service

Four ordinary and four gc-stats-only processes per row after one separately observed all-native
preflight per worker. Time in milliseconds. The first call allocates 4,096 escaping nodes,
followed by the stated number of 16,384-node calls. Replacement time is measured separately.
Statistics are medians of four independent observations, with ranges for the first call. Each
horizon median is taken after adding that process’s own action times. No percentile estimates.

| Strings, phase, excess KiB | Follow calls | Replace | First [min, max] | First stops | GC first | Largest first poll | Later wall | Later GC | Both wall | Both GC |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 9 B sweep, no burst | 96 | — | 0.0209 [0.0200, 0.0229] | 0 | 0.0000 | — | 20.4445 | 18.5175 | 20.4666 | 18.5175 |
| 9 B sweep 640 | 96 | 0.0489 | 0.5721 [0.5650, 0.5808] | 71 | 0.6748 | 0.0131 | 19.8401 | 18.5070 | 20.4156 | 19.1818 |
| 9 B sweep 8,320 | 96 | 1.6433 | 6.4385 [6.2266, 6.6153] | 236 | 7.0408 | 0.0853 | 14.4720 | 10.9243 | 20.9105 | 17.9088 |
| 8 B sweep 640 | 96 | 0.0870 | 0.1025 [0.1013, 0.2908] | 3 | 0.0841 | 0.0310 | 4.6367 | 0.2882 | 4.7385 | 0.3713 |
| 8 B sweep 8,320 | 96 | 1.7048 | 0.5697 [0.2773, 0.8607] | 1 | 0.2838 | 0.2838 | 4.5288 | 0.1192 | 5.0950 | 0.4048 |
| 9 B crossing 8,320 | 96 | 1.8337 | 4.8723 [4.6542, 5.0397] | 197 | 5.0840 | 1.1111 | 16.6702 | 14.1155 | 21.5171 | 19.1995 |
| 9 B mark 8,320 | 192 | 1.7775 | 1.6208 [1.5055, 1.8288] | 3 | 1.7297 | 1.4620 | 28.9496 | 23.6516 | 30.5699 | 25.3917 |

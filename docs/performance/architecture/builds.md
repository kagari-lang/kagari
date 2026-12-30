# Build and delivery ledger

Each row is a separate sizing observation. Seconds for process wall and CPU, MiB for memory and
disk. Total build time sums serial supplier and application processes, excluding preparation,
restore copies and both VM processes. Peak is the largest compiler process, including suppliers.

Source routes build dependency code in the two root invocations. A dash means no separate supplier
process. Cache is the final cache subtree including managed outputs and any retained prior
generations. Pair archives and separate app files outside the pairs cache are excluded. Pair MiB
is the sum of current unit file sizes even when copied from a clean prime. KAPP sizes are per root
and are already included in managed source output. These columns must not be summed as a generic
working set.

## 5k

### single

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 1.224 | 0.356 | 1.580 | 0.590 | 78.91 | 1.48 | — | 0.27 | 0.27 |
| forced base | — | 0.297 | 0.291 | 0.587 | 0.520 | 79.34 | 1.07 | — | 0.27 | 0.27 |
| warm base | — | 0.059 | 0.059 | 0.118 | 0.094 | 24.86 | 1.48 | — | 0.27 | 0.27 |
| forced leaf | — | 0.300 | 0.293 | 0.592 | 0.522 | 78.84 | 1.07 | — | 0.27 | 0.27 |
| warm leaf | — | 0.200 | 0.198 | 0.398 | 0.314 | 68.02 | 2.23 | — | 0.27 | 0.27 |
| forced private | — | 0.296 | 0.288 | 0.584 | 0.518 | 78.62 | 1.07 | — | 0.27 | 0.27 |
| warm private | — | 0.203 | 0.198 | 0.401 | 0.315 | 68.08 | 2.23 | — | 0.27 | 0.27 |

### split

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 0.405 | 0.368 | 0.773 | 0.573 | 79.97 | 1.48 | — | 0.27 | 0.27 |
| forced base | — | 0.309 | 0.292 | 0.601 | 0.534 | 79.53 | 1.06 | — | 0.27 | 0.27 |
| warm base | — | 0.062 | 0.055 | 0.117 | 0.094 | 24.66 | 1.48 | — | 0.27 | 0.27 |
| forced leaf | — | 0.299 | 0.289 | 0.588 | 0.522 | 80.16 | 1.06 | — | 0.27 | 0.27 |
| warm leaf | — | 0.201 | 0.198 | 0.399 | 0.308 | 65.73 | 2.01 | — | 0.27 | 0.27 |
| forced private | — | 0.307 | 0.290 | 0.598 | 0.524 | 79.75 | 1.06 | — | 0.27 | 0.27 |
| warm private | — | 0.190 | 0.186 | 0.376 | 0.296 | 63.80 | 2.01 | — | 0.27 | 0.27 |

### pairs

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | 0.492 | 0.303 | 0.304 | 1.100 | 1.013 | 90.03 | 3.65 | 3.12 | 0.27 | 0.27 |
| prebuilt base | — | 0.310 | 0.322 | 0.632 | 0.597 | 92.95 | 0.53 | 3.12 | 0.27 | 0.27 |
| delivery base | — | 0.054 | 0.051 | 0.105 | 0.087 | 29.92 | 3.65 | 3.12 | 0.27 | 0.27 |
| forced base | 0.429 | 0.281 | 0.279 | 0.990 | 0.924 | 93.02 | 0.00 | 3.12 | 0.27 | 0.27 |
| warm base | 0.152 | 0.051 | 0.050 | 0.253 | 0.199 | 29.91 | 3.65 | 3.12 | 0.27 | 0.27 |
| forced leaf | 0.424 | 0.280 | 0.282 | 0.986 | 0.925 | 90.62 | 0.00 | 3.12 | 0.27 | 0.27 |
| warm leaf | 0.270 | 0.302 | 0.300 | 0.872 | 0.796 | 89.89 | 4.39 | 3.12 | 0.27 | 0.27 |
| forced private | 0.432 | 0.280 | 0.278 | 0.990 | 0.934 | 89.44 | 0.00 | 3.12 | 0.27 | 0.27 |
| warm private | 0.492 | 0.301 | 0.301 | 1.094 | 1.004 | 90.44 | 7.31 | 3.12 | 0.27 | 0.27 |

#### Individual supplier processes

| Build | Unit | Wall | CPU | Peak | Pair MiB | All products on disk then |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | rules | 0.161 | 0.140 | 66.16 | 2.71 | 5.42 |
| clean base | combat | 0.166 | 0.146 | 67.22 | 0.21 | 5.84 |
| clean base | inventory | 0.166 | 0.148 | 67.62 | 0.20 | 6.24 |
| forced base | rules | 0.138 | 0.122 | 62.22 | 2.71 | 2.71 |
| forced base | combat | 0.147 | 0.131 | 67.31 | 0.21 | 2.92 |
| forced base | inventory | 0.144 | 0.130 | 67.50 | 0.20 | 3.12 |
| warm base | rules | 0.055 | 0.041 | 24.39 | 2.71 | 7.31 |
| warm base | combat | 0.049 | 0.036 | 21.94 | 0.21 | 7.31 |
| warm base | inventory | 0.048 | 0.036 | 22.02 | 0.20 | 7.31 |
| forced leaf | rules | 0.137 | 0.122 | 62.22 | 2.71 | 2.71 |
| forced leaf | combat | 0.143 | 0.130 | 67.27 | 0.21 | 2.92 |
| forced leaf | inventory | 0.144 | 0.130 | 67.55 | 0.20 | 3.12 |
| warm leaf | rules | 0.056 | 0.041 | 26.55 | 2.71 | 7.31 |
| warm leaf | combat | 0.048 | 0.036 | 21.94 | 0.21 | 7.31 |
| warm leaf | inventory | 0.165 | 0.147 | 67.89 | 0.20 | 7.51 |
| forced private | rules | 0.141 | 0.126 | 62.23 | 2.71 | 2.71 |
| forced private | combat | 0.150 | 0.137 | 67.09 | 0.21 | 2.92 |
| forced private | inventory | 0.141 | 0.130 | 67.14 | 0.20 | 3.12 |
| warm private | rules | 0.162 | 0.140 | 66.17 | 2.71 | 10.02 |
| warm private | combat | 0.165 | 0.146 | 67.03 | 0.21 | 10.23 |
| warm private | inventory | 0.164 | 0.146 | 67.58 | 0.20 | 10.43 |

## 100k

### single

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 2.745 | 2.725 | 5.470 | 5.287 | 474.27 | 28.52 | — | 2.76 | 2.76 |
| forced base | — | 2.411 | 2.396 | 4.807 | 4.702 | 450.06 | 11.05 | — | 2.76 | 2.76 |
| warm base | — | 0.209 | 0.199 | 0.408 | 0.371 | 103.38 | 28.52 | — | 2.76 | 2.76 |
| forced leaf | — | 2.401 | 2.406 | 4.807 | 4.709 | 446.14 | 11.05 | — | 2.76 | 2.76 |
| warm leaf | — | 1.407 | 1.397 | 2.804 | 2.680 | 365.86 | 50.06 | — | 2.76 | 2.76 |
| forced private | — | 2.399 | 2.402 | 4.800 | 4.700 | 444.05 | 11.05 | — | 2.76 | 2.76 |
| warm private | — | 1.423 | 1.395 | 2.818 | 2.697 | 366.19 | 50.06 | — | 2.76 | 2.76 |

### split

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 2.799 | 2.799 | 5.599 | 5.331 | 476.11 | 27.90 | — | 2.59 | 2.59 |
| forced base | — | 2.449 | 2.403 | 4.852 | 4.740 | 445.92 | 10.38 | — | 2.59 | 2.59 |
| warm base | — | 0.208 | 0.194 | 0.402 | 0.369 | 102.44 | 27.90 | — | 2.59 | 2.59 |
| forced leaf | — | 2.432 | 2.434 | 4.865 | 4.769 | 445.08 | 10.38 | — | 2.59 | 2.59 |
| warm leaf | — | 1.087 | 0.978 | 2.065 | 1.863 | 259.39 | 33.09 | — | 2.59 | 2.59 |
| forced private | — | 2.419 | 2.408 | 4.828 | 4.728 | 444.55 | 10.38 | — | 2.59 | 2.59 |
| warm private | — | 0.398 | 0.390 | 0.788 | 0.693 | 171.84 | 33.09 | — | 2.59 | 2.59 |

### pairs

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | 1.820 | 2.810 | 2.852 | 7.482 | 7.334 | 518.83 | 57.50 | 52.31 | 2.60 | 2.60 |
| prebuilt base | — | 2.901 | 2.808 | 5.709 | 5.667 | 519.72 | 5.19 | 52.31 | 2.60 | 2.60 |
| delivery base | — | 0.176 | 0.169 | 0.345 | 0.317 | 169.55 | 57.50 | 52.31 | 2.60 | 2.60 |
| forced base | 1.689 | 2.781 | 2.796 | 7.266 | 7.173 | 519.73 | 0.00 | 52.31 | 2.60 | 2.60 |
| warm base | 0.330 | 0.170 | 0.169 | 0.669 | 0.585 | 169.55 | 57.50 | 52.31 | 2.60 | 2.60 |
| forced leaf | 1.670 | 2.796 | 2.828 | 7.295 | 7.195 | 518.84 | 0.00 | 52.31 | 2.60 | 2.60 |
| warm leaf | 1.094 | 2.816 | 2.818 | 6.728 | 6.580 | 526.38 | 88.62 | 52.31 | 2.60 | 2.60 |
| forced private | 1.706 | 2.790 | 2.787 | 7.283 | 7.155 | 520.62 | 0.00 | 52.31 | 2.60 | 2.60 |
| warm private | 1.798 | 2.836 | 2.837 | 7.471 | 7.336 | 519.03 | 115.01 | 52.31 | 2.60 | 2.60 |

#### Individual supplier processes

| Build | Unit | Wall | CPU | Peak | Pair MiB | All products on disk then |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | rules | 0.170 | 0.147 | 74.33 | 2.84 | 5.68 |
| clean base | combat | 0.916 | 0.880 | 250.23 | 25.92 | 57.51 |
| clean base | inventory | 0.734 | 0.695 | 257.11 | 23.55 | 104.62 |
| forced base | rules | 0.147 | 0.127 | 67.30 | 2.84 | 2.84 |
| forced base | combat | 0.864 | 0.840 | 244.56 | 25.92 | 28.76 |
| forced base | inventory | 0.678 | 0.656 | 247.05 | 23.55 | 52.31 |
| warm base | rules | 0.059 | 0.043 | 26.61 | 2.84 | 115.01 |
| warm base | combat | 0.145 | 0.117 | 93.23 | 25.92 | 115.01 |
| warm base | inventory | 0.126 | 0.109 | 88.91 | 23.55 | 115.01 |
| forced leaf | rules | 0.146 | 0.127 | 66.86 | 2.84 | 2.84 |
| forced leaf | combat | 0.851 | 0.829 | 244.58 | 25.92 | 28.76 |
| forced leaf | inventory | 0.673 | 0.652 | 246.14 | 23.55 | 52.31 |
| warm leaf | rules | 0.066 | 0.043 | 24.33 | 2.84 | 115.01 |
| warm leaf | combat | 0.901 | 0.868 | 250.28 | 25.92 | 140.93 |
| warm leaf | inventory | 0.127 | 0.108 | 88.80 | 23.55 | 140.93 |
| forced private | rules | 0.172 | 0.127 | 67.75 | 2.84 | 2.84 |
| forced private | combat | 0.861 | 0.837 | 244.97 | 25.92 | 28.76 |
| forced private | inventory | 0.672 | 0.652 | 246.83 | 23.55 | 52.31 |
| warm private | rules | 0.172 | 0.145 | 71.56 | 2.84 | 117.85 |
| warm private | combat | 0.900 | 0.867 | 250.69 | 25.92 | 143.76 |
| warm private | inventory | 0.727 | 0.696 | 257.73 | 23.55 | 167.32 |

## 1m

### single

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 25.577 | 25.673 | 51.250 | 50.807 | 4,150.31 | 144.02 | — | 27.46 | 27.46 |
| forced base | — | 23.967 | 23.914 | 47.881 | 47.519 | 4,001.45 | 109.84 | — | 27.46 | 27.46 |
| warm base | — | 1.639 | 1.606 | 3.246 | 3.178 | 858.94 | 144.02 | — | 27.46 | 27.46 |
| forced leaf | — | 23.828 | 23.683 | 47.511 | 47.372 | 4,001.19 | 109.84 | — | 27.46 | 27.46 |
| warm leaf | — | 12.025 | 12.075 | 24.100 | 23.947 | 3,064.55 | 208.88 | — | 27.46 | 27.46 |
| forced private | — | 23.865 | 23.739 | 47.604 | 47.464 | 4,001.50 | 109.84 | — | 27.46 | 27.46 |
| warm private | — | 12.026 | 12.027 | 24.053 | 23.888 | 3,065.19 | 208.88 | — | 27.46 | 27.46 |

### split

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | — | 25.688 | 25.886 | 51.573 | 51.007 | 4,154.08 | 138.24 | — | 25.94 | 25.94 |
| forced base | — | 23.934 | 24.046 | 47.980 | 47.789 | 4,028.73 | 103.75 | — | 25.94 | 25.94 |
| warm base | — | 1.616 | 1.586 | 3.202 | 3.121 | 827.56 | 138.24 | — | 25.94 | 25.94 |
| forced leaf | — | 23.992 | 24.038 | 48.030 | 47.708 | 4,038.44 | 103.75 | — | 25.94 | 25.94 |
| warm leaf | — | 6.656 | 6.662 | 13.318 | 13.150 | 2,044.19 | 198.75 | — | 25.94 | 25.94 |
| forced private | — | 23.969 | 23.884 | 47.854 | 47.725 | 4,024.42 | 103.75 | — | 25.94 | 25.94 |
| warm private | — | 2.411 | 2.395 | 4.806 | 4.676 | 1,220.58 | 190.75 | — | 25.94 | 25.94 |

### pairs

| Build | Suppliers | Game | Viewer | Combined | CPU | Peak | Cache | Units | Game KAPP | Viewer KAPP |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | 15.057 | 28.760 | 28.514 | 72.330 | 71.708 | 4,691.48 | 588.93 | 537.33 | 25.80 | 25.80 |
| prebuilt base | — | 28.755 | 28.666 | 57.420 | 57.308 | 4,611.72 | 51.60 | 537.33 | 25.80 | 25.80 |
| delivery base | — | 1.324 | 1.297 | 2.621 | 2.574 | 1,370.12 | 588.93 | 537.33 | 25.80 | 25.80 |
| forced base | 14.218 | 28.602 | 28.465 | 71.286 | 71.039 | 4,682.23 | 0.00 | 537.33 | 25.80 | 25.80 |
| warm base | 1.960 | 1.302 | 1.299 | 4.561 | 4.350 | 1,370.55 | 588.93 | 537.33 | 25.80 | 25.80 |
| forced leaf | 14.233 | 28.623 | 28.467 | 71.323 | 71.099 | 4,642.95 | 0.00 | 537.33 | 25.80 | 25.80 |
| warm leaf | 7.451 | 28.597 | 28.598 | 64.646 | 64.313 | 4,644.48 | 895.40 | 537.33 | 25.80 | 25.80 |
| forced private | 14.239 | 28.543 | 28.392 | 71.173 | 70.929 | 4,624.08 | 0.00 | 537.33 | 25.80 | 25.80 |
| warm private | 14.960 | 28.681 | 28.481 | 72.122 | 71.655 | 4,679.98 | 1,177.86 | 537.33 | 25.80 | 25.80 |

#### Individual supplier processes

| Build | Unit | Wall | CPU | Peak | Pair MiB | All products on disk then |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| clean base | rules | 0.244 | 0.208 | 113.81 | 4.20 | 8.40 |
| clean base | combat | 8.332 | 8.130 | 2,327.89 | 278.26 | 564.92 |
| clean base | inventory | 6.481 | 6.211 | 2,232.81 | 254.87 | 1,074.66 |
| forced base | rules | 0.212 | 0.188 | 109.39 | 4.20 | 4.20 |
| forced base | combat | 7.954 | 7.874 | 2,045.39 | 278.26 | 282.46 |
| forced base | inventory | 6.052 | 5.961 | 1,976.80 | 254.87 | 537.33 |
| warm base | rules | 0.079 | 0.063 | 33.88 | 4.20 | 1,177.86 |
| warm base | combat | 0.987 | 0.908 | 933.14 | 278.26 | 1,177.86 |
| warm base | inventory | 0.895 | 0.810 | 648.34 | 254.87 | 1,177.86 |
| forced leaf | rules | 0.214 | 0.189 | 107.80 | 4.20 | 4.20 |
| forced leaf | combat | 7.952 | 7.875 | 2,041.89 | 278.26 | 282.46 |
| forced leaf | inventory | 6.067 | 5.994 | 1,976.75 | 254.87 | 537.33 |
| warm leaf | rules | 0.085 | 0.063 | 33.88 | 4.20 | 1,177.86 |
| warm leaf | combat | 0.980 | 0.902 | 933.08 | 278.26 | 1,177.86 |
| warm leaf | inventory | 6.386 | 6.238 | 2,232.84 | 254.87 | 1,432.73 |
| forced private | rules | 0.217 | 0.190 | 107.84 | 4.20 | 4.20 |
| forced private | combat | 7.956 | 7.872 | 2,041.84 | 278.26 | 282.46 |
| forced private | inventory | 6.067 | 5.983 | 1,976.77 | 254.87 | 537.33 |
| warm private | rules | 0.251 | 0.209 | 112.98 | 4.20 | 1,182.06 |
| warm private | combat | 8.290 | 8.146 | 2,328.41 | 278.26 | 1,460.32 |
| warm private | inventory | 6.420 | 6.236 | 2,232.84 | 254.87 | 1,715.19 |

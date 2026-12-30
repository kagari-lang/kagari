# Incremental contrasts

Positive savings are forced minus warm divided by forced. Deltas in seconds use the same order.
Each contrast is one comparison between independent processes from the same source edit. Forced
disables incremental persistence, so the deltas include any new history costs. The cache
multiplier uses the clean baseline of that layout.

## 5k

| Layout | Edit | Forced s | Warm s | Wall saving | CPU saving | Δ suppliers | Δ game | Δ viewer | Warm cache ÷ clean | Peak reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | base | 0.587 | 0.118 | 79.9% | 81.9% | — | 0.237 | 0.232 | 1.00 | 68.7% |
| single | leaf | 0.592 | 0.398 | 32.8% | 39.8% | — | 0.099 | 0.095 | 1.51 | 13.7% |
| single | private | 0.584 | 0.401 | 31.3% | 39.2% | — | 0.093 | 0.090 | 1.51 | 13.4% |
| split | base | 0.601 | 0.117 | 80.6% | 82.4% | — | 0.247 | 0.237 | 1.00 | 69.0% |
| split | leaf | 0.588 | 0.399 | 32.2% | 41.0% | — | 0.098 | 0.091 | 1.36 | 18.0% |
| split | private | 0.598 | 0.376 | 37.1% | 43.6% | — | 0.117 | 0.104 | 1.36 | 20.0% |
| pairs | base | 0.990 | 0.253 | 74.4% | 78.4% | 0.277 | 0.230 | 0.229 | 1.00 | 67.8% |
| pairs | leaf | 0.986 | 0.872 | 11.5% | 13.9% | 0.155 | -0.022 | -0.019 | 1.20 | 0.8% |
| pairs | private | 0.990 | 1.094 | -10.5% | -7.5% | -0.060 | -0.020 | -0.024 | 2.00 | -1.1% |

## 100k

| Layout | Edit | Forced s | Warm s | Wall saving | CPU saving | Δ suppliers | Δ game | Δ viewer | Warm cache ÷ clean | Peak reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | base | 4.807 | 0.408 | 91.5% | 92.1% | — | 2.202 | 2.196 | 1.00 | 77.0% |
| single | leaf | 4.807 | 2.804 | 41.7% | 43.1% | — | 0.994 | 1.009 | 1.76 | 18.0% |
| single | private | 4.800 | 2.818 | 41.3% | 42.6% | — | 0.976 | 1.007 | 1.76 | 17.5% |
| split | base | 4.852 | 0.402 | 91.7% | 92.2% | — | 2.242 | 2.209 | 1.00 | 77.0% |
| split | leaf | 4.865 | 2.065 | 57.6% | 60.9% | — | 1.345 | 1.456 | 1.19 | 41.7% |
| split | private | 4.828 | 0.788 | 83.7% | 85.4% | — | 2.021 | 2.018 | 1.19 | 61.3% |
| pairs | base | 7.266 | 0.669 | 90.8% | 91.8% | 1.359 | 2.611 | 2.627 | 1.00 | 67.4% |
| pairs | leaf | 7.295 | 6.728 | 7.8% | 8.5% | 0.577 | -0.020 | 0.011 | 1.54 | -1.5% |
| pairs | private | 7.283 | 7.471 | -2.6% | -2.5% | -0.092 | -0.045 | -0.050 | 2.00 | 0.3% |

## 1m

| Layout | Edit | Forced s | Warm s | Wall saving | CPU saving | Δ suppliers | Δ game | Δ viewer | Warm cache ÷ clean | Peak reduction |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | base | 47.881 | 3.246 | 93.2% | 93.3% | — | 22.328 | 22.307 | 1.00 | 78.5% |
| single | leaf | 47.511 | 24.100 | 49.3% | 49.4% | — | 11.803 | 11.608 | 1.45 | 23.4% |
| single | private | 47.604 | 24.053 | 49.5% | 49.7% | — | 11.839 | 11.713 | 1.45 | 23.4% |
| split | base | 47.980 | 3.202 | 93.3% | 93.5% | — | 22.317 | 22.460 | 1.00 | 79.5% |
| split | leaf | 48.030 | 13.318 | 72.3% | 72.4% | — | 17.335 | 17.376 | 1.44 | 49.4% |
| split | private | 47.854 | 4.806 | 90.0% | 90.2% | — | 21.558 | 21.489 | 1.38 | 69.7% |
| pairs | base | 71.286 | 4.561 | 93.6% | 93.9% | 12.258 | 27.300 | 27.167 | 1.00 | 70.7% |
| pairs | leaf | 71.323 | 64.646 | 9.4% | 9.5% | 6.782 | 0.026 | -0.131 | 1.52 | -0.0% |
| pairs | private | 71.173 | 72.122 | -1.3% | -1.0% | -0.721 | -0.139 | -0.089 | 2.00 | -1.2% |

# What the compiler did

Separate relocated replays on fresh primes at the same path within each series. No timing
comparison. Count columns come from each process’s observer CSV. Dots mean no metric was emitted.
No time is attributed to a missing metric. Archive counts and Compact verification slots may
include standard providers and multiple passages through a graph. A count of checked bodies is a
work count across sessions and contexts, not a unique declaration count.

## 5k single

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | · | 959 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | · | 959 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | · | 959 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | · | 959 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |

## 5k split

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | 1 | 915 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | 1 | 915 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | 1 | 887 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | 1 | 887 | 1 | 1 | 933 | 2,067 | 1,133 | 1 |

## 5k pairs

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| delivery-base | game | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | · |
| delivery-base | viewer | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | · |
| forced-base | rules | · | 1 | · | · | 887 | · | · | · | 1,133 | 1,133 | · |
| forced-base | combat | · | 1 | · | · | 923 | · | · | · | 1,133 | 1,133 | · |
| forced-base | inventory | · | 1 | · | · | 915 | · | · | · | 1,133 | 1,133 | · |
| forced-base | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | rules | · | 1 | · | · | 887 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | combat | · | 1 | · | · | 923 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | inventory | · | 1 | · | · | 915 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | rules | · | 1 | · | · | 887 | · | · | · | 1,133 | 1,133 | · |
| forced-private | combat | · | 1 | · | · | 923 | · | · | · | 1,133 | 1,133 | · |
| forced-private | inventory | · | 1 | · | · | 915 | · | · | · | 1,133 | 1,133 | · |
| forced-private | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| prebuilt-base | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| prebuilt-base | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-base | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | combat | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | inventory | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | game | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | · |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 2,067 | 1,133 | · |
| warm-leaf | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | combat | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | inventory | · | 1 | · | · | 915 | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-private | rules | · | 1 | · | · | 887 | · | · | · | 1,133 | 1,133 | · |
| warm-private | combat | · | 1 | · | · | 923 | · | · | · | 1,133 | 1,133 | · |
| warm-private | inventory | · | 1 | · | · | 915 | · | · | · | 1,133 | 1,133 | · |
| warm-private | game | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |
| warm-private | viewer | · | 1 | · | · | 959 | 934 | 934 | · | 2,067 | 1,133 | 1 |

## 100k single

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | · | 5,312 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | · | 5,312 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | · | 5,312 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | · | 5,312 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |

## 100k split

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | 1 | 3,336 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | 1 | 3,336 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | 1 | 924 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | 1 | 924 | 1 | 1 | 7,428 | 8,562 | 1,133 | 1 |

## 100k pairs

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| delivery-base | game | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | · |
| delivery-base | viewer | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | · |
| forced-base | rules | · | 1 | · | · | 924 | · | · | · | 1,133 | 1,133 | · |
| forced-base | combat | · | 1 | · | · | 3,336 | · | · | · | 1,133 | 1,133 | · |
| forced-base | inventory | · | 1 | · | · | 2,892 | · | · | · | 1,133 | 1,133 | · |
| forced-base | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | rules | · | 1 | · | · | 924 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | combat | · | 1 | · | · | 3,336 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | inventory | · | 1 | · | · | 2,892 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | rules | · | 1 | · | · | 924 | · | · | · | 1,133 | 1,133 | · |
| forced-private | combat | · | 1 | · | · | 3,336 | · | · | · | 1,133 | 1,133 | · |
| forced-private | inventory | · | 1 | · | · | 2,892 | · | · | · | 1,133 | 1,133 | · |
| forced-private | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| prebuilt-base | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| prebuilt-base | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-base | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | combat | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | inventory | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | game | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | · |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 8,562 | 1,133 | · |
| warm-leaf | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | combat | · | 1 | · | · | 3,336 | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | inventory | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-private | rules | · | 1 | · | · | 924 | · | · | · | 1,133 | 1,133 | · |
| warm-private | combat | · | 1 | · | · | 3,336 | · | · | · | 1,133 | 1,133 | · |
| warm-private | inventory | · | 1 | · | · | 2,892 | · | · | · | 1,133 | 1,133 | · |
| warm-private | game | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |
| warm-private | viewer | · | 1 | · | · | 5,312 | 7,429 | 7,429 | · | 8,562 | 1,133 | 1 |

## 1m single

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | · | 48,304 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | · | 48,304 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | · | 48,304 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | · | 48,304 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |

## 1m split

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| forced-base | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-base | game | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | 1 |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | 1 |
| warm-leaf | game | · | 1 | 1 | 1 | 22,586 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | 1 | 1 | 22,586 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-private | game | · | 1 | 1 | 1 | 1,317 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |
| warm-private | viewer | · | 1 | 1 | 1 | 1,317 | 1 | 1 | 71,506 | 72,640 | 1,133 | 1 |

## 1m pairs

| Seed or edit | Unit | Exact | Compile | Prior admit | Check dependency | Body checks | MIR optimized | Compact emitted | Functions reused | Verify slots | Archive bodies | Export verify |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| delivery-base | game | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | · |
| delivery-base | viewer | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | · |
| forced-base | rules | · | 1 | · | · | 1,317 | · | · | · | 1,133 | 1,133 | · |
| forced-base | combat | · | 1 | · | · | 27,027 | · | · | · | 1,133 | 1,133 | · |
| forced-base | inventory | · | 1 | · | · | 22,586 | · | · | · | 1,133 | 1,133 | · |
| forced-base | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-base | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | rules | · | 1 | · | · | 1,317 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | combat | · | 1 | · | · | 27,027 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | inventory | · | 1 | · | · | 22,586 | · | · | · | 1,133 | 1,133 | · |
| forced-leaf | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-leaf | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | rules | · | 1 | · | · | 1,317 | · | · | · | 1,133 | 1,133 | · |
| forced-private | combat | · | 1 | · | · | 27,027 | · | · | · | 1,133 | 1,133 | · |
| forced-private | inventory | · | 1 | · | · | 22,586 | · | · | · | 1,133 | 1,133 | · |
| forced-private | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| forced-private | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| prebuilt-base | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| prebuilt-base | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-base | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | combat | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | inventory | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-base | game | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | · |
| warm-base | viewer | 1 | · | · | · | · | · | · | · | 72,640 | 1,133 | · |
| warm-leaf | rules | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | combat | 1 | · | · | · | · | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | inventory | · | 1 | · | · | 22,586 | · | · | · | 1,133 | 1,133 | · |
| warm-leaf | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-leaf | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-private | rules | · | 1 | · | · | 1,317 | · | · | · | 1,133 | 1,133 | · |
| warm-private | combat | · | 1 | · | · | 27,027 | · | · | · | 1,133 | 1,133 | · |
| warm-private | inventory | · | 1 | · | · | 22,586 | · | · | · | 1,133 | 1,133 | · |
| warm-private | game | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |
| warm-private | viewer | · | 1 | · | · | 48,304 | 71,507 | 71,507 | · | 72,640 | 1,133 | 1 |

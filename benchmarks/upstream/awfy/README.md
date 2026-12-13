# Are We Fast Yet? (AWFY)

This directory vendors a subset of [smarr/are-we-fast-yet at
`6ef79b27efc13f34bcccc9615035e29fdcf328b7`](https://github.com/smarr/are-we-fast-yet/tree/6ef79b27efc13f34bcccc9615035e29fdcf328b7).
The files were copied byte-for-byte from the archive extracted as
`target/awfy-source/are-we-fast-yet-master`. The archive is not needed to run
the benchmarks.

| Upstream path | Local copy |
| --- | --- |
| `benchmarks/Java/src/` (recursive) | [java/](java/) |
| `benchmarks/Lua/*.lua` | [lua/](lua/) |
| `rebench.conf` | [rebench.conf](rebench.conf) |
| `LICENSE.md`, `AUTORS.md` | [LICENSE.md](LICENSE.md), [AUTORS.md](AUTORS.md) |

Keep upstream sources, harnesses, verification logic and notices intact. The
local [Java runner](../../tools/AwfyRunner.java) calls `innerBenchmarkLoop`
directly rather than changing upstream's reporting code. This README and the
local `.gitattributes` are not part of the upstream snapshot.

## Licenses and attribution

AWFY has **multiple licenses**. Retain the per-file notices alongside the
[upstream license overview](LICENSE.md) and [SOM contributor list](AUTORS.md)
(spelled `AUTORS.md` upstream). These include MIT notices, the revised BSD
terms for Computer Language Benchmarks Game code and Apache 2.0 notices for
Google's Havlak code. See the upstream references for Mario Wolczko's Richards
and DeltaBlue. [Lua Richards](lua/richards.lua) also records an earlier
CC BY-NC-SA 1.0 notice and uncertainty about its applicability.

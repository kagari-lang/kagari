# Utilities and official packages

**Draft for review.** [API index and notation](../../standard-library-inventory.md#application-api-index)
· [Delivery order](../../implementation-roadmap.md#implementation-order)

## Utilities

Keep pure algorithms independent of live resources. Supply provider-backed
operations only where a named grant or an external data source is needed.
These sketches identify the smallest useful unit for each owner.

| Module | Proposed API | Acceptance boundary |
| --- | --- | --- |
| `std::compress` | `encode(input, codec, level)`, `decode(input, codec, output_limit)`, `Decoder.read(max)`, `Encoder.finish()` | Start with gzip and zlib, then optional zstd. Preserve partial IO errors. Check expanded bytes while decoding. Report incomplete streams and trailer errors. |
| `std::archive` | `Reader::open(source)`, `next_entry()`, `Entry.reader()`, `Writer.add(path, reader)`, `finish()`, `extract_into(dir, policy)` | ZIP and TAR. Reading metadata grants no disk writes. Reject escaping destinations, unsafe links and overwrite conflicts. Count expanded data across entries. |
| `std::digest` | `sha256(bytes)`, `Sha256::new()`, `update(chunk)`, `finish()`, `crc32(bytes)` | Use established implementations and published vectors. Stable output bytes differ from in-memory lookup Hash. CRC is only for accidental corruption. |
| `std::secrets` | `Entropy.bytes(count)`, `token_urlsafe(count)` | Same installed entropy source as UUID generation. Requests can fail. No deterministic fallback or automatic logging. |
| `std::decimal` | `Decimal::parse(text)`, `from_scaled(i64, scale)`, `checked_add`, `checked_mul`, `div(other, scale, rounding)`, `quantize(scale, rounding)` | Require explicit rounding on precision loss. Freeze precision and exponent bounds with accounting fixtures. No implicit float bridge. |
| `std::statistics` | `mean(values)`, `variance(values, mode)`, `median(values)`, `quantile(values, q, method)` | Specify sample versus population, empty input, nonfinite handling and interpolation. Single-pass mean and variance. Report materialization for order statistics. |
| `std::unicode` | `normalize(text, form)`, `graphemes(text)`, `boundaries(text)` | Pin the Unicode data version. Return UTF-8 byte boundaries. Existing String length stays byte-based. |
| `std::diff` | `lines(before, after)`, `unified(edits, context)` | Deterministic edits. Define tie order and return an explicit resource failure for unbounded work. |
| `std::collections` | [IndexMap and IndexSet](../../standard-library-inventory.md#7-indexmap-and-indexset), [BTreeMap and BTreeSet](../../standard-library-inventory.md#8-btreemap-and-btreeset), [BinaryHeap](../../standard-library-inventory.md#binaryheap), `Lru::new(capacity)`, `get`, `peek`, `put`, `remove` | Reuse the agreed insertion results. Preserve insertion, sorted or priority order as appropriate. LRU get promotes, peek does not. Do not add an internal runtime cache. |
| Collection algorithms | `join(separator)`, `partition(predicate)`, `unzip()`, `try_collect()`, `rev()` | Keep Vec outputs in Std. Choose one fallible collection protocol. Reverse requires a double-ended cursor. Do not collect silently just to reverse. |
| Numeric utilities | Integer extrema, sign tests, bit counts, checked logarithms, endian and radix conversion in the [numeric inventory](../../standard-library-inventory.md#3-numbers-and-booleans) | Coordinate with binary codecs. Select a supported constant owner for MIN and MAX. Do not change literal inference or arithmetic policy. |

The [process adapter](io.md#tools-and-later-adapters) enters with utilities.
[`kg test`](../../spec/toolchain-tools.md#script-testing) already runs selected
package tests serially; `-j` controls compilation only. Proposed fake clocks
and temporary directories are fixture providers, not prerequisites for the
runner. Use [SDK suites](../../spec/embedding-api.md#script-test-suites) for
application bindings.

## Official packages

Start with a local source dependency, a separately built KBC and a
stripped consumer. A package must list its exact provider requirements
and run without compiler source in the deployed host. Use ordinary package
resolution, export manifests and version selection. No implicit downloads,
built-in package-name dispatch or new registry is required.

| Candidate | Initial API and scenario | Additional dependency |
| --- | --- | --- |
| YAML | `parse(text)`, `decode<T>(text)`, `stringify(value)` for deployment configuration | Shared codec. Bound aliases and reject executable tags. |
| HTML and XML | `escape(text)`, `unescape(text)`, `XmlReader.next_event()`, `XmlWriter.finish()` | Explicit input. No automatic external entity fetch or script execution. |
| Spreadsheet | `Workbook.open(reader)`, `sheet(name)`, `rows()`, `write(writer)` for tabular interchange | Archive, XML, dates and decimal. No macro or formula execution. |
| Mail | `Message::new()`, `add_recipient`, `attach`, `Transport.send(message)` | Installed transport. Keep credentials and retry policy in the provider. |
| Localization | `Catalog.lookup(locale, key)`, `format_number(value, locale)`, `format_date(date, locale)` | Versioned locale data. No process-global locale changes. |
| Domain math | `Vector.dot`, `Matrix.mul`, `Geometry.intersects`, exact rational and large integer utilities | Demand-driven packages. Specify precision and overflow independently of scalar operators. |
| Developer tools | Scenario fixtures, timing and profile reports over selected entry points | Use the existing tooling roadmap. Keep profiling metadata optional in deployments. |

[Servers and external drivers](services.md#networks-and-drivers) can deliver
earlier through the same package path. Select additional packages from
real applications. None is a condition for completing the scale study.

# Files and tools

**Draft for review.** [API index and notation](../standard-library-inventory.md#application-api-index)
· [Service ownership and CLI](../stdlib-expansion-plan.md#running-an-application)
· [Next module group](time.md)

A batch program receives `input` and `output` mounts. It enumerates only the
input directory, reads matching files in chunks and stages a replacement
under the output directory. It requires no access to the caller's home
directory, working directory or environment.

## Paths

```text
std::path
  Style = Unix | Windows | Portable
  Path::parse(text: String, style: Style) -> Result<Path, PathError>
  Path { style() -> Style, text() -> String, components() -> Iterator<Component>
         is_absolute() -> bool, is_relative() -> bool
         file_name() -> Option<String>, file_stem() -> Option<String>
         extension() -> Option<String>, parent() -> Option<Path>
         join(child: Path) -> Result<Path, PathError>
         with_extension(ext: String) -> Result<Path, PathError>
         strip_prefix(base: Path) -> Option<Path>
         relative_to(base: Path) -> Result<Path, PathError>
         normalize() -> Result<Path, PathError> }
  Pattern::compile(glob: String) -> Result<Pattern, PatternError>
  Pattern.matches(path: Path) -> bool
```

Pure lexical values work in Wasm. Portable syntax uses slash-separated
components. Keep drive-relative paths, roots and UNC prefixes distinct.
Reject mismatched styles or roots for relative operations and rooted children
for join. Normalize dot segments lexically. Never authorize an operation
by normalizing a string. Glob `*` stays within one component and `**` spans
components. Traversal and expansion belong to a directory handle.

## Byte streams and terminals

Only [text output](../standard-library-inventory.md#14-host-services-and-tooling)
ships today: one `std::io` output binding serves `print` and `println`.
It grants neither input nor a second error stream. The other operations
below are proposed, and no stream implies a filesystem mount.

```text
std::io
  Reader.read(max: u64) -> Result<[u8], IoError>
  Reader.read_exact(count: u64) -> Result<[u8], IoError>
  Reader.read_to_end(limit: u64) -> Result<[u8], IoError>
  Writer.write(bytes: [u8]) -> Result<u64, IoError>
  Writer.write_all(bytes: [u8]) -> Result<(), IoError>
  Writer.flush() -> Result<(), IoError>
  Seek.seek(origin: Start(u64) | Current(i64) | End(i64)) -> Result<u64, IoError>
  copy(input: Reader, output: Writer, limit: u64) -> Result<u64, IoError>
  Cursor::new(bytes: [u8]) -> Cursor
  BufReader::new(source: Reader, capacity: u64) -> Result<BufReader, IoError>
  BufReader.read_line(limit: u64) -> Result<Option<String>, IoError>
  BufWriter::new(target: Writer, capacity: u64) -> Result<BufWriter, IoError>
  BufWriter.finish() -> Result<(), IoError>
  print(text: String) -> ()                 println(text: String) -> ()
  eprint(text: String) -> ()                eprintln(text: String) -> ()
  flush() -> Result<(), IoError>            flush_err() -> Result<(), IoError>
  read_line(limit: u64) -> Result<Option<String>, IoError>
```

Use owned byte chunks. A zero request returns immediately. A positive
read may be short and an empty success signals EOF. Exact reads report
UnexpectedEof. A nonempty write making zero progress fails. Preserve
partial byte counts in errors. An explicit limit never silently truncates
a successful whole-input read. Report invalid UTF-8 and byte position.
Line reads remove LF or CRLF, keep an unterminated final line, return
Some("") for an empty line and None only at EOF. Cursor owns a copy.
Buffered readers own read-ahead and writers own unflushed data. Finish
flushes and reports errors. Do not interleave direct reads with read-ahead.

Install stdout, stderr and stdin independently. Existing print and println
remain output operations with their current failure path. Check source
imports, stripped binding requirements and absent sinks independently.
Never expose additional stream operations through selecting a log sink.

## Mounted files

```text
std::fs
  read_dir_mount(name: String) -> Result<ReadDir, FsError>
  write_dir_mount(name: String) -> Result<WriteDir, FsError>
  ReadDir {
    exists(path: Path) -> Result<bool, FsError>
    metadata(path: Path) -> Result<Metadata, FsError>
    is_file(path: Path), is_dir(path: Path) -> Result<bool, FsError>
    read_dir(path: Path), walk_dir(path: Path) -> Result<Entries, FsError>
    glob(pattern: Pattern) -> Result<Entries, FsError>
    read_bytes(path: Path) -> Result<[u8], FsError>
    read_to_string(path: Path) -> Result<String, FsError>
    open_read(path: Path) -> Result<InputFile, FsError>
    read_lines(path: Path, line_limit: u64) -> Result<Lines, FsError>
  }
  WriteDir {
    open_write(path: Path, mode: CreateNew | Truncate | Append) -> Result<OutputFile, FsError>
    write_bytes(path: Path, bytes: [u8]) -> Result<(), FsError>
    write_string(path: Path, text: String) -> Result<(), FsError>
    append(path: Path, bytes: [u8]) -> Result<(), FsError>
    create_dir_all(path: Path), remove_file(path: Path), remove_dir_all(path: Path)
        -> Result<(), FsError>
    rename(source: Path, destination: Path) -> Result<(), FsError>
    replace_atomic(path: Path, bytes: [u8]) -> Result<(), FsError>
    stage(path: Path) -> Result<StagedFile, FsError>
  }
  copy(source: ReadDir, path: Path, destination: WriteDir, target: Path)
      -> Result<u64, FsError>
  Entries.next() -> Result<Option<Entry>, FsError>
  Lines.next() -> Result<Option<String>, FsError>
  Metadata { kind: FileKind, len: u64, readonly: bool }
  Entry { path: Path, kind: FileKind }
  StagedFile.commit(), StagedFile.abort() -> Result<(), FsError>
  InputFile.close(), OutputFile.close(), Lines.close(), Entries.close() -> Result<(), FsError>
```

The proposed call sequence for the directory report is shown below.
The example assumes direct conversions into the application's error type.

```text
source = fs::read_dir_mount("input")?
target = fs::write_dir_mount("output")?
matches = source.glob(Pattern::compile("**/*.log")?)?
report = target.stage(Path::parse("summary.txt", Portable)?)?
while the next entry is present
    lines = source.read_lines(entry.path, line_limit)?
    consume each line and write summary bytes through report.write_all
    lines.close()?
matches.close()?
report.commit()?
```

Use an application cleanup scope or an explicit abort on every early exit.
The above is a success-path sketch. A staged file implements Writer.
A mount owns the maximum whole-file read size. Files larger than this use
streaming reads. FsError adds the operation and mount-relative path to
IoError without disclosing a host path.

* Ship reads before mutations. ReadDir and WriteDir are independent grants.
  Files implement only granted Reader or Writer operations, Seek when
  supported, and fallible close. Entries and Lines are closeable cursors.
  End, failure and a closed cursor are distinguishable. No implicit sorting.
* Accept portable, relative mount paths. Reject escaping parents, absolute
  paths, device names and unrepresentable names. Enforce confinement during
  actual handle-relative resolution, including intermediate links, destination
  parents and concurrent replacement. If a platform cannot enforce it, omit
  the operation. Never follow directory links in recursive walks by default.
  Only NotFound maps to false for existence. Preserve permission errors.
* Normal writes can leave a prefix. Stage in the destination directory,
  flush and close before atomic replacement. Abort removes staging data.
  Never promise durability from rename alone or fall back to non-atomic
  replacement. Report cross-mount rename as unsupported.
* Tests include the final unterminated line, torn reads, partial write,
  denied operations, cancellation between chunks, link replacement and
  teardown with an outstanding cursor. Never claim a blocked syscall can
  be interrupted immediately.

## Tools and later adapters

| Module | Proposed API | Ownership and delivery |
| --- | --- | --- |
| `std::env` | `get(name) -> Result<Option<String>, EnvError>`, `args() -> [String]` | Host supplies immutable selected values. Missing differs from denied. No implicit working directory or environment mutation. |
| `std::args` | `Parser::new(name)`, `flag(name)`, `option(name)`, `subcommand(name)`, `parse([String]) -> Result<Matches, ArgError>`, `help()` | Pure parsing. Support repeated values, end of options and explicit unknown arguments. The script decides how to report usage. |
| `std::temp` | `file(dir)`, `directory(dir)`, `persist(target)`, `close()` | Use an explicitly granted scratch directory. Unique creation and cleanup are provider responsibilities. |
| `std::fs` after time and streams | `modified(path)`, `created(path)`, `accessed(path) -> Result<Option<Timestamp>, FsError>`, `watch(path) -> Stream<Change, FsError>` | Metadata can be unavailable. A watcher reports overflow and requires a rescan. Do not reuse compiler file discovery as script authority. |
| `std::process` with utilities | `Command::named(tool)`, `arg(text)`, `run() -> Future<Result<Output, ProcessError>>` | Allowlisted tools, argument vectors, explicit environment and working directory. Bound capture, reap on cancellation. A script may return an application status, never terminate its embedding process. |

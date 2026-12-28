# HTTP, persistence and network services

**Draft for review.** [API index and notation](../standard-library-inventory.md#application-api-index)
· [Installation](../stdlib-expansion-plan.md#installation-and-ownership)
· [Data formats](data.md) · [Async lifecycle](time.md)

The initial delivery supports a CLI job with an installed HTTP client and
one named SQLite database. Parse a response, validate the data and only
then start the transaction. Avoid holding a database lease during an
unrelated request. A failed import can be retried by business key after
checking what the previous transaction committed.

## URL and identifiers

```text
std::url
  Url::parse(text: String) -> Result<Url, UrlError>
  Url { scheme(), host(), port(), path(), fragment()
        join(relative: String) -> Result<Url, UrlError>
        query_pairs() -> Iterator<(String, String)>
        with_query(pairs: [(String, String)]) -> Result<Url, UrlError>
        to_string() -> String }
  encode_component(text: String) -> String
  decode_component(text: String) -> Result<String, UrlError>
std::uuid
  Uuid::parse(text: String) -> Result<Uuid, IdError>
  Uuid::from_bytes(bytes: [u8]) -> Result<Uuid, IdError>
  Uuid { to_bytes() -> [u8], to_string() -> String }
  v4(source: Entropy) -> Result<Uuid, EntropyError>
```

Use one URL parser for authorization and transport. Preserve repeated query
keys and distinguish an omitted port from an explicit port. Specify
percent decoding separately from form decoding. Parsing a URL performs
no resolution. UUID bytes are exactly 16 bytes in network order. Formatting
uses lowercase hyphenated text. Parsing and comparison are pure. For v4,
deliver a minimal installed entropy source here, then expose general
[secure randomness](packages.md#utilities) later. Never use seeded Rng for it.

## HTTP client

```text
std::http
  client(name: String) -> Result<Client, HttpError>
  Request::new(method: Method, url: Url) -> Request
  Request { headers: Headers, body: Empty | Bytes([u8]), timeout: Option<Duration> }
  Headers { append(name, value), set(name, value), remove(name)
            get_all(name: String) -> [String] }
  Client.send(request: Request) -> Future<Result<Response, HttpError>>
  Client.get(url: Url) -> Future<Result<Response, HttpError>>
  Response { status: StatusCode, headers: Headers
             bytes(limit: u64) -> Future<Result<[u8], HttpError>>
             text(limit: u64) -> Future<Result<String, HttpError>>
             close() -> Future<Result<(), HttpError>> }
  Response.json<T: Deserialize>(limit: u64) -> Future<Result<T, HttpError>>
```

* Support GET, POST, PUT, DELETE, PATCH and HEAD. Validate header bytes
  before sending, match names case-insensitively and keep repeated values.
  Header mutation is fallible. A request builder may supply JSON and form
  encoding when their modules are selected. Keep JSON out of plain HTTP
  imports by using an extension over the body reader.
* Rust owns connection pooling, TLS, DNS and proxy policy. A named grant
  restricts destinations, methods, redirects and credentials. Validate
  the actual destination at connection time and every redirect. Do not
  transfer credentials across origins implicitly. Redact sensitive fields
  in errors and logs. Installing this client gives no socket or listener.
* The proposed Script wrapper calls the [Native producer](../spec/embedding-api.md#registering-asynchronous-native-functions)
  on first drive. Edits through request aliases before that call are visible;
  the call snapshots owned arguments, so later edits cannot change the send.
* HTTP status including 404 or 500 is a response. Distinguish invalid
  request, resolution, connection, TLS, deadline, denied destination, body
  limit and decoding failures. Do not retry a mutation automatically.
  Apply limits to consumed and expanded
  bytes. A response has a single consumable body shared by aliases. Release
  it on completion, close, failed decoding or cancellation.

## SQL and SQLite

```text
std::sql
  Value = Null | Integer(i64) | Real(f64) | Text(String) | Blob([u8])
  Params = Positional([Value]) | Named([(String, Value)])
  Row { get(index: u64) -> Result<Value, RowError>
        named(name: String) -> Result<Value, RowError> }
  trait FromRow { from_row(row: Row) -> Result<Self, RowError> }
  Executor {
    execute(sql: String, args: Params) -> Future<Result<Change, DbError>>
    query(sql: String, args: Params) -> Future<Result<Rows, DbError>>
    query_one<T: FromRow>(sql: String, args: Params) -> Future<Result<Option<T>, DbError>>
  }
  Rows.next() -> Future<Result<Option<Row>, DbError>>
  Rows.close() -> Future<Result<(), DbError>>
  Database.begin() -> Future<Result<Transaction, DbError>>
  Transaction.commit(), Transaction.rollback() -> Future<Result<(), DbError>>
  Database.close() -> Future<Result<(), DbError>>
std::sqlite
  open(name: String) -> Future<Result<Database, DbError>>
```

Database and Transaction provide the Executor operations. Keep generic
row conversion in Script above a concrete driver. A service maps the name
to a file, in-memory database or pool and owns the permissions for database
side files. Do not expose an arbitrary filename, attachment or extension
loading through a grant. Bind parameters separately. Keep placeholder
dialects provider-specific. A SQL NULL, no row, multiple rows, duplicate
column name and conversion failure are five distinct outcomes.

Rows drive bounded batches on demand. Produce owned rows before releasing
the driver borrow. Change reports affected rows and an optional generated
ID. A transaction uses one connection until completion. Prevent conflicting
in-flight operations and commit with active cursors. Share final state
across handle aliases. On abandonment request rollback and withhold the
connection from the pool until cleaned or discarded. A lost commit reply
can be OutcomeUnknown. Never claim rollback of a completed commit.

```text
input.csv → CSV reader → validate row → parameterized insert → commit batch
                               │                 │
                               └──── failure ────┴──→ rollback current batch
```

Document whole-file versus per-batch atomicity in the example. Check empty
input, a malformed row after a successful statement, a duplicate business
key and a cancelled wait. Test reconnect without reusing stale handles.

## Networks and drivers

Deliver these after the HTTP client, clocks, database lifecycle and
[asynchronous streams](time.md#channels-and-asynchronous-streams).
The names below are proposed operations grouped by owner. External waits
return `Future<Result<T, E>>`. A stream has one active reader.

| Owner | Operations | Required behavior |
| --- | --- | --- |
| `std::net` | `IpAddr::parse`, `SocketAddr::parse`, `Resolver.lookup(host, port)`, `Tcp.connect(address)`, `Listener.accept()`, `Udp.send_to(bytes, address)`, `recv_from(max)` | Pure address values. Separate resolve, connect, bind and accept grants. Keep datagram boundaries and report truncation. |
| `std::tls` | `Connector.connect(stream, server_name)`, `Acceptor.accept(stream)`, `close()` | Provider owns certificate validation, trusted roots and private keys. No script-visible private keys or unchecked peer mode. |
| `std::websocket` | `connect(url)`, `send(Text or Binary)`, `next()`, `close(code, reason)` | Bounded frames and assembled messages, ping handling, explicit close and disconnect. |
| HTTP streaming | `Response.chunks()`, `Request::stream(source)`, multipart form writer | One body owner. Demand-driven reads and backpressure. Never replay a consumed upload on redirect. |
| Official HTTP server | `Router.route(method, path, handler)`, `serve(listener, router)`, `shutdown(deadline)` | Request parameters, JSON, middleware and upgrade support. Listener, static directory and outbound requests are independently authorized. Admit handlers on the actor driver. |
| PostgreSQL and MySQL packages | `connect(name)`, SQL Executor, vendor-specific value codecs | Preserve driver errors and database types. No implicit float conversion of exact decimals. |
| Redis package | `get(key)`, `set(key, bytes, ttl)`, `delete(key)`, `pipeline(operations)` | Binary values and optional expiration. Partial pipeline failure differs from transactional rollback. |

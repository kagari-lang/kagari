<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/horizontal-dark.svg">
    <img src="assets/brand/horizontal-light.svg" width="340" alt="Kagari">
  </picture>
</h1>

<p align="center">
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p align="center">
  面向 Rust 宿主应用的静态类型、GC 驱动嵌入式脚本语言 ——<br>
  围绕<strong>共享 <code>Program</code> 与隔离 Actor 堆</strong>、<strong>保状态实时热更新</strong>、<br>
  <strong>安全低样板 Rust 互操作</strong>以及 <strong>Cranelift JIT / 原生 AOT 执行</strong>从零设计。
</p>

---

## 为什么选择 Kagari？

多数嵌入式脚本语言往往在类型安全、执行速度、工具链与线上热更新之间被迫取舍。Kagari 面向长期运行的 Rust 宿主（游戏服务器逻辑、插件宿主、编辑器、模拟与工具）原生构建：

```text
                       ┌─► Actor 1  (独立 GC 堆 + ActorData<Room>, 线程 A)
  Program ─────────────┼─► Actor 2  (独立 GC 堆 + ActorData<Room>, 线程 B)
  (Send + Sync:        └─► Actor N  (独立 GC 堆 + ActorData<Room>, 线程 N)
   已验证字节码、
   Cranelift JIT 机器码、◄── program.reload_source / reload_files / reload_inputs
   热更新分发表)             (原子实时发布：保留 static、堆对象与既有闭包)
```

- **一次编译，多处共享（`Program` 共享 + Actor 隔离）：** 单个 `Send + Sync` 的 `Program` 在任意数量的隔离 Actor 间共享已验证字节码、Cranelift JIT 机器码与热更新分发表。每个 Actor 独占独立的精确追踪 GC 堆且满足 `Send`，可自由在宿主工作线程间调度，**无全局 GC 停顿锁**。
- **一等公民热更新：** 在线替换函数与方法实现，同时完整保留持久化 `static` 状态、脚本堆对象、已创建的闭包和挂起中的 `Future`。普通调用立即路由到新实现；编译或校验失败时原子回滚，绝不污染线上状态。
- **安全且低样板的 Rust ↔ 脚本互操作：** 宿主状态留在脚本堆外，通过 `#[derive(KagariValue)]`、`#[derive(HostType)]`、`#[derive(SharedType)]`、`ActorData`、零拷贝 `&mut [T]` 数值切片借用与作用域/持久宿主句柄直接交互——绝不向 GC 泄露原始 Rust 引用，脚本侧也无需写生命周期标注。
- **多后端高性能与零编译器部署：** 同一份可独立验证的字节码支持解释器 VM、Cranelift Eager/Tiered JIT 与原生 AOT 产物；宿主可关闭编译器特性（`--no-default-features`）直接加载无源码的 `.kbc` / `.kapp` 制品。
- **开箱即用的完整工具链：** 内置 `kg` CLI（`check`/`fmt`/`lint`/`test`/`build`/`inspect`）、`kagari-analyzer` LSP（渐进推导补全、`rust-analyzer` 风格 Split-Edit 后缀补全 `.if`/`.for`/`.val`/`.match`、泛型参数提示、重构、可运行 CodeLens）、VS Code 与 Zed 插件、DAP 调试器以及浏览器 WASM Playground。

---

## 核心特性一览

### 1. 共享 `Program`、隔离 Actor 与保状态热更新

编译一次即可跨线程驱动多个隔离 Actor，线上修复业务公式时状态与闭包均不丢失：

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile(r#"
        static var HITS: i32 = 0;

        fn bonus(x: i32) -> i32 { x + 1 }

        pub fn hit(x: i32) -> i32 {
            HITS += 1;
            bonus(x) + HITS
        }
    "#)?;

    let hit = program.bind::<(i32,), i32>("hit")?;

    // 一个共享 Program 驱动多个隔离 Actor（各自拥有独立 GC 堆与状态）。
    let mut room_a = program.actor();
    let mut room_b = program.actor();
    assert_eq!(room_a.call(hit, (10,))?, 12); // bonus(10)=11, HITS=1
    assert_eq!(room_b.call(hit, (10,))?, 12); // 状态隔离：HITS=1

    // 原子热更新：活跃 Actor 保留状态并在下次外层调用自动采用新代码；
    // 已创建的闭包/Future 保留既有函数体与环境，其内部普通调用立即切到新实现。
    program.reload_source(r#"
        static var HITS: i32 = 0;

        fn bonus(x: i32) -> i32 { x * 2 }

        pub fn hit(x: i32) -> i32 {
            HITS += 1;
            bonus(x) + HITS
        }
    "#)?;

    assert_eq!(room_a.call(hit, (10,))?, 22); // HITS 保留（变为 2），bonus(10)=20
    assert_eq!(room_b.call(hit, (10,))?, 22);
    Ok(())
}
```

- 需要某个 Actor 固定在初始镜像而不随热更新切换时，可使用 `program.fixed_actor()`。
- 支持磁盘包（`compile_package`）、内存/网络虚拟源码包（`HostSourcePackage` / `PackageInput::captured`）以及无源码字节码（`load_bytes`），并可选开启持久化编译缓存。
- 详见 [模块激活与热更新规范](docs/spec/module-activation.md) 与端到端 [隔离插件宿主示例](crates/kagari/examples/plugin_host/main.rs)。

### 2. 安全、顺手的 Rust ↔ 脚本互操作

直接用强类型闭包暴露宿主对象、Actor 私有数据、零拷贝数值切片与取消令牌，编译期校验签名、运行期守住借用冲突与生命周期安全：

```rust
use kagari::prelude::*;
use kagari::advanced::CancellationToken;

#[derive(HostType)]
struct World {
    damage_scale: i32,
}

#[derive(KagariValue)]
#[kagari(value_struct)]
struct Hit {
    base: i32,
}

struct Room {
    total_damage: i32,
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |m| {
            m.host_type::<World>()?;
            m.value_type::<Hit>()?;

            // 可选前置注入 &CancellationToken 与 ActorData<&mut T>，
            // 直接借用 &mut HostType、&str、按值结构体以及零拷贝 &mut [i32] 切片。
            m.func(
                "apply_aoe",
                |cancel: &CancellationToken,
                 ActorData(room): ActorData<&mut Room>,
                 world: &mut World,
                 hit: Hit,
                 targets: &mut [i32]| {
                    cancel.check()?;
                    let dmg = hit.base * world.damage_scale;
                    for hp in targets.iter_mut() {
                        *hp = (*hp - dmg).max(0);
                        room.total_damage += dmg;
                    }
                    Ok::<_, NativeFault>(room.total_damage)
                },
            )?;
            Ok(())
        })?
        .build()?;

    let program = engine.compile(r#"
        use game::{World, Hit, apply_aoe};

        pub fn cast(world: World, hps: [i32]) -> i32 {
            apply_aoe(world, Hit { base: 15 }, hps)
        }
    "#)?;

    let cast = program.bind_scoped::<World, (Vec<i32>,), i32>("cast")?;
    let mut actor = program.actor_with_data(Room { total_damage: 0 });
    let mut world = World { damage_scale: 2 };

    // 单次栈借用：零注册开销，调用返回后自动撤销句柄。
    let total = actor.scope_host(&cast, &mut world, (vec![100, 20],))?;
    assert_eq!(total, 60);
    Ok(())
}
```

按场景选择合适的互操作通道：

| 机制 | 适用场景 | 安全与分配模型 |
| --- | --- | --- |
| `#[derive(KagariValue)]`（`struct` / `value struct` / `enum`） | 跨边界按值传递的中小型数据结构 | 字段级受检编解码；天然支持 `String`、`Option`、`Vec` 与嵌套记录 |
| `#[derive(SharedType)]`（`Shared<T>`、`SharedList`、`SharedMap`） | 脚本高频只读查询的宿主配置表 / 数据视图 | 标量字段直读，无需整表拷贝到脚本堆 |
| `#[derive(HostType)]`（`scope_host` / `register_host` + `HostRoot<T>`） | 需要被脚本操作的有状态 Rust 服务与资源 | 位于 GC 堆外；动态检查读写借用冲突；持久句柄支持跨调用与跨 `async` 挂起并可显式 `remove_host` |
| `m.func` 上的 `&[T]` / `&mut [T]` | 物理、网格、音频、批处理等大吞吐数值数组 | 直接零拷贝借用脚本数值数组，附带别名冲突校验 |

Rust 侧也可直接通过 `program.bind_struct`、`bind_method`、`bind_async_method` 与 `actor.get` / `actor.set` 类型安全地操作脚本 `struct` / `value struct` 实例。详见 [嵌入 API 规范](docs/spec/embedding-api.md) 与 [宿主互操作规范](docs/spec/host-interop.md)。

---

## 性能实测速览

测试环境：Windows 11 x64，Intel Core i9-12900K，`rustc 1.101.0`，工作区 Release Fat LTO。每项均附完整可复现报告、对照组与已知限制（总索引见 [docs/performance-baseline.md](docs/performance-baseline.md)）：

| 工作负载 | 实测结果 | 报告与说明 |
| --- | --- | --- |
| **宿主 → 脚本预绑定同步调用** | **72–76 ns**（VM）· **117–120 ns**（Cranelift JIT） | Rust→Kagari `add(n)` 单次往返（[runtime.md](docs/performance/runtime.md)） |
| **紧凑循环（1,000 次 `i32` 累加）** | **4.11 µs**（VM）→ **374 ns**（Cranelift JIT，**约 11×**） | 同一预绑定调用路径（[runtime.md](docs/performance/runtime.md)） |
| **单函数在线热更新** | **0.87 ms**（VM）· **1.10 ms**（JIT） | Actor 采用前的单函数编译与发布耗时（[runtime.md](docs/performance/runtime.md)） |
| **50 个隔离插件缓存冷启动** | **2,618 ms → 109 ms**（工作集仅 **12.6 MiB**） | 启用显式编译缓存，解释器模式（[plugin-host.md](docs/performance/plugin-host.md)） |
| **50 个隔离插件批量热更新** | **约 17–18 ms**（全部 50 个，保留既有闭包） | 后续实时更新耗时；缓存命中后的首次编辑需恢复基线（[plugin-host.md](docs/performance/plugin-host.md)） |
| **宿主共享标量扫描（4,096 行）** | **80.6 µs / 0 分配**（比通用回调降低 **69.7%**） | `SharedType` 类型化标量直读快路径，解释器模式（[host-interop.md](docs/performance/host-interop.md)） |
| **AWFY JIT 对比预热 HotSpot（Java 17 C2）** | Mandelbrot **0.81×** · Richards **0.78×** · Sieve/Towers/Permute/Queens/NBody **1.36–1.50×** · 14 项几何平均 **1.83×** | 回绕算术、全原生 Cranelift JIT；GC 密集宏基准持续优化中（[native-workloads.md](docs/performance/native-workloads.md)） |

复现步骤见 [基准测试指南](benchmarks/README.md)。

---

## 语言速览

Rust 风格的静态类型系统结合 Kotlin 风格的共享对象手感 —— 脚本中**无需手写生命周期参数或借用检查标注**：

```kagari
#[derive(PartialEq)]
value struct Point {            // 不可变按值快照
    val x: i32,
    val y: i32,
}

struct Entity {                 // 共享 GC 托管引用对象
    var pos: Point,
    var hp: i32,
}

enum Command { Move(i32, i32), Damage(i32) }

trait Score { fn score(self) -> i32; }

impl Score for Entity {
    fn score(self) -> i32 { self.pos.x + self.pos.y + self.hp }
}

fn apply(entity: Entity, cmd: Command) -> Result<i32, String> {
    match cmd {
        Command::Move(dx, dy) => {
            entity.pos = Point { x: entity.pos.x + dx, y: entity.pos.y + dy };
            Ok(entity.hp)
        },
        Command::Damage(dmg) => {
            if dmg < 0 { return Err("negative damage"); }
            entity.hp -= dmg;
            Ok(entity.hp)
        },
    }
}

fn run() -> Result<i32, String> {
    val hero = Entity { pos: Point { x: 2, y: 3 }, hp: 100 };
    apply(hero, Command::Move(4, 1))?;
    apply(hero, Command::Damage(20))?;
    Ok(hero.score())
}
```

- **显式执行语义：** 定宽数值类型（`i8`–`i64`、`u8`–`u64`、`f32`/`f64`），默认开启整数溢出检查（`--release` 回绕 `+`/`-`/`*`/一元 `-`，同时保持除法、移位与数组越界受检），原生支持泛型、Trait、关联类型、`Option`/`Result` + `?`、闭包以及带结构化 `join` 的 `async`。
- 更多示例见 [可运行示例](examples/README.md)、[语言指南与浏览器 Playground](site/README.md) 以及 [形式文法](docs/kagari.ebnf)。

---

## 工具链与编辑器体验

Kagari 提供完整的工程化工具链，而不只是一个裸解释器：

- **CLI（`kg`）：** `new` / `init`、`check`、`fmt`、`lint`、`test`、`run`（解释器或 `--jit=eager|tiered`）、`compile`（`.kbc`）、`build --app`（自包含 `.kapp`）、`build --aot`（原生 AOT）、`inspect` 与 `dap`。
- **语言服务器（`kagari-analyzer`）：** 单写者不可变快照架构，支持多包工作区、渐进式类型推导补全（如 `HashMap::new(); m.`）、Split-Edit 后缀补全（`.if`/`.not`/`.val`/`.var`/`.for`/自动展开分支的 `.match`/`.return`/`.await`）、泛型参数提示、跨工作区重命名与模块文件联动重命名、常用重构与辅助（`Extract`/`Inline`、`Invert if`、`Generate impl`、`if val → match`、`Join Lines`、`Move Item`、输入时格式化）、Inlay Hints、语义高亮与能力协商的可运行 CodeLens。
- **编辑器插件与调试：** 提供 [VS Code](editors/vscode/README.md)（内置 DAP 调试集成）与 [Zed](editors/zed/README.md) 扩展。

---

## 快速上手

0.1 版的 Rust SDK 包名为 `kagari`（`cargo add kagari@0.1`），命令行工具包名为 `kagari-cli`（`cargo install --locked kagari-cli --version 0.1`）。在这两个版本发布之前，请按下文从源码构建。

### 命令行（`kg`）

使用 `cargo build --release -p kagari-cli --bin kg` 构建（默认包含 Cranelift JIT；添加 `--no-default-features` 可构建纯 VM 二进制；设置 `CARGO_PROFILE_RELEASE_LTO=false` 可加快本地链接）。

```sh
# 创建并运行一个 Kagari 包
kg new hello && cd hello && kg run

# 检查、格式化、Lint 与测试
cargo run -p kagari-cli -- check examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- fmt examples/syntax/value-struct.kgr --check
cargo run -p kagari-cli -- lint examples/syntax/value-struct.kgr -D warnings
kg test

# 使用解释器或 Cranelift 分层 JIT 运行
cargo run -p kagari-cli -- run examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- run --jit=tiered examples/syntax/value-struct.kgr

# 打包为无源码自包含 .kapp 应用并运行
cargo run -p kagari-cli -- build --app -o app.kapp path/to/main.kgr
cargo run -p kagari-cli -- run app.kapp
```

### Rust SDK 示例

```sh
# 端到端隔离插件宿主：包含实时热更新与编译缓存
cargo run -p kagari --features cancellation --example plugin_host

# 查看更多 SDK 示例（宿主互操作、作用域/持久句柄、异步任务、AOT 等）
ls crates/kagari/examples
```

- **按需启用特性：** `stdlib`、`jit`、`cancellation`、`serde`、`aot-load` 均为可选 Cargo feature。
- **无编译器运行时：** 关闭默认特性（`--no-default-features`），通过 `engine.load_bytes(bytes)` 直接加载经校验的预编译字节码。

---

## 文档与项目状态

Kagari 目前处于 **pre-1.0 未发布阶段**，已具备端到端可运行管线（前端、Sema、MIR、可独立验证的 `.kbc`/`.kapp` 字节码、VM、GC、热更新、LSP 分析器、格式化/Lint、DAP 调试器、Cranelift JIT/AOT 及浏览器 WASM Playground）。行为以仓库规范为准，架构与性能仍在持续打磨演进。

| 主题 | 文档 |
| --- | --- |
| 完整文档索引 | [docs/README.md](docs/README.md) |
| 项目目标与架构 | [docs/project_goal.md](docs/project_goal.md)、[docs/architecture.md](docs/architecture.md) |
| 语言与运行时规范 | [docs/spec/syntax.md](docs/spec/syntax.md)、[docs/spec/value-semantics.md](docs/spec/value-semantics.md)、[docs/spec/runtime.md](docs/spec/runtime.md) |
| 嵌入、互操作与热更新规范 | [docs/spec/embedding-api.md](docs/spec/embedding-api.md)、[docs/spec/host-interop.md](docs/spec/host-interop.md)、[docs/spec/module-activation.md](docs/spec/module-activation.md) |
| JIT、AOT 与工具链规范 | [docs/spec/jit.md](docs/spec/jit.md)、[docs/spec/aot.md](docs/spec/aot.md)、[docs/spec/toolchain-tools.md](docs/spec/toolchain-tools.md)、[docs/architecture/lsp.md](docs/architecture/lsp.md) |
| 性能证据与评审记录 | [docs/performance-baseline.md](docs/performance-baseline.md)、[docs/review.md](docs/review.md) |
| 路线图与贡献规范 | [docs/implementation-roadmap.md](docs/implementation-roadmap.md)、[AGENTS.md](AGENTS.md) |

**约定** · <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kgr-dark.svg"><img src="assets/icons/kgr-light.svg" width="16" alt=""></picture> 源文件 `.kgr`
· <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kbc-dark.svg"><img src="assets/icons/kbc-light.svg" width="16" alt=""></picture> 可链接包 `.kbc`
· <img src="assets/icons/kapp.svg" width="16" alt=""> 独立应用 `.kapp`
· CLI `kg` · Rust SDK crate `kagari`。

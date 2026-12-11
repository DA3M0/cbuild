# cbuild

**一个声明式、无包管理器、单二进制的 C/C++ 构建系统。**

用 Rust 编写，面向 Linux。`cbuild.toml` 进，产物出——中间不生成 Ninja/Makefile，不嵌脚本语言，不联网下载任何东西。

```console
$ cbuild new myapp && cd myapp && cbuild build
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (2 rebuilt, 0 reused, profile debug)
$ ./build/debug/app
hello from cbuild
```

## 为什么是 cbuild

CMake 太重，Makefile 太原始，Bazel 对小团队是灾难。cbuild 的答案是做减法：

- **一个 TOML 文件就是全部**。没有脚本语言、没有宏、没有 `find_package`。图是确定性的，所以增量构建可以基于内容哈希而不是文件时间戳。
- **不管理依赖**。你的依赖要么在仓库里（嵌套 target、vendored 源码），要么在系统里（`-lpthread`），要么由你自己的代码生成命令产出。cbuild 不碰网络。
- **单二进制，零配置文化**。CI、同事、新机器——拷一个 2 MB 的静态可执行文件就能构建一切。

### 与常见工具的关系

| | cbuild | CMake | Make | Bazel |
|---|---|---|---|---|
| 配置 | TOML | 自有 DSL | Makefile | Starlark |
| 依赖模型 | 仓库内 + 系统库 | FetchContent 乱象 | 手写 | 远程仓库 |
| 增量依据 | 内容哈希 | 生成器各异 | mtime | 内容哈希 |
| 产物 | 直接构建 | 生成中间脚本 | 直接构建 | 直接构建 |
| 上手 | 5 分钟 | 数小时 | 数天 | 数天 |

## 安装

从 [Releases](https://github.com/DA3M0/cbuild/releases) 下载（推荐，musl 版全静态、任何发行版可跑）：

```sh
tar xzf cbuild-*-x86_64-unknown-linux-musl.tar.gz
sudo install cbuild-*/cbuild /usr/local/bin/
```

或从源码构建（需要 Rust 1.85+，约 1 分钟）：

```sh
git clone https://github.com/DA3M0/cbuild && cd cbuild
cargo build --release
```

## 命令

| 命令 | 作用 |
|---|---|
| `cbuild new <name>` / `init` | 脚手架新项目 / 初始化当前目录 |
| `cbuild build [target] [-p prof] [-j N] [-v]` | 增量构建 |
| `cbuild run [target] -- args` | 构建并运行，参数透传 |
| `cbuild test [pattern]` | 构建并运行所有 `test = true` 的目标 |
| `cbuild compiledb [-p prof]` | 生成 `compile_commands.json`（clangd 即插即用） |
| `cbuild graph [--dot]` | 依赖图（树形 / Graphviz DOT） |
| `cbuild clean [-p prof] [--all]` | 清理产物 |

## 配置

```toml
[project]
name = "myapp"
default-target = "app"

[profile.release]              # 内置 debug/release，同名叠加
flags = ["-O3", "-flto"]
link-flags = ["-flto"]         # release 自动带 -DNDEBUG

[target.app]
type = "executable"            # executable / static / shared / interface / custom
sources = ["src/**.cpp", "!src/legacy/**"]   # glob + ! 排除
includes = ["include"]         # 公开传递给依赖方
defines = ["APP_VERSION=\"1.0\""]
links = ["m", "pthread"]       # -l 链接，沿闭包汇入最终链接行
warnings = "extra"             # none / basic / extra / strict

[target.core]
type = "shared"
abi-version = "3"              # libcore.so.3 + libcore.so 符号链接 + 自动 soname
sources = ["core/**.cpp"]

[target.codegen]               # 代码生成命令进依赖图
type = "custom"
command = ["sh", "tools/gen.sh"]
inputs = ["tools/gen.sh"]      # 指纹覆盖 inputs 内容
outputs = ["gen/gen.cpp", "gen/gen.h"]  # .cpp 自动成为依赖方的编译单元
includes = ["gen"]

[target.core-tests]
type = "executable"
sources = ["tests/**.cpp"]
deps = ["core"]
test = true
```

语义速查：

- **传递**：`includes`/`defines` 沿依赖链传递；`links` 从整个闭包收集；`.a`/`.so` 按逆拓扑序进链接行
- **shared**：自动 soname 与 `$ORIGIN` rpath，产物挪目录仍可运行
- **custom**：`GEN` 节点，指纹 = 命令 + `inputs` 内容 + 上游指纹；`outputs` 被删会强制重跑
- **增量**：指纹 = 命令 + 源内容 + 递归头依赖（编译器 `-MMD` 自报）+ 编译器版本。`touch` 不触发重编，改一行精确重编受影响单元

## 真实项目验证

| 项目 | 规模 | 验证内容 |
|---|---|---|
| [fmt](https://github.com/fmtlib/fmt) | 模板极重 | 构建、运行、增量矩阵 |
| [spdlog](https://github.com/gabime/spdlog) | 10 TU + bundled fmt | 精确增量：单文件改动只重编 3/10 节点 |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | **325 节点**，C/C++ 混编 + OpenMP | 构建成功，`llama-bench` 真实推理（pp64 854 t/s） |

llama.cpp 是用 [examples/llama.cpp](examples/llama.cpp) 里约 90 行配置完成的，这次实测还揪出并修复了一个 obj 命名碰撞 bug（同目录 `x.c`/`x.cpp`）。

## 工作原理

```
cbuild.toml ──► config（解析 + 校验 + profile 合并）
            ──► graph（目标闭包展开为拓扑序 DAG，逐节点装配完整命令）
            ──► schedule（并行调度：就绪队列 + 指纹跳过 + 临时文件安装）
            ──► executor（进程执行，输出按节点原子缓冲）
```

- **指纹驱动**：每个节点 blake3 哈希其完整输入，命中即跳过，状态存于 `build/<profile>/.cbuild/state`
- **安全产物**：所有产物先写 `*.cbuild-tmp`，命令成功后 rename——构建被强杀也不会留下"指纹说新鲜、内容是半成品"的产物
- **干净取消**：第一次 Ctrl-C 停止派发并等在跑的编译完成，第二次立即退出

## 设计边界

**做的**：Linux、gcc/clang、仓库内依赖、系统 `-l` 链接、代码生成、并行、增量、缓存友好的指纹设计。

**明确不做的**：包管理器与任何隐式网络访问；脚本语言配置；Windows/MSVC（暂定）；生成 Ninja/Makefile。

**当前限制**：无跨编译（`--target`/sysroot）、无 `install` 规则、无编译缓存（指纹已兼容）、生成文件需自行准备（见 [examples](examples/)）。

## 开发

```sh
cargo test        # 45 个测试，含真实编译器端到端与全部增量场景
cargo clippy      # 零告警基线
```

推 `v*` tag 自动触发 [Release workflow](.github/workflows/release.yml)：测试 → gnu/musl 双目标构建 → 发布产物。

## License

[Apache-2.0](LICENSE)

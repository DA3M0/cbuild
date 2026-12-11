# cbuild

一个用 Rust 编写的、**声明式、无包管理器、单二进制**的 C/C++ 构建系统，面向 Linux。

不生成 Ninja/Makefile，不嵌脚本语言，不做依赖下载——只把 `cbuild.toml` 变成一张完全解析的依赖图，然后正确、并行、增量地执行它。

```
$ cbuild new myapp && cd myapp && cbuild build
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (2 rebuilt, 0 reused, profile debug)
$ ./build/debug/app
hello from cbuild
```

## 特性

- **纯声明式 TOML**：无脚本、无 eval，配置可参与指纹计算；未知字段直接报错
- **内容哈希增量**：指纹 = 命令 + 源内容 + 递归头依赖内容（编译器 `-MMD` 自报）+ 编译器版本。`touch` 不触发重编，改一行精确重编受影响单元
- **并行调度**：DAG 就绪队列 + 工作线程池，`-j` 控制；产物先写临时文件成功后 rename，强杀不留半成品；Ctrl-C 一次优雅收尾、两次立即退出
- **五种 target**：`executable` / `static` / `shared` / `interface` / `custom`（代码生成命令进依赖图）
- **shared 库细节**：自动 soname、`abi-version` 产出 `lib<name>.so.<N>` + 开发符号链接、`$ORIGIN` 相对 rpath
- **glob 排除**：`"src/**.cc", "!src/fmt.cc"` 语法，真实项目必备
- **按节点缓冲输出**：并行编译器的输出原子输出，不交错
- **工具链**：自动探测 gcc/clang（`$CC`/`$CXX` → `[toolchain]` → 回退链）；编译器原位升级自动全量重编

## 安装

```sh
git clone https://github.com/DA3M0/cbuild && cd cbuild
cargo build --release        # 产物: target/release/cbuild
```

或从 [Releases](https://github.com/DA3M0/cbuild/releases) 下载预编译包（gnu / musl 静态）。

## 快速上手

```sh
cbuild new myapp     # 创建目录并脚手架；cbuild init 则在当前目录初始化
cbuild build         # 增量构建 default-target
cbuild run -- --arg  # 构建并运行，参数透传
cbuild test          # 构建并运行所有 test = true 的 executable
cbuild compiledb     # 生成 compile_commands.json（clangd 即插即用）
cbuild graph --dot   # 依赖图（文本树或 Graphviz DOT）
cbuild clean [--all]
```

所有构建类命令支持 `-p <profile>`（默认 debug）和 `-j <N>`（默认 CPU 核数）。

## 配置概览

```toml
[project]
name = "myapp"
default-target = "app"

[profile.debug]
cxx-standard = "c++20"
flags = ["-O0", "-g"]

[profile.release]          # 内置 debug/release，同名叠加；release 自带 -DNDEBUG
flags = ["-O3", "-flto"]
link-flags = ["-flto"]

[target.app]
type = "executable"
sources = ["src/**.cpp", "!src/legacy/**"]
includes = ["include"]          # 公开传递给依赖方
defines = ["APP_VERSION=\"1.0\""]
links = ["m", "pthread"]        # -l 链接，沿闭包汇入最终链接行
warnings = "extra"              # none / basic / extra / strict
test = true                     # cbuild test 跑它

[target.core]
type = "shared"
abi-version = "3"               # libcore.so.3 + libcore.so 符号链接
sources = ["core/**.cpp"]
deps = ["util"]

[target.codegen]                # 代码生成进依赖图
type = "custom"
command = ["sh", "tools/gen.sh"]
inputs = ["tools/gen.sh"]
outputs = ["gen/gen.cpp", "gen/gen.h"]
includes = ["gen"]              # 生成的 .cpp 自动成为依赖方的编译单元
```

传递语义：`includes`/`defines` 沿依赖链传递；`links` 从整个闭包收集；归档/链接输入按逆拓扑序排列保证符号解析。

## 真实项目验证

| 项目 | 规模 | 结果 |
|---|---|---|
| [fmt](https://github.com/fmtlib/fmt) | 模板极重 | 构建运行全通过 |
| [spdlog](https://github.com/gabime/spdlog) | 10 TU + bundled fmt | 精确增量（单文件改动只重编 3 节点） |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | **325 节点**，C/C++ 混编 + OpenMP | 构建成功，真实推理可运行（见 [examples/llama.cpp](examples/llama.cpp)） |

llama.cpp 的测试揪出并修复了一个 obj 命名碰撞 bug（同目录 `x.c`/`x.cpp`）——这类问题只有真实项目才暴露得出来。

## 设计决策

- **无包管理器，不适配外部**：依赖只有仓内 target、系统 `-l` 链接、代码生成命令。不做 pkg-config、不 vendoring、不碰网络
- **不生成 Ninja/Makefile**：自研调度才能做到内容哈希增量和跨项目一致行为；IDE 支持走 `compile_commands.json` 一条通道
- **不做 Windows**（暂定）：gcc/clang on Linux 之外的工具链不在当前范围

### 明确不做的

包管理器 / 中心 registry / 任何隐式网络访问；脚本语言配置；Windows 工具链。

## 已知边界

- 生成文件需自行准备（参考 [examples/llama.cpp](examples/llama.cpp) 用 `custom` target 或手工生成；生成文件不要放 `build/` 内）
- 无跨编译（`--target`/sysroot）、无 `install`、无编译缓存——指纹设计已兼容，等有真实需求
- 同一构建目录的并发构建受 redb 文件锁保护（一进程一目录）

## 开发

```sh
cargo test        # 45 个单元/集成测试，含真实编译器端到端与增量场景
cargo clippy      # 零告警基线
```

模块结构：`config`（解析校验）→ `graph`（DAG 计划 + 指纹）→ `build`（驱动 + 并行调度）→ `executor`（进程执行）→ `scan`/`state`/`toolchain`/`util`。

## License

[Apache-2.0](LICENSE)

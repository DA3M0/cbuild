# cbuild 入门教程

从零开始，逐步掌握 cbuild 的所有功能。每一步都基于上一步的成果。

---

## 1. 安装

```sh
# 方式一：下载预编译（musl 静态，任何发行版可跑）
tar xzf cbuild-*-x86_64-unknown-linux-musl.tar.gz
sudo install cbuild-*/cbuild /usr/local/bin/

# 方式二：源码编译
git clone https://github.com/DA3M0/cbuild && cd cbuild
cargo build --release && sudo install target/release/cbuild /usr/local/bin/
```

验证安装：

```sh
$ cbuild --version
cbuild 0.3.0
```

---

## 2. 第一个项目

```sh
$ cbuild new myapp          # 创建 myapp/ 目录 + 脚手架
$ cd myapp
$ tree
.
├── cbuild.toml             ← 配置文件（唯一）
└── src/
    └── main.cpp            ← 入口源文件

$ cbuild build              # 构建
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (2 rebuilt, 0 reused, profile debug)

$ cbuild run                # 构建并运行
hello from cbuild
```

`cbuild.toml` 内容：

```toml
[project]
name = "myapp"
version = "0.1.0"
default-target = "app"

[profile.debug]             # 默认 profile
cxx-standard = "c++17"
flags = ["-O0", "-g", "-Wall"]

[profile.release]
cxx-standard = "c++17"
flags = ["-O2", "-DNDEBUG"]

[target.app]
type = "executable"
sources = ["src/**.cpp"]
```

`sources` 支持 glob：`src/**.cpp` 递归匹配所有 `.cpp`，排除写法 `!src/legacy/**`。

---

## 3. 日常开发循环

```sh
# 编辑源码后
$ cbuild build              # 只重编受影响的编译单元
  CXX src/main.cpp          ← 改了这个，重编
  LINK ./build/debug/app    ← 重链
Built `app` (2 rebuilt, 0 reused, profile debug)

# 没改动时
$ cbuild build
Built `app` (0 rebuilt, 3 reused, profile debug)   ← 全部跳过，秒回

# touch 文件（不改内容）
$ touch src/main.cpp
$ cbuild build
Built `app` (0 rebuilt, 3 reused, profile debug)   ← 时间戳不触发重编

# 改了一个头文件
$ vim include/myapp.h       # 加一行注释
$ cbuild build              # 所有 include 这个头的编译单元精确重编
```

**原理**：cbuild 用 blake3 哈希每个编译单元的完整输入（命令行 + 源码 + 递归头文件 + 编译器版本），指纹匹配就跳过。不依赖 mtime，`touch` 无效，改内容才重编。

---

## 4. 添加一个库

在项目中创建 `lib/` 目录存放库代码，`include/` 存放公开头文件：

```sh
mkdir -p lib include
cat > include/math.h << 'EOF'
#pragma once
int triple(int x);
EOF
cat > lib/math.cpp << 'EOF'
int triple(int x) { return x * 3; }
EOF
```

在 `cbuild.toml` 中添加 target：

```toml
[target.math]
type = "static"                 # 静态库
sources = ["lib/**.cpp"]
includes = ["include"]          # 公开头文件，自动传递给依赖方

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["math"]                 # 依赖 math target
includes = ["include"]          # 也可以自己加
```

```sh
$ cbuild build
  CXX lib/math.cpp
  AR ./build/debug/libmath.a
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (4 rebuilt, 0 reused, profile debug)
```

---

## 5. 添加测试

```toml
[target.math-tests]
type = "executable"
sources = ["tests/**.cpp"]
deps = ["math"]
includes = ["include"]
test = true                     # 标记为测试
```

```cpp
// tests/test_math.cpp
#include <cstdio>
#include "math.h"
int main() {
    if (triple(3) != 9) { std::puts("FAIL"); return 1; }
    std::puts("PASS");
    return 0;
}
```

```sh
$ cbuild test                   # 构建并运行所有 test = true 的 executable
  CXX tests/test_math.cpp
  LINK ./build/debug/math-tests
     Running `math-tests`
test `math-tests` ... ok
test result: ok. 1 passed
```

任何 `test = true` 的 `executable` target 都会被 `cbuild test` 构建、执行、汇总。退出码非零标记为 FAILED。

---

## 6. Profile：Debug vs Release

cbuild 内置 `debug` 和 `release` 两个 profile，默认使用 debug：

```sh
$ cbuild build -p release       # 构建 release 版本
$ cbuild build -p debug         # 切回 debug（增量，互不干扰）
```

自定义 profile（叠加在内置之上）：

```toml
[profile.release-asan]          # 新 profile 名
flags = ["-O2", "-fsanitize=address"]
link-flags = ["-fsanitize=address"]
```

同名 profile 是**叠加**不是覆盖——内置 `release` 自动带 `-DNDEBUG`，你加的 flags 追加在后面。target 级也可以按 profile 覆盖：

```toml
[target.math.profile.release]   # 只在 release 时生效
flags = ["-O3"]
```

---

## 7. 共享库

```toml
[target.math-shared]
type = "shared"
abi-version = "1"               # 产出 libmath.so.1 + libmath.so 符号链接
sources = ["lib/**.cpp"]
includes = ["include"]
```

```sh
$ cbuild build math-shared
  CXX lib/math.cpp
  SO ./build/debug/libmath.so.1
$ ls build/debug/
libmath.so  libmath.so.1    # libmath.so 是开发符号链接
```

- 自动注入 `-Wl,-soname,libmath.so.1`
- 自动添加 `-Wl,-rpath,$ORIGIN`（产物挪目录仍能运行）
- 依赖方自动链接到 `libmath.so`（开发符号链接），运行时解析到 `libmath.so.1`

---

## 8. 代码生成

```toml
[target.gen]
type = "custom"
command = ["sh", "tools/gen.sh"]     # command[0] 按 PATH 解析
inputs = ["tools/gen.sh"]            # 指纹覆盖 inputs 内容
outputs = ["gen/gen.cpp", "gen/gen.h"]
includes = ["gen"]                   # 生成的头文件目录传递给依赖方
```

- 生成的 `.c/.cpp/.cc/.cxx` 自动成为**直接依赖方**的编译单元
- `GEN` 节点依赖图位置正确：先生成，后编译
- 改 `tools/gen.sh` → `GEN` 重跑 + 生成文件重编 + 链接重跑
- 删掉 `outputs` 中的任何文件 → 强制重新生成

---

## 9. IDE 集成

```sh
$ cbuild compiledb              # 生成 compile_commands.json
$ ls compile_commands.json
```

clangd、VSCode C/C++、CLion 等工具直接读取项目根目录的 `compile_commands.json`。构建 profile 变化后重新运行即可更新。

---

## 10. 可见性：控制传递

```toml
[target.lib]
includes = ["include"]              # PUBLIC：传递给依赖方
private-includes = ["src/internal"] # PRIVATE：仅用于自身编译，不传递
private-defines = ["IMPL_DETAIL"]   # 同上
private-links = ["m"]               # 链接进自身，不向外传递
```

这解决了 CMake 里最常见的问题之一：库的实现细节（内部头文件、内部宏）泄漏给所有依赖方。

---

## 11. 条件编译

```toml
[target.cuda-backend]
type = "static"
platforms = ["linux"]           # 只在 Linux 上参与构建
features = ["cuda"]             # 只在 --features cuda 时参与构建
sources = ["cuda/**.cu"]
```

```sh
$ cbuild build                  # cuda-backend 被排除（有提示）
$ cbuild build --features cuda  # cuda-backend 参与构建
```

适合：可选后端、实验性代码、平台特定实现。

---

## 12. Workspace：多目录项目

大型项目按目录拆分为多个包，每个包有自己的 `cbuild.toml`：

```
myproject/
├── cbuild.toml                 ← workspace 根（只有 members + profiles）
├── common/
│   ├── cbuild.toml             ← 包：common
│   ├── include/common.h
│   └── common.cpp
├── core/
│   ├── cbuild.toml             ← 包：core
│   └── core.cpp
└── tools/
    └── cli/
        ├── cbuild.toml         ← 包：tools/cli
        └── main.cpp
```

根配置：

```toml
[workspace]
members = ["common", "core", "tools/cli"]

[profile.release]
flags = ["-O3"]
```

包之间用 `包名/target名` 引用：

```toml
# tools/cli/cbuild.toml
[project]
name = "tools/cli"

[target.cli]
type = "executable"
sources = ["main.cpp"]
deps = ["common/common", "core/core"]   # 跨包依赖
```

```sh
$ cbuild build                  # 构建整张图（跨包依赖自动排序）
$ cbuild build tools/cli/cli    # 构建指定 target
$ cbuild graph                  # 跨包依赖可视化
  tools/cli/cli [executable]
  ├── common/common [static]
  └── core/core [static]
```

---

## 13. 模板：消除重复

当多个 target 有相同结构时，用模板消除重复：

```toml
# 每个包可以有 [templates.X]，target 用 template = "X" 继承
[templates.tool]
type = "executable"
includes = ["../common", "../core"]
deps = ["common/common", "core/core"]
warnings = "extra"

# 10 个工具，每个只需 4 行：
[target.tool-a]
template = "tool"
sources = ["a/**.cpp"]

[target.tool-b]
template = "tool"
sources = ["b/**.cpp"]

# ... 以此类推
```

规则：数组拼接（模板在前）、子表递归合并、标量 target 覆盖模板。支持继承链和环检测。

---

## 14. 安装

```toml
[target.app]
type = "executable"
install = true                              # 二进制 → <prefix>/bin

[target.core]
type = "static"
install = true                              # 库 → <prefix>/lib
install-headers = ["include"]               # 头文件 → <prefix>/include
```

```sh
$ cbuild install --prefix ~/.local         # 安装到 ~/.local
$ ls ~/.local/bin/app ~/.local/lib/libmath.a ~/.local/include/math.h
```

---

## 15. 编译缓存

```toml
[cache]
enabled = true                  # 或 CLI --cache
# dir = "~/.cache/cbuild"       # 默认位置
```

```sh
# 编译产物按指纹缓存，删掉 build/ 后从缓存恢复
$ cbuild build
Built `app` (2 rebuilt, 0 reused, profile debug)
$ rm -rf build/
$ cbuild build
Built `app` (1 rebuilt, 0 reused, 1 from cache, profile debug)
                                   ↑ 不用重编，从缓存取
```

适用于：切换 profile 再切回来、切换 git 分支、删除 build 目录后快速恢复。产物按完整指纹（命令+源码+头文件+编译器版本）寻址，命中即字节等价，永不过期。

---

## 16. 从 CMake 迁移

```sh
$ cd my-cmake-project
$ cbuild init --from-cmake       # CMakeLists.txt → cbuild.toml
```

- 单目录项目：生成一个 `cbuild.toml`
- 多目录项目：生成 workspace 布局（根 + 每个有 target 的目录一个 member 文件）
- `cbuild init --update`：项目结构变化后刷新配置

迁移处理了：`project()` 名称/版本/标准、`add_executable`/`add_library`（含多行）、`set()` 变量、`${VAR}` 展开、`target_include_directories/link_libraries/compile_options/compile_features`（含 PUBLIC/PRIVATE/INTERFACE）、`add_subdirectory` 递归、ALIAS/IMPORTED 跳过。

**已知限制**：`function()` 封装的动态 target 创建、`file(GLOB)`、generator expressions (`$<...>`)、`configure_file()` 无法静态解析——迁移后需人工补齐（对 llama.cpp 覆盖 ~75% target）。

---

## 17. 从现有源码目录初始化

没有构建系统的项目（或只有零散 .cpp 文件）：

```sh
$ cd my-existing-project
$ ls
src/main.cpp  src/util.cpp  lib/helper.cpp
$ cbuild init                  # 扫描目录结构，自动推断 target
```

cbuild 检测 `main()` 位置（推断 executable）和源文件分布（推断库），生成配置。项目结构变化后用 `--update` 刷新。

---

## 命令速查

| 命令 | 用途 |
|---|---|
| `cbuild new <name>` | 创建新项目 |
| `cbuild init` | 当前目录初始化（无配置）/ 扫描推断 |
| `cbuild init --update` | 刷新配置（结构变化后） |
| `cbuild init --from-cmake` | 从 CMakeLists.txt 迁移 |
| `cbuild init --from-makefile` | 从 Makefile 迁移 |
| `cbuild build [target]` | 增量构建 |
| `cbuild build -p release` | 指定 profile |
| `cbuild build -j 8` | 指定并行度 |
| `cbuild build -v` | 显示完整命令 |
| `cbuild build --cache` | 启用编译缓存 |
| `cbuild build --features cuda` | 启用特性 |
| `cbuild run [target] -- args` | 构建并运行 |
| `cbuild test` | 运行所有测试 |
| `cbuild install --prefix ~/.local` | 安装 |
| `cbuild compiledb` | clangd 集成 |
| `cbuild graph [--dot]` | 依赖图 |
| `cbuild clean [--all]` | 清理 |

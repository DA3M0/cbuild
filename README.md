# cbuild

[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/DA3M0/cbuild)](https://github.com/DA3M0/cbuild/releases)

**A declarative, package-manager-free, single-binary build system for C/C++ on Linux.**

Written in Rust. `cbuild.toml` in, artifacts out — no Ninja/Makefile generation, no embedded scripting language, no network access.

```console
$ cbuild new myapp && cd myapp && cbuild build
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (2 rebuilt, 0 reused, profile debug)
$ ./build/debug/app
hello from cbuild
```

## Why cbuild

CMake is powerful but heavy; Make is universal but primitive; Bazel is correct but imposes a steep learning curve and a remote-first dependency model. cbuild takes a different path: **declarative TOML, zero DSL creep, single binary**.

| | cbuild | CMake | Make | Bazel |
|---|---|---|---|---|
| Configuration | TOML | CMake DSL | Makefile | Starlark |
| Dependency model | In-repo + system libs | FetchContent | Manual | Remote repos |
| Incremental basis | Content hash | Generator-dependent | mtime | Content hash |
| Artifacts | Direct build | Generates scripts | Direct build | Direct build |
| Learning curve | Minutes | Hours | Days | Days |
| Single binary | Yes (2 MB static) | No | No | No |

The declarative choice is deliberate: a build graph that is pure data can be content-hashed, cached, and reasoned about without evaluating a scripting language. The cost — no runtime target generation — is documented in [CMake Migration](#cmake-migration).

## Install

From [Releases](https://github.com/DA3M0/cbuild/releases) (musl static binary, runs on any distro):

```sh
tar xzf cbuild-*-x86_64-unknown-linux-musl.tar.gz
sudo install cbuild-*/cbuild /usr/local/bin/
```

From source (Rust 1.85+):

```sh
git clone https://github.com/DA3M0/cbuild && cd cbuild
cargo build --release
```

## Quick Start

New to cbuild? Read the [入门教程 (Tutorial)](TUTORIAL.md) — a 17-step walkthrough from install to workspace, with expected output at every step.

```console
$ cbuild new myapp        # or: cbuild init (in an existing directory)
$ cbuild build            # incremental build
$ cbuild run -- --arg     # build + run, args forwarded after --
$ cbuild test             # build & run all test = true executables
$ cbuild install --prefix ~/.local
$ cbuild compiledb        # compile_commands.json for clangd
$ cbuild graph --dot | dot -Tsvg > graph.svg
$ cbuild clean --all
```

## Configuration

### Targets

Five target types: `executable`, `static`, `shared`, `interface`, `custom`.

```toml
[project]
name = "myapp"
default-target = "app"

[profile.release]              # Built-in debug/release; same-name overlays
flags = ["-O3", "-flto"]
link-flags = ["-flto"]         # release gets -DNDEBUG automatically

# --- Executable with fine-grained overrides ---
[target.app]
type = "executable"
sources = ["src/**.cpp", "!src/legacy/**"]  # glob + ! exclusion
includes = ["include"]         # public: propagated to dependents
private-includes = ["src/internal"]  # private: own compilation only
defines = ["APP_VERSION=\"1.0\""]
links = ["m", "pthread"]       # -l links, gathered across closure
warnings = "extra"             # none / basic / extra / strict
cxx-standard = "c++20"         # overrides profile
link-flags = ["-rdynamic"]
link-dirs = ["third_party/out"]
install = true                 # cbuild install puts binary in <prefix>/bin

    # Per-profile target overrides (appended after profile's own values)
    [target.app.profile.release]
    flags = ["-O3"]

    # Per-source overrides (vendored code, hot spots)
    [[target.app.overrides]]
    sources = ["third_party/foo/**.cpp"]
    warnings = "none"          # silence warnings for vendored code
    defines = ["VENDORED=1"]

# --- Shared library with ABI versioning ---
[target.core]
type = "shared"
abi-version = "3"              # libcore.so.3 + libcore.so symlink + auto soname
sources = ["core/**.cpp"]
install = true
install-headers = ["core/include"]  # headers → <prefix>/include

# --- Code generation ---
[target.codegen]
type = "custom"
command = ["sh", "tools/gen.sh"]
inputs = ["tools/gen.sh"]      # fingerprint covers input contents
outputs = ["gen/gen.cpp", "gen/gen.h"]  # .cpp files become dependent compile units
work-dir = "tools"             # relative to project root

# --- Tests ---
[target.core-tests]
type = "executable"
sources = ["tests/**.cpp"]
deps = ["core"]
test = true
```

### Workspace

Multi-package projects: the root `cbuild.toml` declares members; each member directory has its own `cbuild.toml`. Cross-package dependencies use `package/target` namespacing.

```toml
# cbuild.toml (workspace root — no targets, just members + profiles)
[workspace]
members = ["common", "core", "tools/cli", "tools/server"]

[project]
name = "myproject"
default-target = "tools/cli/llama-cli"

[profile.release]
flags = ["-O3"]
```

```toml
# common/cbuild.toml (member)
[project]
name = "common"

[target.core]
type = "static"
sources = ["core.cpp"]
includes = ["include"]
install = true
install-headers = ["include"]
```

```toml
# tools/cli/cbuild.toml (member — uses templates to avoid repetition)
[project]
name = "tools/cli"

[templates.tool]
type = "executable"
deps = ["common/core"]
includes = ["../../common/include"]

[target.llama-cli]
template = "tool"
sources = ["main.cpp", "cli.cpp"]
```

### Conditional Targets

Targets can be gated on platform and feature flags:

```toml
[target.ggml-cuda]
type = "static"
platforms = ["linux"]          # only builds on matching OS
features = ["cuda"]            # only builds with --features cuda
sources = ["ggml-cuda/**.cu"]
```

```sh
cbuild build --features cuda   # enables the target
cbuild build                   # target excluded (warns)
```

## CMake Migration

```sh
cbuild init --from-cmake       # migrates CMakeLists.txt → cbuild.toml
cbuild init --update           # refreshes config after project structure changes
```

Single-directory projects produce one `cbuild.toml`; multi-directory projects produce a **workspace layout** with per-directory member files and cross-package deps.

### What It Handles

| CMake Construct | Migrated To |
|---|---|
| `project()` name/version | `[project]` name/version |
| `add_executable` / `add_library(STATIC\|SHARED\|INTERFACE)` | Target with correct type |
| Multi-line commands + `\` continuations | Parsed (paren-balanced joining) |
| `set(VAR value)` + `${VAR}` expansion | Variable substitution |
| `target_include_directories(PUBLIC\|PRIVATE)` | `includes` / `private-includes` |
| `target_link_libraries(PUBLIC\|PRIVATE)` | `links` / `private-links` + `deps` |
| `target_compile_options` | `flags` |
| `target_compile_features(cxx_std_20)` | `cxx-standard = "c++20"` |
| `add_subdirectory` | Recursed; multi-dir → workspace layout |
| Cross-dir link dependencies | Package-qualified `pkg/target` deps |
| ALIAS / IMPORTED targets | Skipped (references, not buildable) |

### Known Limitations

These are fundamental to static parsing vs CMake's runtime evaluation — not implementation gaps:

| Limitation | Impact | Example |
|---|---|---|
| `function()`-wrapped target creation | Cannot migrate dynamically created targets | `ggml_add_cpu_backend_variant()` |
| `file(GLOB ...)` | Sources resolved at CMake configure time | `file(GLOB *.cpp)` → empty |
| Generator expressions (`$<...>`) | Require CMake generator context | `$<TARGET_FILE:foo>` |
| `configure_file()` | Template output depends on CMake vars | `build-info.h.in` |
| `find_package` / `pkg_check_modules` | External dependency detection | Not in scope |

For heavily engineered projects (llama.cpp: 101 CMake targets, 25+ directories, custom functions, generator expressions), migration yields **~75% of targets** as a high-quality starting point; the remainder need manual attention. For typical hand-written CMake projects (explicit source lists, no custom wrappers), migration is effectively complete.

See [examples/llama.cpp-workspace](examples/llama.cpp-workspace/) for the full llama.cpp workspace configuration.

## Validation

| Project | Scale | Result |
|---|---|---|
| [fmt](https://github.com/fmtlib/fmt) | Template-heavy | Build, run, incremental matrix |
| [spdlog](https://github.com/gabime/spdlog) | 10 TU + bundled fmt | Precise incremental: single-file change → 3/10 nodes |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | **325 nodes**, C/C++ + OpenMP | Build OK, `llama-bench` real inference (pp64 854 t/s) |
| [llama.cpp workspace](examples/llama.cpp-workspace/) | **76 targets**, 48 dirs | CMake migration → workspace layout |

The llama.cpp tests discovered and fixed: an obj-naming collision (`x.c`/`x.cpp` same basename), five CMake parser gaps, and a TOML round-trip issue with internally-tagged enums.

## Architecture

```
cbuild.toml ──► config (templates → parse → conditionals → validate → profile merge)
            ──► graph (target closure → topological DAG, full command per node)
            ──► schedule (parallel: ready queue + fingerprint skip + temp-file install)
            ──► executor (process execution, per-node atomic output)
```

- **Content-hash incremental**: each node blake3-hashes its complete input (command + source + recursive headers via `-MMD` + compiler version). Fingerprint hit → skip. `touch` ≠ rebuild.
- **Safe artifacts**: outputs written to `*.cbuild-tmp`, renamed after success — a hard kill never leaves a "fingerprint says fresh, content is broken" artifact.
- **Clean cancellation**: first Ctrl-C stops dispatch and waits for running compiles; second exits immediately.
- **Artifact cache**: compile outputs stored by fingerprint in a local cache; survives `cbuild clean`, profile switches, and works across projects with identical inputs.

## Design Boundaries

**In scope**: Linux, gcc/clang, workspace, in-repo deps, system `-l` links, codegen, parallel, incremental, artifact cache, CMake migration, install.

**Explicitly out of scope**: package manager, implicit network access, scripting language config, Windows/MSVC, Ninja/Makefile generation, runtime target generation.

**Current limits**: no cross-compile (`--target`/sysroot); cache has no eviction policy (entries are content-addressed and never stale); generated files need manual preparation for non-CMake projects.

## Development

```sh
cargo test        # 71 tests: real compiler e2e, incremental scenarios, parsers
cargo clippy      # zero-warning baseline
```

Pushing `v*` tags triggers the [Release workflow](.github/workflows/release.yml): tests → gnu/musl dual build → release artifacts.

## License

[Apache-2.0](LICENSE)

# cbuild Tutorial

From zero to a fully configured project. Each step builds on the previous one, with expected output shown.

---

## 1. Install

```sh
# Option A: Download pre-built (musl static, runs on any distro)
tar xzf cbuild-*-x86_64-unknown-linux-musl.tar.gz
sudo install cbuild-*/cbuild /usr/local/bin/

# Option B: Build from source
git clone https://github.com/DA3M0/cbuild && cd cbuild
cargo build --release && sudo install target/release/cbuild /usr/local/bin/
```

Verify:

```sh
$ cbuild --version
cbuild 0.3.0
```

---

## 2. First Project

```sh
$ cbuild new myapp          # creates myapp/ directory + scaffold
$ cd myapp
$ tree
.
├── cbuild.toml             ← the only config file
└── src/
    └── main.cpp            ← entry point

$ cbuild build              # build
  CXX src/main.cpp
  LINK ./build/debug/app
Built `app` (2 rebuilt, 0 reused, profile debug)

$ cbuild run                # build + run
hello from cbuild
```

The generated `cbuild.toml`:

```toml
[project]
name = "myapp"
version = "0.1.0"
default-target = "app"

[profile.debug]             # default profile
cxx-standard = "c++17"
flags = ["-O0", "-g", "-Wall"]

[profile.release]
cxx-standard = "c++17"
flags = ["-O2", "-DNDEBUG"]

[target.app]
type = "executable"
sources = ["src/**.cpp"]
```

`sources` supports globs: `src/**.cpp` recursively matches all `.cpp`; exclusions use `!src/legacy/**`.

---

## 3. Daily Development Loop

```sh
# After editing a source file
$ cbuild build              # only recompiles affected units
  CXX src/main.cpp          ← changed this, recompiled
  LINK ./build/debug/app    ← relinked
Built `app` (2 rebuilt, 0 reused, profile debug)

# With no changes
$ cbuild build
Built `app` (0 rebuilt, 3 reused, profile debug)   ← all skipped, instant

# touch a file (no content change)
$ touch src/main.cpp
$ cbuild build
Built `app` (0 rebuilt, 3 reused, profile debug)   ← timestamps don't trigger rebuilds

# Modify a header file
$ vim include/myapp.h       # add a comment
$ cbuild build              # all units that include this header are precisely rebuilt
```

**How it works**: cbuild blake3-hashes each compile unit's complete input (command line + source + recursive headers + compiler version). Fingerprint match = skip. No mtime dependency, `touch` is a no-op, content change = rebuild.

---

## 4. Adding a Library

Create `lib/` for library code and `include/` for public headers:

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

Add a target in `cbuild.toml`:

```toml
[target.math]
type = "static"                 # static library
sources = ["lib/**.cpp"]
includes = ["include"]          # public headers, propagated to dependents

[target.app]
type = "executable"
sources = ["src/**.cpp"]
deps = ["math"]                 # depend on the math target
includes = ["include"]          # or add your own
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

## 5. Adding Tests

```toml
[target.math-tests]
type = "executable"
sources = ["tests/**.cpp"]
deps = ["math"]
includes = ["include"]
test = true                     # mark as test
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
$ cbuild test                   # builds & runs all test = true executables
  CXX tests/test_math.cpp
  LINK ./build/debug/math-tests
     Running `math-tests`
test `math-tests` ... ok
test result: ok. 1 passed
```

Any `test = true` `executable` target is built, executed, and aggregated by `cbuild test`. Non-zero exit code = FAILED.

---

## 6. Profiles: Debug vs Release

cbuild has built-in `debug` and `release` profiles, defaulting to debug:

```sh
$ cbuild build -p release       # build release version
$ cbuild build -p debug         # switch back (incremental, independent)
```

Custom profiles (overlay on top of built-ins):

```toml
[profile.release-asan]          # new profile name
flags = ["-O2", "-fsanitize=address"]
link-flags = ["-fsanitize=address"]
```

Same-name profiles **append**, not replace — built-in `release` automatically gets `-DNDEBUG`, your flags are appended after. Targets can also override per-profile:

```toml
[target.math.profile.release]   # only active in release builds
flags = ["-O3"]
```

---

## 7. Shared Libraries

```toml
[target.math-shared]
type = "shared"
abi-version = "1"               # produces libmath.so.1 + libmath.so symlink
sources = ["lib/**.cpp"]
includes = ["include"]
```

```sh
$ cbuild build math-shared
  CXX lib/math.cpp
  SO ./build/debug/libmath.so.1
$ ls build/debug/
libmath.so  libmath.so.1    # libmath.so is the dev symlink
```

- Automatically injects `-Wl,-soname,libmath.so.1`
- Automatically adds `-Wl,-rpath,$ORIGIN` (artifacts work after moving directories)
- Dependents link against `libmath.so` (dev symlink); runtime resolves to `libmath.so.1`

---

## 8. Code Generation

```toml
[target.gen]
type = "custom"
command = ["sh", "tools/gen.sh"]     # command[0] resolved via PATH
inputs = ["tools/gen.sh"]            # fingerprint covers input contents
outputs = ["gen/gen.cpp", "gen/gen.h"]
includes = ["gen"]                   # generated header dir propagated to dependents
```

- Generated `.c/.cpp/.cc/.cxx` files automatically become compile units of **direct dependents**
- `GEN` node is correctly positioned in the dependency graph: generate first, compile after
- Modify `tools/gen.sh` → `GEN` reruns + generated files recompile + relink
- Delete any file listed in `outputs` → forces regeneration

---

## 9. IDE Integration

```sh
$ cbuild compiledb              # generates compile_commands.json
$ ls compile_commands.json
```

clangd, VSCode C/C++, CLion, etc. read `compile_commands.json` from the project root. Rerun after changing build profiles.

---

## 10. Visibility: Controlling Propagation

```toml
[target.lib]
includes = ["include"]              # PUBLIC: propagated to dependents
private-includes = ["src/internal"] # PRIVATE: own compilation only, not propagated
private-defines = ["IMPL_DETAIL"]   # same as above
private-links = ["m"]               # linked into this target, not propagated
```

This solves one of the most common CMake problems: library implementation details (internal headers, internal macros) leaking to all dependents.

---

## 11. Conditional Compilation

```toml
[target.cuda-backend]
type = "static"
platforms = ["linux"]           # only participates on Linux
features = ["cuda"]             # only participates with --features cuda
sources = ["cuda/**.cu"]
```

```sh
$ cbuild build                  # cuda-backend excluded (with a notice)
$ cbuild build --features cuda  # cuda-backend participates
```

Use cases: optional backends, experimental code, platform-specific implementations.

---

## 12. Workspace: Multi-Directory Projects

Large projects split into multiple packages, each with its own `cbuild.toml`:

```
myproject/
├── cbuild.toml                 ← workspace root (members + profiles only)
├── common/
│   ├── cbuild.toml             ← package: common
│   ├── include/common.h
│   └── common.cpp
├── core/
│   ├── cbuild.toml             ← package: core
│   └── core.cpp
└── tools/
    └── cli/
        ├── cbuild.toml         ← package: tools/cli
        └── main.cpp
```

Root configuration:

```toml
[workspace]
members = ["common", "core", "tools/cli"]

[profile.release]
flags = ["-O3"]
```

Packages reference each other with `package/target`:

```toml
# tools/cli/cbuild.toml
[project]
name = "tools/cli"

[target.cli]
type = "executable"
sources = ["main.cpp"]
deps = ["common/common", "core/core"]   # cross-package dependencies
```

```sh
$ cbuild build                  # builds the full graph (cross-package deps auto-ordered)
$ cbuild build tools/cli/cli    # build a specific target
$ cbuild graph                  # cross-package dependency visualization
  tools/cli/cli [executable]
  ├── common/common [static]
  └── core/core [static]
```

---

## 13. Templates: Eliminating Repetition

When multiple targets share the same shape, use templates:

```toml
# Each package can have [templates.X], targets use template = "X" to inherit
[templates.tool]
type = "executable"
includes = ["../common", "../core"]
deps = ["common/common", "core/core"]
warnings = "extra"

# 10 tools, 4 lines each:
[target.tool-a]
template = "tool"
sources = ["a/**.cpp"]

[target.tool-b]
template = "tool"
sources = ["b/**.cpp"]

# ... and so on
```

Rules: arrays concatenate (template first), tables merge recursively, scalars — target overrides template. Supports inheritance chains and cycle detection.

---

## 14. Installation

```toml
[target.app]
type = "executable"
install = true                              # binary → <prefix>/bin

[target.core]
type = "static"
install = true                              # library → <prefix>/lib
install-headers = ["include"]               # headers → <prefix>/include
```

```sh
$ cbuild install --prefix ~/.local         # install to ~/.local
$ ls ~/.local/bin/app ~/.local/lib/libmath.a ~/.local/include/math.h
```

---

## 15. Compile Cache

```toml
[cache]
enabled = true                  # or CLI --cache
# dir = "~/.cache/cbuild"       # default location
```

```sh
# Compile artifacts cached by fingerprint; delete build/ and recover from cache
$ cbuild build
Built `app` (2 rebuilt, 0 reused, profile debug)
$ rm -rf build/
$ cbuild build
Built `app` (1 rebuilt, 0 reused, 1 from cache, profile debug)
                                   ↑ no recompilation, fetched from cache
```

Use cases: profile switches, git branch changes, recovering after deleting build/. Artifacts are addressed by full fingerprint (command + source + headers + compiler version) — a hit is byte-identical to compiling, never stale.

---

## 16. Migrating from CMake

```sh
$ cd my-cmake-project
$ cbuild init --from-cmake       # CMakeLists.txt → cbuild.toml
```

- Single-directory projects: generates one `cbuild.toml`
- Multi-directory projects: generates a workspace layout (root + one member file per directory with targets)
- `cbuild init --update`: refresh config after project structure changes

Handles: `project()` name/version/standard, `add_executable`/`add_library` (including multi-line), `set()` variables, `${VAR}` expansion, `target_include_directories/link_libraries/compile_options/compile_features` (with PUBLIC/PRIVATE/INTERFACE), `add_subdirectory` recursion, ALIAS/IMPORTED skipping.

**Known limitations**: `function()`-wrapped dynamic target creation, `file(GLOB)`, generator expressions (`$<...>`), `configure_file()` cannot be statically parsed — manual attention needed after migration (~75% target coverage for heavily engineered projects like llama.cpp).

---

## 17. Initializing from Existing Source

Projects without a build system (or with scattered .cpp files):

```sh
$ cd my-existing-project
$ ls
src/main.cpp  src/util.cpp  lib/helper.cpp
$ cbuild init                  # scans directory structure, infers targets
```

cbuild detects `main()` location (infers executable) and source file distribution (infers library), generating a config. Use `--update` after structural changes.

---

## Command Reference

| Command | Purpose |
|---|---|
| `cbuild new <name>` | Create new project |
| `cbuild init` | Initialize current directory (no config) / scan & infer |
| `cbuild init --update` | Refresh config (after structural changes) |
| `cbuild init --from-cmake` | Migrate from CMakeLists.txt |
| `cbuild init --from-makefile` | Migrate from Makefile |
| `cbuild build [target]` | Incremental build |
| `cbuild build -p release` | Specify profile |
| `cbuild build -j 8` | Specify parallelism |
| `cbuild build -v` | Show full commands |
| `cbuild build --cache` | Enable compile cache |
| `cbuild build --features cuda` | Enable features |
| `cbuild run [target] -- args` | Build and run |
| `cbuild test` | Run all tests |
| `cbuild install --prefix ~/.local` | Install |
| `cbuild compiledb` | clangd integration |
| `cbuild graph [--dot]` | Dependency graph |
| `cbuild clean [--all]` | Clean |

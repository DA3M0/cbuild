# llama.cpp workspace example

How a large, multi-directory C/C++ project maps to cbuild's workspace +
template + conditional target system. Based on the real llama.cpp
(https://github.com/ggml-org/llama.cpp), which has ~100 CMake targets
across 25+ directories.

## Structure

```
cbuild.toml              ← workspace root: members, profiles, cache
ggml/cbuild.toml         ← kernel library (C/C++ mixed, OpenMP)
src/cbuild.toml          ← llama library (depends on ggml)
common/cbuild.toml       ← utility library (templates, codegen)
tools/cli/cbuild.toml    ← CLI tool (uses [templates.tool])
tools/server/cbuild.toml ← server (custom target: codegen + work-dir)
vendor/cpp-httplib/cbuild.toml  ← vendored dependency (private includes)
```

Each `cbuild.toml` is self-contained for its directory. Cross-directory
dependencies use `package/target` namespacing. The root's `[workspace]`
ties them into one build graph.

## Setup

```sh
git clone --depth 1 https://github.com/ggml-org/llama.cpp llama-src
cp -r . llama-src/
cd llama-src
cbuild build llama-cli
```

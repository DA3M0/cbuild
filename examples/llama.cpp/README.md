# llama.cpp built with cbuild

A real-world example: building [llama.cpp](https://github.com/ggml-org/llama.cpp)
(CPU backend, `llama-bench` tool) with cbuild instead of CMake.

## Setup

```sh
git clone --depth 1 https://github.com/ggml-org/llama.cpp llama-src
cp -r . llama-src/            # cbuild.toml, generated headers, this README
cd llama-src
cbuild build                  # 325 nodes, CPU backend
cbuild build -p release       # -O3 -march=native
```

Then run real inference:

```sh
# tiny public test model (~1 MB)
curl -fL -o stories260K.gguf \
  https://hf-mirror.com/ggml-org/models/resolve/main/tinyllamas/stories260K.gguf
./build/debug/bench -m stories260K.gguf
```

## Files

- `cbuild.toml` — 5 targets: `ggml` (C/C++ mixed kernel + CPU backend),
  `llama` (main library), `common` (utility library), `httplib`
  (vendor split-mode library), `bench` (llama-bench tool).
- `ggml-version.h`, `build-info.cpp`, `llama-version.h` — static replacements
  for the three files CMake generates via `configure_file`. Drop-in copies
  of the checked-in `.in` templates with the placeholders filled in.
- Drop the two headers into the include paths cbuild.toml already declares
  (`ggml/src` and `gen/`); create `gen/` for llama-version.h or keep it
  anywhere on the include path.

## Notes

- Glob exclusions (`!`) are essential here: 18 non-CPU backends and
  non-x86 arch directories are pruned.
- `GGML_USE_CPU` must be defined or no backend registers at runtime.
- Build-info files place the version header under `gen/` (outside `build/`,
  which `cbuild clean` wipes).

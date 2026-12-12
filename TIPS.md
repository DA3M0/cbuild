# cbuild Tips & Tricks

## Quick Reference

### Common Commands

```bash
# Build with custom profile
cbuild build -p release

# Parallel build with specific jobs
cbuild build -j 8

# Verbose output (shows full commands)
cbuild build -v

# Build and run with arguments
cbuild run -- --my-app-arg

# Run tests
cbuild test

# Generate compile_commands.json for clangd
cbuild compiledb

# View dependency graph
cbuild graph --dot | dot -Tsvg -o graph.svg
```

### Common Patterns

#### Excluding Files from Glob

```toml
sources = ["src/**.cpp", "!src/legacy/**", "!src/*_test.cpp"]
```

#### Using Custom Code Generation

```toml
[target.protobuf]
type = "custom"
command = ["protoc", "--cpp_out=gen", "proto/msg.proto"]
inputs = ["proto/msg.proto"]
outputs = ["gen/msg.pb.cc", "gen/msg.pb.h"]
includes = ["gen"]
```

#### Shared Library with Versioning

```toml
[target.mylib]
type = "shared"
abi-version = "2"
sources = ["src/**.cpp"]
```

This produces `libmylib.so.2` with soname `libmylib.so.2` and a `libmylib.so` symlink.

#### Header-Only Library

```toml
[target.headers]
type = "interface"
includes = ["include"]
defines = ["MYLIB_VERSION=1"]
```

### Performance Tips

1. **Use release profile for benchmarks**: `cbuild build -p release`
2. **Enable LTO**: Add `-flto` to both `flags` and `link-flags` in release profile
3. **Parallel builds**: Default uses all cores; limit with `-j N` if memory constrained
4. **Cache compilation**: Use `sccache` or `ccache` by setting `CC="sccache gcc"` and `CXX="sccache g++"`

### Debugging Build Issues

```bash
# Show full commands
cbuild build -v

# Check what would be rebuilt without building
cbuild build --dry-run  # if implemented

# Clean specific profile
cbuild clean -p release

# Clean everything
cbuild clean --all
```

### Common Issues

| Issue | Solution |
|---|---|
| `bad substitution` in Package step | Use `${RUNNER_TEMP}` instead of `${runner.temp}` in GitHub Actions |
| `fatal error: file not found` | Check `includes` paths are relative to project root |
| Undefined reference at link time | Ensure `links` and `deps` are correctly specified |
| Incremental not working | Check for generated files in `build/` that shouldn't be there |

### Performance Baseline (cbuild self-build)

| Profile | Time (clean) | Time (incremental no-op) |
|---|---|---|
| debug | ~1.5s | ~0.1s |
| release | ~45s | ~0.5s |

### Useful Aliases

```bash
# Add to ~/.bashrc or ~/.zshrc
alias cb='cbuild'
alias cbb='cbuild build'
alias cbr='cbuild run'
alias cbt='cbuild test'
alias cbd='cbuild build -v'
alias cbrd='cbuild build -p release'
```

### Visibility (PUBLIC/PRIVATE)

```toml
[target.lib]
includes = ["include"]              # public: propagated to dependents
private-includes = ["src/internal"] # private: own compilation only
private-links = ["m"]               # linked into this target only
                                    # (static libs: surfaces at final link)
```

### Install

```toml
[target.app]
type = "executable"
install = true                      # installs binary to <prefix>/bin

[target.lib]
type = "static"
install = true
install-headers = ["include"]       # headers to <prefix>/include
```

```sh
cbuild install --prefix ~/.local
```

### Compile Cache

```toml
[cache]
enabled = true
# dir = "~/.cache/cbuild"  # default
```

or per-invocation: `cbuild build --cache`. Objects are keyed by their full
fingerprint (command + sources + headers + compiler version), so a cache hit
is byte-identical to compiling. Survives `cbuild clean`, profile switches,
and works across projects with identical inputs.

### Custom Command Working Directory

```toml
[target.gen]
type = "custom"
command = ["./generate.sh"]
work-dir = "tools"                  # relative to project root
```

### Resources

- [GitHub Repository](https://github.com/DA3M0/cbuild)
- [Releases](https://github.com/DA3M0/cbuild/releases)
- [Issues](https://github.com/DA3M0/cbuild/issues)
- [Discussions](https://github.com/DA3M0/cbuild/discussions)

---

*Found a useful tip? [Open a PR](https://github.com/DA3M0/cbuild/pulls) to add it here!*
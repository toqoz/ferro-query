"""Exercise real Cargo and UniFFI artifacts, including a target-dependent API."""
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def build(directory, platform, *args, failure=None, case="initial"):
    command = [
        "cargo", "run", "--quiet", "--locked", "-p", "whit-build", "--",
        "build", platform, "--manifest-path", directory / "Cargo.toml",
        "--out-dir", directory / "generated", *args,
    ]
    start = time.perf_counter()
    result = subprocess.run(command, cwd=ROOT, text=True, stderr=subprocess.PIPE)
    if failure is None:
        print(f"{platform} {case}: {time.perf_counter() - start:.3f}s", flush=True)
        if result.returncode:
            raise RuntimeError(result.stderr)
    elif result.returncode == 0 or failure not in result.stderr:
        raise AssertionError(result.stderr)


def check(directory, platform):
    src = directory / "src"
    src.mkdir()
    (directory / "Cargo.toml").write_text("""
[workspace]
[package]
name = "bridge-test"
version = "0.1.0"
edition = "2024"
[lib]
name = "inventory"
[dependencies]
uniffi = "0.33"
[features]
extra = []
""")
    code = """uniffi::setup_scaffolding!();
#[uniffi::export]
pub fn count() -> u32 { 42 }
#[cfg(feature = "extra")]
#[uniffi::export]
pub fn another() {}
"""
    source = src / "lib.rs"
    source.write_text(code)
    extra = ["--abi", "arm64-v8a,x86_64"] if platform == "android" else []
    build(directory, platform, *extra)
    out = directory / "generated"
    kotlin = out / "kotlin/uniffi/inventory/inventory.kt"
    assert "uniffi_inventory_fn_func_another(" not in kotlin.read_text()
    assert not (out / "kotlin/WhitModels.kt").exists()
    if platform == "host":
        assert (out / "swift/inventory.swift").is_file()
    else:
        assert not (out / "swift").exists()

    before = kotlin.stat().st_mtime_ns
    libs = [p for p in out.rglob("*") if p.suffix in (".so", ".dylib", ".dll")]
    assert len(libs) == (2 if extra else 1)
    previous = libs[0].read_bytes()
    def stamps():
        return {p: (p.stat().st_ino, p.stat().st_mtime_ns)
                for p in out.rglob("*") if p.is_file()}

    unchanged = stamps()
    build(directory, platform, "--locked", *extra, case="no change")
    assert stamps() == unchanged

    source.write_text(code.replace("42", "43"))
    build(directory, platform, "--locked", *extra, case="implementation edit")
    assert kotlin.stat().st_mtime_ns == before
    assert libs[0].read_bytes() != previous

    build(directory, platform, "--features", "extra", *extra, case="API change")
    assert "uniffi_inventory_fn_func_another(" in kotlin.read_text()
    snapshot = {p: p.read_bytes() for p in out.rglob("*") if p.is_file()}
    if platform == "android":
        source.write_text(code.replace('feature = "extra"', 'target_arch = "x86_64"'))
        build(directory, platform, *extra, failure="UniFFI interfaces differ")
    else:
        build(directory, platform, "--query", failure="expected one Whit component")
    # With one slice and no Query, the native generator validates the library.
    source.write_text("pub fn count() -> u32 { 42 }\n")
    single = ["--abi", "arm64-v8a"] if platform == "android" else []
    build(directory, platform, "--no-query", *single, failure="Check for stripped symbols or use --no-bindings")
    assert snapshot == {p: p.read_bytes() for p in out.rglob("*") if p.is_file()}


def package(path):
    return next(l for l in path.read_text().splitlines() if l.startswith("package "))


def compile_kotlin(out):
    """Compile the generated Kotlin when a compiler and its jars are available."""
    jars = [os.environ.get("JNA_JAR"), os.environ.get("COROUTINES_JAR")]
    if not shutil.which("kotlinc") or not all(jars):
        return "skipped"
    sources = [str(p) for p in (out / "kotlin").rglob("*.kt") if p.name != "WhitCompose.kt"]
    sources += [str(p) for p in (ROOT / "query/kotlin/src/main/kotlin/whit/query").glob("*.kt")]
    subprocess.run(
        ["kotlinc", "-nowarn", "-classpath", ":".join(jars), "-d", str(out / "kotlin.jar"), *sources],
        check=True,
    )
    return "compiled"


def compile_swift(out):
    """Type-check the generated Swift when a compiler is available."""
    if not shutil.which("swiftc"):
        return "skipped"
    swift = out / "swift"
    maps = list(swift.glob("*.modulemap"))
    subprocess.run(
        ["swiftc", "-swift-version", "6", "-suppress-warnings", "-typecheck",
         *map(str, swift.glob("*.swift")), *map(str, (ROOT / "query/swift").glob("*.swift")),
         *[a for m in maps for a in ("-Xcc", f"-fmodule-map-file={m}")]],
        check=True,
    )
    return "type-checked"


CONFIG_CODE = """use std::sync::Arc;
uniffi::setup_scaffolding!();
whit_tracing::export!();

#[derive(Clone, uniffi::Enum)]
pub enum Failure { Missing }

#[whit_query_uniffi::query(Search)]
fn search(key: String) -> Result<String, Failure> { Ok(key) }

#[uniffi::export]
pub fn event() -> u32 { 1 }

#[uniffi::export]
pub fn save(parent: Option<Arc<WhitTrace>>) -> u32 {
    WhitTrace::scope(parent.as_deref(), || 1)
}
"""

# (case, query, uniffi.toml, expected failure or None)
CONFIG_CASES = [
    ("default", True, None, None),
    ("default without query", False, None, None),
    ("kotlin package", True, '[bindings.kotlin]\npackage_name = "com.example.editor"\n', None),
    ("swift without labels", True, "[bindings.swift]\nomit_argument_labels = true\n", None),
    ("unrelated rename", True, '[bindings.kotlin.rename]\nevent = "fire"\n', None),
    ("excluded constructor", True, '[bindings.kotlin]\nexclude = ["WhitTrace.new"]\n', "WhitTrace.new"),
    ("excluded constructor without query", False, '[bindings.kotlin]\nexclude = ["WhitTrace.new"]\n', None),
    ("renamed field", True, '[bindings.swift.rename]\n"SearchSnapshot.revision" = "rev"\n', "SearchSnapshot.revision"),
    ("unknown setting", True, "[bindings.swift]\nfuture_option = true\n", "bindings.swift.future_option"),
]


def check_config(directory):
    """Generate with uniffi.toml settings and compile what is generated."""
    src = directory / "src"
    src.mkdir()
    deps = {name: (ROOT / path).as_posix() for name, path in [
        ("whit-tracing", "tracing"),
        ("whit-query", "query/rust/whit-query"),
        ("whit-query-uniffi", "query/rust/whit-query-uniffi"),
    ]}
    (directory / "Cargo.toml").write_text("""
[workspace]
[package]
name = "config-test"
version = "0.1.0"
edition = "2024"
[lib]
crate-type = ["cdylib"]
[dependencies]
uniffi = "0.33"
""" + "".join(f'{name} = {{ path = "{path}" }}\n' for name, path in deps.items()))
    (src / "lib.rs").write_text(CONFIG_CODE)
    out = directory / "generated"
    config = directory / "uniffi.toml"
    for case, query, toml, failure in CONFIG_CASES:
        config.unlink(missing_ok=True)
        if toml:
            config.write_text(toml)
        shutil.rmtree(out, ignore_errors=True)
        args = ["--query"] if query else []
        build(directory, "host", *args, failure=failure, case="config " + case)
        if failure:
            print(f"config {case}: rejected", flush=True)
            continue
        swift = out / "swift/WhitModels.swift"
        models = out / "kotlin/WhitModels.kt"
        assert "enum WhitTracing" in swift.read_text()
        assert ("import WhitQuery" in swift.read_text()) == query
        assert (out / "kotlin/WhitCompose.kt").exists() == query
        if "excluded" in case:
            # The Kotlin helpers would call a constructor UniFFI did not emit.
            assert not models.exists()
        else:
            assert "fun currentWhitTrace" in models.read_text()
            # The files must live in the package UniFFI chose for WhitTrace.
            bindings = next((out / "kotlin").rglob("config_test.kt"))
            assert package(models) == package(bindings), (package(models), package(bindings))
        print(f"config {case}: Kotlin {compile_kotlin(out)}, Swift {compile_swift(out)}", flush=True)

    # A type that is only named WhitTrace gets no helpers.
    config.unlink(missing_ok=True)
    (src / "lib.rs").write_text("""uniffi::setup_scaffolding!();
#[derive(uniffi::Object)]
pub struct WhitTrace;
""")
    shutil.rmtree(out, ignore_errors=True)
    build(directory, "host", case="config lookalike")
    assert not (out / "kotlin/WhitModels.kt").exists()
    assert not (out / "swift/WhitModels.swift").exists()

if __name__ == "__main__":
    # Use the checkout's Cargo configuration and reuse its target cache.
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    os.environ["CARGO_TARGET_DIR"] = str(target)
    target.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=target, prefix="whit fixture ") as tmp:
        check(Path(tmp), "android" if "--android" in sys.argv else "host")
    if "--android" not in sys.argv:
        with tempfile.TemporaryDirectory(dir=target, prefix="whit fixture ") as tmp:
            check_config(Path(tmp))

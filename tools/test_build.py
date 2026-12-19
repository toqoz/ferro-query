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
    return result.stderr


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

#[derive(Clone, PartialEq, uniffi::Enum)]
pub enum Failure { Missing }

#[whit_query_uniffi::query(Search)]
fn search(key: String) -> Result<String, Failure> { Ok(key) }

// UniFFI spells URLInfo as UrlInfo, in the other crate's Kotlin package.
#[whit_query_uniffi::query(Link)]
fn link(key: String) -> Result<shared::URLInfo, Failure> { Ok(shared::URLInfo { url: key }) }

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NoteId(pub String);
uniffi::custom_newtype!(NoteId, String);
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BigInteger(pub String);
uniffi::custom_newtype!(BigInteger, String);

#[whit_query_uniffi::query(Note)]
fn note(key: NoteId) -> Result<NoteId, Failure> { Ok(key) }

// UniFFI qualifies a value inside an enum by its package, which breaks a
// custom type without type_name, so this one is only a key.
#[whit_query_uniffi::query(Total)]
fn total(key: BigInteger) -> Result<String, Failure> { Ok(key.0) }

// Kotlin names a type thrown as an error LookupException.
#[derive(Clone, Debug, PartialEq, uniffi::Error)]
pub enum LookupError { Missing }
impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("missing") }
}
impl std::error::Error for LookupError {}

#[whit_query_uniffi::query(Lookup)]
fn lookup(key: String) -> Result<String, LookupError> { Ok(key) }

#[uniffi::export]
pub fn check(key: String) -> Result<String, LookupError> { Ok(key) }

#[uniffi::export]
pub fn event() -> u32 { 1 }

#[uniffi::export]
pub fn save(parent: Option<Arc<WhitTrace>>) -> u32 {
    WhitTrace::scope(parent.as_deref(), || 1)
}
"""

SHARED_CODE = """uniffi::setup_scaffolding!();

#[derive(Clone, PartialEq, uniffi::Record)]
pub struct URLInfo { pub url: String }

#[derive(uniffi::Record)]
pub struct Item { pub id: u32 }

#[uniffi::export]
pub fn make_item(id: u32) -> Item { Item { id } }
"""

# Both crates define Item, so the shared one is renamed to keep the Swift names apart.
TWO_ITEMS = """
#[derive(Clone, PartialEq, uniffi::Record)]
pub struct Item { pub id: u32 }

#[whit_query_uniffi::query(Items)]
fn items(key: u32) -> Result<Item, Failure> { Ok(Item { id: key }) }

// Link the other crate, whose own export returns its Item.
pub use shared::make_item;
"""
SHARED_RENAME = '[bindings.kotlin.rename]\nItem = "OtherItem"\n[bindings.swift.rename]\nItem = "OtherItem"\n'


def case(name, toml=None, query=True, failure=None, warning=None, code="", shared=None):
    return dict(name=name, toml=toml, query=query, failure=failure, warning=warning,
                code=code, shared=shared)


CONFIG_CASES = [
    case("default"),
    case("default without query", query=False),
    case("kotlin package", '[bindings.kotlin]\npackage_name = "com.example.editor"\n'),
    case("swift without labels", "[bindings.swift]\nomit_argument_labels = true\n"),
    case("settings for other languages", "[bindings.python]\nanything = 1\n[bindings.ruby]\ncdylib_name = \"x\"\n"),
    case("unrelated rename", '[bindings.kotlin.rename]\nevent = "fire"\n'),
    case("unused member excluded",
         '[bindings.kotlin]\nexclude = ["SearchStore.last_read_us"]\n'
         '[bindings.swift]\nexclude = ["SearchStore.last_read_us"]\n'),
    case("same name in another crate renamed", code=TWO_ITEMS, shared=SHARED_RENAME),
    case("renamed custom type",
         '[bindings.kotlin.rename]\nNoteId = "ExternalId"\n[bindings.swift.rename]\nNoteId = "ExternalId"\n'),
    case("custom type with imports",
         '[bindings.kotlin.custom_types.BigInteger]\nimports = ["java.math.BigInteger"]\n'
         'lift = "java.math.BigInteger({})"\nlower = "{}.toString()"\n'),
    case("renamed application type",
         '[bindings.kotlin.rename]\nFailure = "Problem"\n[bindings.swift.rename]\nFailure = "Problem"\n'),
    case("excluded constructor", '[bindings.kotlin]\nexclude = ["WhitTrace.new"]\n',
         failure='[bindings.kotlin] exclude "WhitTrace.new" changes WhitTrace.new'),
    case("excluded constructor without query", '[bindings.kotlin]\nexclude = ["WhitTrace.new"]\n',
         query=False, warning="skipping the Kotlin tracing helpers"),
    case("renamed field", '[bindings.swift.rename]\n"SearchSnapshot.revision" = "rev"\n',
         failure='rename "SearchSnapshot.revision" = "rev" changes SearchSnapshot.revision'),
    case("renamed label", '[bindings.swift.rename]\n"SearchStore.observe.key" = "query"\n',
         failure="SearchStore.observe"),
    case("unknown setting", "[bindings.swift]\nfuture_option = true\n",
         failure="[bindings.swift] future_option is not a UniFFI 0.33 setting"),
    case("unknown setting without query", "[bindings.swift]\nfuture_option = true\n",
         query=False, warning="skipping the Swift tracing helpers"),
]


def check_config(directory):
    """Generate with uniffi.toml settings and compile what is generated."""
    src = directory / "src"
    src.mkdir()
    shared = directory / "shared"
    (shared / "src").mkdir(parents=True)
    (shared / "Cargo.toml").write_text("""
[package]
name = "shared"
version = "0.1.0"
edition = "2024"
[dependencies]
uniffi = "0.33"
""")
    (shared / "src/lib.rs").write_text(SHARED_CODE)
    deps = {name: (ROOT / path).as_posix() for name, path in [
        ("whit-tracing", "tracing"),
        ("whit-query", "query/rust/whit-query"),
        ("whit-query-uniffi", "query/rust/whit-query-uniffi"),
    ]}
    deps["shared"] = shared.as_posix()
    (directory / "Cargo.toml").write_text("""
[workspace]
members = ["shared"]
[package]
name = "config-test"
version = "0.1.0"
edition = "2024"
[lib]
crate-type = ["cdylib"]
[dependencies]
uniffi = "0.33"
""" + "".join(f'{name} = {{ path = "{path}" }}\n' for name, path in deps.items()))
    out = directory / "generated"
    config = directory / "uniffi.toml"
    shared_config = shared / "uniffi.toml"
    only = os.environ.get("WHIT_CONFIG_CASE")
    for c in CONFIG_CASES:
        if only and c["name"] != only:
            continue
        name, query, failure = c["name"], c["query"], c["failure"]
        (src / "lib.rs").write_text(CONFIG_CODE + c["code"])
        for path, text in [(config, c["toml"]), (shared_config, c["shared"])]:
            path.unlink(missing_ok=True)
            if text:
                path.write_text(text)
        shutil.rmtree(out, ignore_errors=True)
        args = ["--query"] if query else []
        stderr = build(directory, "host", *args, failure=failure, case="config " + name)
        if failure:
            print(f"config {name}: rejected", flush=True)
            continue
        # Only a setting that breaks the helpers may print anything about uniffi.toml.
        notes = [l for l in stderr.splitlines() if "uniffi.toml" in l or "skipping" in l]
        if c["warning"]:
            assert any(c["warning"] in l for l in notes), stderr
        else:
            assert not notes, stderr
        swift = out / "swift/WhitModels.swift"
        models = out / "kotlin/WhitModels.kt"
        assert (out / "kotlin/WhitCompose.kt").exists() == query
        if c["warning"]:
            # The skipped helpers would call what UniFFI did not emit.
            skipped, kept = (models, swift) if "Kotlin" in c["warning"] else (swift, models)
            assert not skipped.exists() and kept.exists()
        else:
            assert "enum WhitTracing" in swift.read_text()
            assert ("import WhitQuery" in swift.read_text()) == query
            assert "fun currentWhitTrace" in models.read_text()
            # The files must live in the package UniFFI chose for WhitTrace.
            bindings = next((out / "kotlin").rglob("config_test.kt"))
            assert package(models) == package(bindings), (package(models), package(bindings))
        if c["shared"]:
            # The other crate's Item really is in the library and renamed.
            assert any("class OtherItem" in p.read_text() for p in (out / "kotlin").rglob("*.kt"))
        print(f"config {name}: Kotlin {compile_kotlin(out)}, Swift {compile_swift(out)}", flush=True)

    # A type that is only named WhitTrace gets no helpers.
    if only:
        return
    config.unlink(missing_ok=True)
    shared_config.unlink(missing_ok=True)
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
    # WHIT_CONFIG_CASE=<name> runs only that uniffi.toml case.
    if not os.environ.get("WHIT_CONFIG_CASE"):
        with tempfile.TemporaryDirectory(dir=target, prefix="whit fixture ") as tmp:
            check(Path(tmp), "android" if "--android" in sys.argv else "host")
    if "--android" not in sys.argv:
        with tempfile.TemporaryDirectory(dir=target, prefix="whit fixture ") as tmp:
            check_config(Path(tmp))

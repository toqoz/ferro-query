"""One-off paired measurement on a disposable checkout."""
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
import os, sys, hashlib, time, subprocess, json

root = Path.cwd()
base = "0d9871d2d63a4ecb8b5595f7779529896bc3d54b"
head = "1b7ff6f05160b76ecd04414297c7d405a9652c41"
def run(*args, cwd=root):
    subprocess.run(args, cwd=cwd, check=True)

def replace(s, a, b):
    assert s.count(a) == 1, a
    return s.replace(a, b)

def make(label, ref):
    tree = tmp / label
    run("git", "worktree", "add", "--detach", tree, ref)
    path = tree / "cli/src/main.rs"
    src = path.read_text()
    for index, line in enumerate(["let project = cargo::Project::read", "for slice in &slices {", "if !args.no_bindings {", "platform::package(", "output.publish()?;"]):
        src = replace(src, line, f"let mark{index} = std::time::Instant::now();\n    " + line)
    src = replace(src, 'println!("Built', '''let mark5 = std::time::Instant::now();
    let marks = [mark0, mark1, mark2, mark3, mark4, mark5];
    eprintln!("PHASE {:?}", marks.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64() * 1000.).collect::<Vec<_>>());
    println!("Built''')
    path.write_text(src)
    # Same external crates. Force rebuilding both local packages even when their versions match.
    if label == "B":
        for pkg in ["whit-build","whit-query-bindgen"]:
            run("cargo","clean","--release","-p",pkg,cwd=tree)
    run("cargo","build","--locked","--release","-p","whit-build",cwd=tree)
    import shutil
    shutil.copy2(tmp/"build/release/whit", tmp/("whit"+label))

def compare(name, flags):
    dest = tmp / ("out-" + name)
    def once(label):
        cmd = [tmp/("whit"+label), "build", *flags, "--locked", "--manifest-path", "examples/catalog/Cargo.toml", "--out-dir", dest]
        t = time.perf_counter()
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        elapsed = (time.perf_counter() - t)*1000
        if proc.returncode:
            raise RuntimeError(proc.stderr[-4000:])
        phases = json.loads(proc.stderr.split("PHASE ")[-1].splitlines()[0])
        return [elapsed,*phases]
    def digest():
        return {str(p.relative_to(dest)):hashlib.sha256(p.read_bytes()).hexdigest() for p in dest.rglob("*") if p.is_file()}
    once("A")
    expected = digest()
    once("B")
    assert digest() == expected
    print("MATCH",name,len(expected),flush=True)
    file = root/"examples/catalog/src/lib.rs"
    src = file.read_text()
    for case,n in [("warm",24),("edit",8)]:
        data = {"A":[], "B":[]}
        for i in range(n):
            for label in ("AB" if i%2==0 else "BA"):
                if case=="edit":
                    file.write_text(replace(src, '"Ruby"', '"Ruby'+str(i)+label+'"'))
                data[label].append(once(label))
        if case=="warm":
            assert digest()==expected
        else:
            file.write_text(src)
        print("SAMPLES",name,case,json.dumps(data,separators=(',',':')),flush=True)
        for label,rows in data.items():
            print("MEDIANS",name,case,label,[round(median(a),3) for a in zip(*rows)],flush=True)

with TemporaryDirectory() as d:
    tmp = Path(d).resolve()
    os.environ["CARGO_TARGET_DIR"] = str(tmp/"build")
    make("A",base)
    make("B",head)
    os.environ["CARGO_TARGET_DIR"] = str(tmp/"catalog")
    if sys.platform == "darwin":
        run("rustup","target","add","aarch64-apple-ios-sim")
        compare("ios",["ios","--target","aarch64-apple-ios-sim"])
    else:
        compare("host",["host"])
        run("rustup","target","add","aarch64-linux-android","x86_64-linux-android")
        compare("android",["android","--abi","arm64-v8a,x86_64"])

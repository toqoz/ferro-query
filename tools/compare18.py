from pathlib import Path
import os, subprocess, time, tempfile, statistics, hashlib
root = Path.cwd()
subprocess.run(['rustup','target','add','aarch64-linux-android'],check=True)
subprocess.run(['cargo','build','--locked','--release','-p','whit-build'],check=True)
src = root / 'examples/catalog/src/lib.rs'
original = src.read_text()
assert original.count('"Ruby"')==1
profiles = ['full','limited','line-tables-only']
with tempfile.TemporaryDirectory() as d:
    def build(p):
        directory = Path(d)/p
        dest = directory/'out'
        cmd = [root/'target/release/whit','build','android','--abi','arm64-v8a','--locked','--manifest-path','examples/catalog/Cargo.toml','--out-dir',dest]
        start = time.perf_counter()
        subprocess.run(cmd,check=True,env=dict(os.environ,CARGO_TARGET_DIR=str(directory/'target'), CARGO_PROFILE_DEV_DEBUG=p))
        elapsed = 1000*(time.perf_counter()-start)
        return elapsed
    def bindings(p):
        out=Path(d)/p/'out/kotlin'
        return {str(f.relative_to(out)):hashlib.sha256(f.read_bytes()).hexdigest() for f in out.rglob('*.kt')}
    try:
        for p in profiles:
            build(p)
            lib=Path(d)/p/'out/jniLibs/arm64-v8a/libwhit_catalog.so'
            print('LIBSIZE',p,lib.stat().st_size,flush=True)
            assert bindings(p) and bindings(p)==bindings('full')
        for mode,n in [('warm',12),('edit',9)]:
            elapsed = {p:[] for p in profiles}
            for i in range(n):
                for p in profiles[i%3:]+profiles[:i%3]:
                    if mode=='edit':
                        src.write_text(original.replace('"Ruby"',f'"Ruby{i}"'))
                    elapsed[p].append(round(build(p),2))
            for p in profiles:
                print('RESULT',mode,p,statistics.median(elapsed[p]),elapsed[p],flush=True)
                assert bindings(p)==bindings('full')
    finally:
        src.write_text(original)

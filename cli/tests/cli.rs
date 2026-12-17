use std::{env, fs, process::Command};

#[test]
fn cargo_artifacts_are_selected_by_package_and_failed_builds_keep_the_last_output() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("two packages");
    let out = tmp.path().join("my output");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("Cargo.toml"),
        "[workspace]\nmembers=['a','b']\nresolver='3'\n",
    )
    .unwrap();
    for name in ["a", "b"] {
        let member = project.join(name);
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(member.join("Cargo.toml"), format!(
            "[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n[lib]\nname='lib_{name}'\n[features]\nmobile=[]\n"
        )).unwrap();
        fs::write(
            member.join("src/lib.rs"),
            r#"
            #[cfg(not(feature = "mobile"))]
            compile_error!("expected --features mobile");
            #[unsafe(no_mangle)]
            pub extern "C" fn example() -> u32 { 42 }
        "#,
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_whit"))
            .current_dir(tmp.path())
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", tmp.path().join("custom target"))
            .env("CARGO_BUILD_TARGET", "not-a-real-target")
            .args(["build", "host", "--manifest-path"])
            .arg(project.join("Cargo.toml"))
            .arg("--out-dir")
            .arg(&out)
            .args(args)
            .output()
            .unwrap()
    };
    let ambiguous = run(&["--no-bindings"]);
    assert!(String::from_utf8_lossy(&ambiguous.stderr).contains("select a workspace package"));
    let built = run(&["-p", "b", "--features", "mobile", "--no-bindings"]);
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let library = out.join("lib").join(format!(
        "{}lib_b{}",
        env::consts::DLL_PREFIX,
        env::consts::DLL_SUFFIX
    ));
    let before = fs::read(&library).unwrap();
    assert!(!before.is_empty());
    let missing_metadata = run(&["-p", "a", "--features", "mobile"]);
    assert!(!missing_metadata.status.success());
    assert!(String::from_utf8_lossy(&missing_metadata.stderr).contains("no UniFFI metadata"));
    assert!(!run(&["-p", "a", "--no-bindings"]).status.success());
    assert_eq!(fs::read(library).unwrap(), before);
}

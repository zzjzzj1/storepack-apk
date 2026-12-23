//! Exercise Cargo's actual include rules. A local build can contain many
//! unrelated files with the same basenames as release documentation.
use std::{fs, process::Command};

#[test]
fn source_archive_excludes_nested_build_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Cargo.toml"), include_str!("../Cargo.toml")).unwrap();
    let public = [
        "src/lib.rs",
        "src/main.rs",
        "build.rs",
        "README.md",
        "LICENSE",
        "THIRD-PARTY.md",
        "docs/o4.md",
        "src/o4/directory.rs",
        "src/packet_encode/o4/order.rs",
        "docs/structured-transforms.md",
        "docs/deflate-replay.md",
    ];
    let private = [
        "dist/experiment/README.md",
        "dist/archive/LICENSE",
        "dist/archive/THIRD-PARTY.md",
        "benchmarks/local/README.md",
        "dist/archive/src/other.rs",
    ];
    for name in public.iter().chain(&private) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, []).unwrap();
    }
    let result = Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["package", "--list", "--offline", "--allow-dirty"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let files = String::from_utf8(result.stdout).unwrap().replace('\\', "/");
    for name in public {
        assert!(files.lines().any(|f| f == name), "missing {name}");
    }
    for name in private {
        assert!(!files.lines().any(|f| f == name), "packaged {name}");
    }
}

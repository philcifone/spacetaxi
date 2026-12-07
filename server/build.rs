use std::path::Path;
use std::process::Command;

fn main() {
    let web_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
    let dist_file = web_dir.join("dist/decrypt.js");

    // Only rebuild if the output doesn't exist or source files changed
    println!("cargo::rerun-if-changed=../web/src/");
    println!("cargo::rerun-if-changed=../web/build.mjs");
    println!("cargo::rerun-if-changed=../web/package.json");

    // Skip the build when decrypt.js is already newer than every source
    // file. In Docker, web/src isn't copied in, so a prebuilt dist is used.
    let upload_file = web_dir.join("dist/upload.js");
    if dist_file.exists() && upload_file.exists() && !sources_newer_than(&web_dir, &dist_file) {
        return;
    }

    eprintln!("web/dist/*.js missing or stale, building web assets...");

    // Install npm dependencies if needed
    let node_modules = web_dir.join("node_modules");
    if !node_modules.exists() {
        let status = Command::new("npm")
            .arg("install")
            .current_dir(&web_dir)
            .status()
            .expect("failed to run 'npm install' — is npm installed?");
        assert!(status.success(), "npm install failed");
    }

    // Build web assets
    let status = Command::new("npm")
        .args(["run", "build"])
        .current_dir(&web_dir)
        .status()
        .expect("failed to run 'npm run build' — is npm installed?");
    assert!(status.success(), "web build failed");
}

/// True if any file under web/src (or the build config) was modified after
/// `output`. Missing sources count as "not newer".
fn sources_newer_than(web_dir: &Path, output: &Path) -> bool {
    let Ok(out_time) = output.metadata().and_then(|m| m.modified()) else {
        return true;
    };
    let mut stack = vec![
        web_dir.join("src"),
        web_dir.join("build.mjs"),
        web_dir.join("package.json"),
    ];
    while let Some(path) = stack.pop() {
        let Ok(meta) = path.metadata() else { continue };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                stack.extend(entries.flatten().map(|e| e.path()));
            }
        } else if meta.modified().map(|t| t > out_time).unwrap_or(false) {
            return true;
        }
    }
    false
}

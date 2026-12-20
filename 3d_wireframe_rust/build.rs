use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git_output(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn watch_git(git_dir: &Path) {
    let head = git_dir.join("HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed={}", head.display());
    }
    let packed = git_dir.join("packed-refs");
    if packed.exists() {
        println!("cargo:rerun-if-changed={}", packed.display());
    }
    if let Ok(content) = fs::read_to_string(&head) {
        if let Some(reference) = content.strip_prefix("ref: ") {
            let reference = reference.trim();
            if !reference.is_empty() {
                let path = git_output(&[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    reference,
                ])
                .map(PathBuf::from)
                .unwrap_or_else(|| git_dir.join(reference));
                if path.exists() {
                    println!("cargo:rerun-if-changed={}", path.display());
                }
            }
        }
    }
}

fn main() {
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
    println!("cargo:rerun-if-env-changed=OAK3D_COMMIT");

    if let Some(git_dir) = git_output(&["rev-parse", "--absolute-git-dir"]) {
        watch_git(Path::new(&git_dir));
    }

    let commit = std::env::var("OAK3D_COMMIT")
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| git_output(&["rev-parse", "--short=12", "HEAD"]))
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=OAK3D_COMMIT={commit}");
}

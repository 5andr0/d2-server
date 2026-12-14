//! Sets `D2_SERVER_REVISION`, the short revision serve-control reports: the variable of the same
//! name when the build sets it, else the checkout's commit, else `unknown`.

use std::{path::Path, process::Command};

fn main() {
    println!("cargo::rerun-if-env-changed=D2_SERVER_REVISION");
    let revision = std::env::var("D2_SERVER_REVISION")
        .ok()
        .filter(|revision| !revision.trim().is_empty())
        .or_else(checkout_revision)
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo::rustc-env=D2_SERVER_REVISION={}", revision.trim());
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(text.trim().to_owned()).filter(|text| !text.is_empty())
}

fn checkout_revision() -> Option<String> {
    let revision = git(&["rev-parse", "--short=8", "HEAD"])?;
    // Rerun after a commit or a checkout: the head and the branch it names.
    let mut watched = Vec::new();
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        watched.push(Path::new(&git_dir).join("HEAD"));
    }
    if let Some(common_dir) = git(&["rev-parse", "--git-common-dir"]) {
        let common_dir = Path::new(&common_dir);
        watched.push(common_dir.join("packed-refs"));
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watched.push(common_dir.join(branch));
        }
    }
    for path in watched.iter().filter(|path| path.exists()) {
        println!("cargo::rerun-if-changed={}", path.display());
    }
    Some(revision)
}

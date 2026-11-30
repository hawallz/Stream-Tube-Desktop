fn main() {
    // a build stamp shown next to the version (Settings > About), so it is clear which
    // build is running: build time, commit, "*" with uncommitted changes
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let time = run("date", &["+%Y%m%d.%H%M"]).unwrap_or_else(|| {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        secs.to_string()
    });
    let stamp = match run("git", &["rev-parse", "--short", "HEAD"]) {
        Some(hash) => {
            let dirty = run("git", &["status", "--porcelain", "--untracked-files=no"]).is_some();
            format!("{time} {hash}{}", if dirty { "*" } else { "" })
        }
        None => time,
    };
    println!("cargo:rustc-env=STREAMTUBE_BUILD={stamp}");

    // application icon (resource id 1 is what the window and taskbar use)
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/streamtube.rc");
        println!("cargo:rerun-if-changed=assets/streamtube.ico");
        println!("cargo:rerun-if-changed=assets/accent");
        let _ = embed_resource::compile("assets/streamtube.rc", embed_resource::NONE);
    }
}

//! Mirror tools/package.py's runner bundle beside the native Windows executable.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn stage(src: &Path, dest: &Path) {
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed={}", dest.display());
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    if fs::read(dest).ok()
        != Some(fs::read(src).unwrap_or_else(|e| panic!("{}: {e}", src.display())))
    {
        fs::copy(src, dest).unwrap_or_else(|e| panic!("{}: {e}", dest.display()));
    }
}

/// The flags for the runner's own build when the app is built with `--remap-path-prefix`, else none. The app's flags
/// would replace the runner's, which ask for the static C runtime. Without them the runner carries the folders of
/// this PC, and `tools/package.py` refuses it. So only what hides the folders goes along.
fn runner_flags(app: &str) -> Option<String> {
    let mut flags = vec!["-Ctarget-feature=+crt-static".to_string()];
    let mut given = app.split('\x1f');
    while let Some(flag) = given.next() {
        if flag == "--remap-path-prefix" {
            flags.extend(given.next().map(|what| format!("--remap-path-prefix={what}")));
        } else if flag.starts_with("--remap-path-prefix=") {
            flags.push(flag.to_string());
        }
    }
    (flags.len() > 1).then(|| flags.join("\x1f"))
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    // Native file dialogs link against the version 6 common controls.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rerun-if-changed=app.manifest");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}/app.manifest",
            env!("CARGO_MANIFEST_DIR")
        );
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let runner = root.join("runner");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let profile = out
        .ancestors()
        .find(|p| p.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .expect("Cargo profile directory above build/");
    let bundle = profile.join("runner");
    for file in [
        "src",
        "routes",
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
    ] {
        println!("cargo:rerun-if-changed={}", runner.join(file).display());
    }
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=RUSTFLAGS");
    // The runner is a standalone workspace with its own static CRT configuration.
    // Keep it optimized even for a debug frontend, as in the shipping package.
    // Build runner_camera.dll first so meridian-runner.exe can embed its exact SHA-256.
    let target = env::var("TARGET").unwrap();
    let flags = runner_flags(&env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default());
    let mut artifacts = runner.join("target");
    if target != env::var("HOST").unwrap() {
        artifacts.push(&target);
    }
    let build_runner_step = |extra: &[&str], dll_sha256: Option<&str>| {
        let mut cargo = Command::new(env::var_os("CARGO").unwrap());
        cargo
            .current_dir(&runner)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTFLAGS")
            .args(["build", "--locked", "--release", "--target-dir", "target"])
            .args(extra);
        if let Some(ref f) = flags {
            cargo.env("CARGO_ENCODED_RUSTFLAGS", f);
        }
        if let Some(hash) = dll_sha256 {
            cargo.env("MERIDIAN_RUNNER_DLL_SHA256", hash);
        }
        if target != env::var("HOST").unwrap() {
            cargo.args(["--target", &target]);
        }
        assert!(
            cargo.status().expect("start runner build").success(),
            "runner build failed"
        );
    };
    build_runner_step(&["--lib"], None);
    let dll = artifacts.join("release").join("runner_camera.dll");
    let dll_bytes = fs::read(&dll).expect("read built runner_camera.dll");
    let dll_sha256 = sha256_hex(&dll_bytes);
    build_runner_step(&["--bin", "meridian-runner"], Some(&dll_sha256));
    // The new hash makes Cargo link the DLL again, with other bytes. Put back the DLL that the exe expects.
    if fs::read(&dll).ok().as_deref() != Some(&dll_bytes[..]) {
        fs::write(&dll, &dll_bytes).expect("restore runner_camera.dll");
    }
    let exe = fs::read(artifacts.join("release").join("meridian-runner.exe"))
        .expect("read built meridian-runner.exe");
    assert!(
        exe.windows(dll_sha256.len()).any(|part| part == dll_sha256.as_bytes()),
        "meridian-runner.exe does not carry the SHA-256 of runner_camera.dll"
    );
    for name in ["meridian-runner.exe", "runner_camera.dll"] {
        stage(&artifacts.join("release").join(name), &bundle.join(name));
    }
    for name in ["LICENSE", "CREDITS.md"] {
        stage(&root.join(name), &profile.join(name));
    }
    for name in ["OFL-Inter.txt", "OFL-JetBrainsMono.txt"] {
        stage(
            &root.join("crates/meridian-egui/fonts").join(name),
            &profile.join(name),
        );
    }
    for name in ["LICENSE", "CREDITS.md", "SOURCES.md"] {
        stage(&runner.join(name), &bundle.join(name));
    }
    for entry in fs::read_dir(runner.join("routes")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if name.ends_with(".json") && !matches!(name, "meridian-riot.json" | "riot-shootout.json") {
            stage(&path, &bundle.join("routes").join(name));
        }
    }
    for name in ["PresentMon.exe", "PresentMon-LICENSE.txt"] {
        stage(
            &root.join("assets/activity-kit/tools").join(name),
            &bundle.join("tools").join(name),
        );
    }
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h { out.push_str(&format!("{word:08x}")); }
    out
}

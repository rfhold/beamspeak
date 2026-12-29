//! Builds the VP9 half of libvpx, which is a submodule, for any target.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const OPTIONS: &[&str] = &[
    "--disable-vp8",
    "--disable-vp9-highbitdepth",
    "--disable-postproc",
    "--disable-vp9-postproc",
    "--disable-examples",
    "--disable-tools",
    "--disable-docs",
    "--disable-unit-tests",
    "--disable-libyuv",
    "--disable-webm-io",
    "--disable-dependency-tracking",
    "--enable-realtime-only",
    "--enable-pic",
    // Others choose the size of what gets decoded.
    "--size-limit=4096x4096",
];
/// Without an assembler, which only release builds insist on.
const PLAIN: &[&str] = &["--target=generic-gnu"];

fn main() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("libvpx");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/vpx.c");
    println!("cargo::rerun-if-changed=libvpx/CHANGELOG");
    assert!(
        source.join("configure").is_file(),
        "run `git submodule update --init` to get libvpx"
    );
    let var = |name: &str| env::var(name).unwrap_or_default();
    let build = PathBuf::from(var("OUT_DIR")).join("libvpx");
    let _ = std::fs::remove_dir_all(&build);
    std::fs::create_dir_all(&build).unwrap();

    let compiler = cc::Build::new().opt_level(3).warnings(false).get_compiler();
    let archiver = cc::Build::new().get_archiver();
    // It has no assembler files for 64-bit ARM, so its system does not matter.
    let arm = ["--target=arm64-linux-gcc"];
    let target = match (&*var("CARGO_CFG_TARGET_ARCH"), &*var("CARGO_CFG_TARGET_OS")) {
        ("aarch64", _) => &arm[..],
        ("x86_64", _) if !has_nasm() => {
            assert_ne!(var("PROFILE"), "release", "nasm is needed to build libvpx");
            println!("cargo::warning=without nasm, encoding and decoding video is slow");
            PLAIN
        }
        ("x86_64", "windows") => &["--target=x86_64-win64-gcc", "--as=nasm"],
        ("x86_64", "macos") => &["--target=x86_64-darwin20-gcc", "--as=nasm"],
        ("x86_64", _) => &["--target=x86_64-linux-gcc", "--as=nasm"],
        (arch, _) => panic!("cannot build libvpx for {arch}"),
    };
    let flags: Vec<_> = compiler
        .args()
        .iter()
        .map(|it| it.to_str().unwrap())
        .collect();
    let flags = flags.join(" ");
    let path = compiler.path().to_str().unwrap();
    run(Command::new("sh")
        .arg(source.join("configure"))
        .args(OPTIONS)
        .args(target)
        .arg(format!("--extra-cflags={flags}"))
        .env("CC", path)
        .env("LD", path)
        .env("LDFLAGS", &flags)
        .env("AR", archiver.get_program())
        // Only C is built, but it wants to see one.
        .env("CXX", path)
        .current_dir(&build));
    // Windows has threads of its own, so that it need not come with a library.
    if var("CARGO_CFG_TARGET_OS") == "windows" {
        let config = build.join("vpx_config.h");
        let text = std::fs::read_to_string(&config).unwrap();
        let text = text.replace(
            "#define HAVE_PTHREAD_H 1",
            "#define HAVE_PTHREAD_H 0\n#include <errno.h>",
        );
        std::fs::write(&config, text).unwrap();
    }
    // `make` would otherwise take over the limits of the one that runs Cargo.
    run(Command::new("make")
        .arg(format!("-j{}", var("NUM_JOBS")))
        .arg("libvpx.a")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS")
        .current_dir(&build));

    cc::Build::new()
        .file("src/vpx.c")
        .include(&source)
        .include(&build)
        .opt_level(3)
        .compile("beamspeak_vpx");
    println!("cargo::rustc-link-search=native={}", build.display());
    println!("cargo::rustc-link-lib=static=vpx");
}

fn has_nasm() -> bool {
    let output = Command::new("nasm").arg("-v").output();
    output.is_ok_and(|it| it.status.success())
}

fn run(command: &mut Command) {
    let output = command
        .output()
        .unwrap_or_else(|err| panic!("{command:?}: {err}"));
    let text = |it: &[u8]| String::from_utf8_lossy(it).into_owned();
    if !output.status.success() {
        let log = Path::new(command.get_current_dir().unwrap()).join("config.log");
        let log = std::fs::read(log).map(|it| text(&it)).unwrap_or_default();
        let tail: Vec<_> = log.lines().rev().take(25).collect();
        let tail: Vec<_> = tail.into_iter().rev().collect();
        let (out, err) = (text(&output.stdout), text(&output.stderr));
        panic!("{command:?} failed\n{out}\n{err}\n{}", tail.join("\n"));
    }
}

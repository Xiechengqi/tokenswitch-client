use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    configure_reruns();
    generate_embedded_web_assets();
    generate_o200k();

    let commit = env_or_git(
        "TOKENSWITCH_BUILD_COMMIT",
        &["rev-parse", "HEAD"],
        "unknown",
    );
    let commit_short = env_or_git(
        "TOKENSWITCH_BUILD_COMMIT_SHORT",
        &["rev-parse", "--short=12", "HEAD"],
        "unknown",
    );
    let commit_message = env_or_git(
        "TOKENSWITCH_BUILD_COMMIT_MESSAGE",
        &["log", "-1", "--format=%s"],
        "unknown",
    );
    let commit_time = env_or_git(
        "TOKENSWITCH_BUILD_COMMIT_TIME",
        &["log", "-1", "--format=%cI"],
        "unknown",
    );
    let build_time = env::var("TOKENSWITCH_BUILD_TIME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(current_build_time);
    let target = env::var("TOKENSWITCH_BUILD_TARGET")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env::var("TARGET").ok())
        .unwrap_or_else(|| "unknown".to_string());
    let profile = env::var("TOKENSWITCH_BUILD_PROFILE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| env::var("PROFILE").ok())
        .unwrap_or_else(|| "unknown".to_string());
    let rustc_version = env_or_command(
        "TOKENSWITCH_BUILD_RUSTC_VERSION",
        "rustc",
        &["--version"],
        "unknown",
    );
    let dirty = env::var("TOKENSWITCH_BUILD_DIRTY")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| git_dirty().to_string());

    set_build_env("TOKENSWITCH_BUILD_COMMIT", &commit);
    set_build_env("TOKENSWITCH_BUILD_COMMIT_SHORT", &commit_short);
    set_build_env("TOKENSWITCH_BUILD_COMMIT_MESSAGE", &commit_message);
    set_build_env("TOKENSWITCH_BUILD_COMMIT_TIME", &commit_time);
    set_build_env("TOKENSWITCH_BUILD_TIME", &build_time);
    set_build_env("TOKENSWITCH_BUILD_TARGET", &target);
    set_build_env("TOKENSWITCH_BUILD_PROFILE", &profile);
    set_build_env("TOKENSWITCH_BUILD_RUSTC_VERSION", &rustc_version);
    set_build_env("TOKENSWITCH_BUILD_DIRTY", &dirty);
}

fn configure_reruns() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=assets/contract");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=Cargo.lock");
    println!("cargo:rerun-if-changed=web-dist");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_COMMIT");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_COMMIT_SHORT");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_COMMIT_MESSAGE");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_COMMIT_TIME");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_TIME");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_TARGET");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_PROFILE");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_RUSTC_VERSION");
    println!("cargo:rerun-if-env-changed=TOKENSWITCH_BUILD_DIRTY");

    if let Some(head_ref) = git_head_ref() {
        println!("cargo:rerun-if-changed={head_ref}");
    }
}

fn generate_embedded_web_assets() {
    let root = Path::new("web-dist");
    let assets = collect_web_assets(root).unwrap_or_else(|error| {
        panic!("failed to collect embedded web assets from web-dist: {error}");
    });
    for (_, path) in &assets {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut output = String::from("pub static EMBEDDED_WEB_ASSETS: &[EmbeddedWebAsset] = &[\n");
    for (index, (relative, path)) in assets.into_iter().enumerate() {
        let mut absolute = env::current_dir().unwrap().join(path);
        let source = fs::read(&absolute).expect("read embedded web asset");
        let mut gzip = false;
        if source.len() >= 4096 {
            use std::io::Write;
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            encoder.write_all(&source).unwrap();
            let compressed = encoder.finish().unwrap();
            if compressed.len() < source.len() {
                absolute = out_dir.join(format!("web-{index}.gz"));
                fs::write(&absolute, compressed).unwrap();
                gzip = true;
            }
        }
        output.push_str("    EmbeddedWebAsset {\n");
        output.push_str(&format!(
            "        path: {},\n",
            rust_string_literal(&relative)
        ));
        output.push_str(&format!(
            "        content_type: {},\n",
            rust_string_literal(content_type_for_path(&relative))
        ));
        output.push_str(&format!(
            "        gzip: {gzip},\n        original_len: {},\n",
            source.len()
        ));
        output.push_str(&format!(
            "        bytes: include_bytes!({}),\n",
            rust_string_literal(&absolute.display().to_string())
        ));
        output.push_str("    },\n");
    }
    output.push_str("];\n");

    fs::write(out_dir.join("embedded_web_assets.rs"), output)
        .expect("write embedded web assets module");
}

fn collect_web_assets(root: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let mut assets = Vec::new();
    if !root.is_dir() {
        return Ok(assets);
    }
    collect_web_assets_inner(root, root, &mut assets)?;
    assets.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(assets)
}

fn collect_web_assets_inner(
    root: &Path,
    dir: &Path,
    assets: &mut Vec<(String, PathBuf)>,
) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            collect_web_assets_inner(root, &path, assets)?;
            continue;
        }
        if !metadata.is_file() {
            continue;
        }
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        assets.push((relative, path));
    }
    Ok(())
}

fn content_type_for_path(path: &str) -> &'static str {
    match Path::new(path).extension().and_then(|value| value.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn rust_string_literal(value: &str) -> String {
    format!("{value:?}")
}

fn git_head_ref() -> Option<String> {
    let head = fs::read_to_string(".git/HEAD").ok()?;
    let relative = head.trim().strip_prefix("ref: ")?;
    let path = Path::new(".git").join(relative);
    Some(path.display().to_string())
}

fn env_or_git(name: &str, args: &[&str], fallback: &str) -> String {
    env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| command_output("git", args))
        .unwrap_or_else(|| fallback.to_string())
}

fn env_or_command(name: &str, command: &str, args: &[&str], fallback: &str) -> String {
    env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| command_output(command, args))
        .unwrap_or_else(|| fallback.to_string())
}

fn command_output(command: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(command).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn git_dirty() -> bool {
    // Cargo watches .git/index. A status check must not refresh it during the build.
    command_output(
        "git",
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=normal",
        ],
    )
    .is_some()
}

fn current_build_time() -> String {
    command_output("date", &["-u", "+%Y-%m-%dT%H:%M:%SZ"]).unwrap_or_else(|| {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        format!("unix:{seconds}")
    })
}

fn set_build_env(name: &str, value: &str) {
    println!("cargo:rustc-env={name}={}", sanitize(value));
}

fn sanitize(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_string()
}

// Keep both tiktoken hash maps and base64 decoding on the build host. The
// client only needs ordinary ranks; special token spellings are plain text.
fn generate_o200k() {
    const VOCAB: u32 = 199_998;
    const BUCKETS: usize = 128 * 256;
    let bpe = tiktoken_rs::o200k_base().expect("load pinned o200k_base vocabulary");
    let mut buckets = vec![Vec::new(); BUCKETS];
    for rank in 0..VOCAB {
        let bytes = bpe.decode_bytes(&[rank]).expect("ordinary token");
        let bucket = (bytes.len() - 1) * 256 + usize::from(bytes[0]);
        buckets[bucket].push((bytes, rank));
    }
    assert!(bpe.decode_bytes(&[VOCAB]).is_err());
    // Each index is a byte offset. Within a bucket the suffix has fixed
    // width and is followed by a 24-bit little-endian rank.
    let mut table = vec![0u8; (BUCKETS + 1) * 4];
    for (index, bucket) in buckets.iter_mut().enumerate() {
        bucket.sort_unstable();
        for (token, rank) in bucket {
            table.extend_from_slice(&token[1..]);
            table.extend_from_slice(&rank.to_le_bytes()[..3]);
        }
        let end = u32::try_from(table.len()).unwrap();
        let offset = (index + 1) * 4;
        table[offset..offset + 4].copy_from_slice(&end.to_le_bytes());
    }
    table[..4].copy_from_slice(&(((BUCKETS + 1) * 4) as u32).to_le_bytes());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("o200k.bin"), table).unwrap();
    println!(
        "cargo:rustc-env=O200K_PATTERN={}",
        tiktoken_rs::O200K_BASE_PAT_STR
    );
}

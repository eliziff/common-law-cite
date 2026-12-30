//! Build-time deterministic `ENGINE_FINGERPRINT: u64` over `registry/*`, key version, and v2 IR version.
//! Any registry edit or engine schema bump automatically invalidates downstream `.cites` sidecars
//! and incremental paragraph caches in O(1).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const ENGINE_SCHEMA_TAG: &[u8] = b"common-law-cite:v2:key=4:ir=1";

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

#[inline]
fn fnv_mix(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let reg_dir = manifest_dir.join("registry");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=registry");

    let mut files = Vec::new();
    collect_files(&reg_dir, &mut files);
    files.sort();

    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    h = fnv_mix(h, ENGINE_SCHEMA_TAG);
    for path in &files {
        let rel = path.strip_prefix(&manifest_dir).unwrap_or(path);
        // Normalize Windows backslashes to forward slashes so fingerprint is OS-independent!
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        println!("cargo:rerun-if-changed={rel_norm}");
        h = fnv_mix(h, rel_norm.as_bytes());
        h = fnv_mix(h, b"\0");
        if let Ok(data) = fs::read(path) {
            h = fnv_mix(h, &(data.len() as u64).to_le_bytes());
            h = fnv_mix(h, &data);
        }
        h = fnv_mix(h, b"\xff");
    }
    // Final avalanche mix
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^= h >> 33;

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let code = format!(
        "/// Compile-time fingerprint over the citation registry, aliases, key schema, and v2 IR version.\n\
         /// Downstream `.cites` sidecars and incremental unit caches check this in O(1) for invalidation.\n\
         pub const ENGINE_FINGERPRINT: u64 = 0x{h:016x}_u64;\n"
    );
    fs::write(out_dir.join("engine_fingerprint.rs"), code).expect("write engine_fingerprint.rs");
}

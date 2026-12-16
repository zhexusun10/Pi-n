//! Explicit volume probe. Normal unit tests must also pass on non-CoW hosts.
use super::*;
use std::io::{Seek, SeekFrom, Write};

// Scoped to the probe thread. A successful stand-alone clone alone does
// not prove that the checkout retained the primed inode.
thread_local! {
    pub(super) static PRIMED_ID: std::cell::Cell<Option<u128>> = const { std::cell::Cell::new(None) };
}

#[test]
#[ignore = "set TMPDIR (or TEMP/TMP) and PI_N_DATA_DIR to the volume to measure"]
fn private_workspace_storage_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("src");
    let run = tmp
        .path()
        .join(".pi-n-worktrees")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&source).unwrap();
    let name = "model.weights";
    let original = source.join(name);
    // Dense, non-cluster-aligned bytes. Neither a sparse optimization nor a
    // byte fallback may satisfy a CI job that explicitly requires cloning.
    let mut output = fs::File::create_new(&original).unwrap();
    let mut block = [0u8; 65536];
    let mut value = 0x924f3e77u32;
    for chunk in block.chunks_exact_mut(4) {
        value ^= value << 13;
        value ^= value >> 17;
        value ^= value << 5;
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    for _ in 0..512 {
        output.write_all(&block).unwrap();
    }
    output.write_all(b"unaligned tail").unwrap();
    output.sync_all().unwrap();
    drop(output);
    let length = fs::metadata(&original).unwrap().len();
    let hash = |path: &Path| git2::Oid::hash_file(git2::ObjectType::Blob, path).unwrap();
    let id = hash(&original);
    let base = workspace::snapshot_repository(&source).unwrap();
    let seed = record_path(&source, &base)
        .unwrap()
        .join("cow")
        .join(id.to_string());
    let require_clone = std::env::var_os("PI_N_REQUIRE_NATIVE_CLONE").is_some();
    let cloned =
        seed.is_file() && crate::native_copy::try_clone(&seed, &tmp.path().join("probe")).unwrap();
    assert!(
        !require_clone || cloned,
        "the selected volumes did not produce a native clone"
    );
    let a = run.join("a");
    let b = run.join("b");
    let before = workspace::available_bytes(tmp.path()).unwrap();
    for slot in [&a, &b] {
        PRIMED_ID.set(None);
        workspace::prepare(&source, slot, &base, &[]).unwrap();
        if cloned {
            let file = slot.join(name);
            let (id, links) =
                crate::workspace_metadata::file_identity(&file, &fs::metadata(&file).unwrap())
                    .unwrap();
            assert_eq!(links, 1, "a private leaf cannot be a shared hard link");
            assert_eq!(
                PRIMED_ID.take(),
                Some(id),
                "Git did not retain the cloned leaf"
            );
        }
    }
    let used = before.saturating_sub(workspace::available_bytes(tmp.path()).unwrap());
    eprintln!("private-workspace probe: os={} native_clone={cloned} logical_bytes={} free_space_delta={used}", std::env::consts::OS, 2 * length);
    if std::env::var_os("PI_N_EXCLUSIVE_CLONE_VOLUME").is_some() {
        assert!(
            cloned && used < length,
            "two workspaces consumed at least a full extra copy"
        );
    }
    let first = a.join(name);
    assert_eq!(hash(&first), id);
    let mut writer = fs::OpenOptions::new().write(true).open(&first).unwrap();
    writer.write_all(b"replace").unwrap();
    writer.seek(SeekFrom::End(-4)).unwrap();
    writer.write_all(b"edit").unwrap();
    writer.sync_all().unwrap();
    drop(writer);
    assert_ne!(hash(&first), id);
    assert_eq!(hash(&b.join(name)), id);
    assert_eq!(hash(&original), id);
    if cloned {
        assert_eq!(hash(&seed), id);
    }
}

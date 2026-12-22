//! Small made-up paks in a temp folder; no game data.

use super::*;

const SECTOR: usize = 0x800;

fn text(seed: u8, n: usize) -> Vec<u8> {
    (0..n).map(|i| seed.wrapping_add((i / 7 % 23) as u8)).collect()
}

/// kind: 0 stored, 1 zlib, 2 LZMA
fn build(entries: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
    let count = entries.len();
    let mut table: Vec<u8> = Vec::new(); // u8 chunk table (all test entries are small)
    let mut blobs = Vec::new();
    for (_, kind, data) in entries {
        let comp = if *kind == 0 { 0xffff_ffffu32 } else { kind << 28 | table.len() as u32 };
        let mut blob = Vec::new();
        if *kind == 0 {
            blob = data.clone();
        } else {
            for chunk in data.chunks(32768) {
                blob.resize(blob.len().next_multiple_of(SECTOR), 0);
                table.push(0x80 | (blob.len() / SECTOR) as u8);
                let (length, packed) = if *kind == 1 {
                    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                    z.write_all(chunk).unwrap();
                    let z = z.finish().unwrap();
                    (z.len(), z)
                } else {
                    let mut z = Vec::new();
                    let o = lzma_rs::compress::Options { unpacked_size: lzma_rs::compress::UnpackedSize::SkipWritingToHeader };
                    lzma_rs::lzma_compress_with_options(&mut &chunk[..], &mut z, &o).unwrap();
                    (z.len() - 5, z)
                };
                blob.extend((length as u32).to_le_bytes());
                blob.extend(packed);
            }
        }
        blobs.push((comp, data.len() as u32, blob));
    }
    let toc = count * 20 + table.len();
    let mut out = vec![0u8; 56 + toc];
    out[..4].copy_from_slice(b"IGA\x1a");
    let put = |out: &mut Vec<u8>, at: usize, v: u32| out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    for (at, v) in [(4, 13), (8, toc), (12, count), (16, SECTOR), (36, table.len())] {
        put(&mut out, at, v as u32);
    }
    out[56 + count * 20..56 + toc].copy_from_slice(&table);
    for (i, (comp, size, blob)) in blobs.into_iter().enumerate() {
        out.resize(out.len().next_multiple_of(SECTOR), 0);
        let at = 56 + count * 4 + i * 16;
        let off = out.len() as u32;
        for (k, v) in [off, 0x100 * i as u32, size, comp].into_iter().enumerate() {
            put(&mut out, at + k * 4, v);
        }
        out.extend(blob);
    }
    out.resize(out.len().next_multiple_of(SECTOR), 0);
    let names_off = out.len();
    let mut names = vec![0u8; count * 4];
    for (i, (path, ..)) in entries.iter().enumerate() {
        let at = names.len() as u32;
        names[i * 4..i * 4 + 4].copy_from_slice(&at.to_le_bytes());
        names.extend(format!("full/{path}\0{path}\0").bytes());
    }
    put(&mut out, 40, names_off as u32);
    put(&mut out, 48, names.len() as u32);
    out.extend(names);
    out
}

struct Fx {
    root: PathBuf,
    arc: PathBuf,
    backups: PathBuf,
}

impl Drop for Fx {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn get(f: &Fx, pak: &str, asset: &str) -> Vec<u8> {
    let mut p = Pak::open(&f.arc.join(pak)).unwrap();
    let d = p.desc(p.find(asset).unwrap());
    p.extract(d).unwrap()
}

const A: &str = "a.pak";
const B: &str = "b.pak";

fn originals() -> Vec<(&'static str, &'static str, u32, Vec<u8>)> {
    vec![
        (A, "one", 0, text(1, 5000)),
        (A, "two", 1, text(2, 40000)),
        (A, "keep", 2, text(3, 40000)),
        (B, "three", 2, text(4, 70000)),
    ]
}

fn fixture(name: &str) -> Fx {
    let root = std::env::temp_dir().join(format!("astro-skins-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let f = Fx { arc: root.join("archives"), backups: root.join("backups"), root };
    fs::create_dir_all(&f.arc).unwrap();
    for pak in [A, B] {
        let list: Vec<_> = originals().into_iter().filter(|e| e.0 == pak).map(|e| (e.1, e.2, e.3)).collect();
        fs::write(f.arc.join(pak), build(&list)).unwrap();
    }
    f
}

fn pack(f: &Fx, id: &str, assets: &[(&str, &str)]) -> Pack {
    let dir = f.root.join("packs").join(id);
    fs::create_dir_all(&dir).unwrap();
    let mut entries = Vec::new();
    for (pak, asset) in assets {
        let original = originals().into_iter().find(|e| e.0 == *pak && e.1 == *asset).unwrap().3;
        let patched = format!("{id} {asset} ").repeat(900).into_bytes();
        for d in [&original, &patched] {
            fs::write(dir.join(format!("{}.bin", sha(d))), d).unwrap();
        }
        entries.push(json!({"pak": pak, "asset": asset, "original": sha(&original), "patched": sha(&patched)}));
    }
    fs::write(dir.join("pack.json"), json!({"name": id, "replaces": "x", "entries": entries}).to_string()).unwrap();
    load_packs(&f.root.join("packs")).unwrap().into_iter().find(|p| p.id == id).unwrap()
}

fn run(f: &Fx, p: &Pack, install: bool) -> Result<String> {
    apply(p, &f.arc, &f.backups, install, &|| false)
}

fn assert_original(f: &Fx) {
    for (pak, asset, _, data) in originals() {
        assert_eq!(get(f, pak, asset), data, "{pak} {asset}");
    }
}

#[test]
fn reads_all_compressions() {
    assert_original(&fixture("read"));
}

#[test]
fn install_and_restore_keep_the_other_skin() {
    let f = fixture("two");
    let x = pack(&f, "x", &[(A, "one"), (B, "three")]);
    let y = pack(&f, "y", &[(A, "two")]);
    run(&f, &x, true).unwrap();
    run(&f, &y, true).unwrap();
    assert_eq!(state(&x, &f.arc).unwrap(), State::Installed);
    assert_eq!(get(&f, B, "three"), "x three ".repeat(900).into_bytes());

    run(&f, &x, false).unwrap();
    assert_eq!(state(&x, &f.arc).unwrap(), State::Original);
    assert_eq!(state(&y, &f.arc).unwrap(), State::Installed);
    assert_eq!(get(&f, A, "keep"), text(3, 40000));
    run(&f, &y, false).unwrap();
    assert_original(&f);
}

#[test]
fn toggling_does_not_grow_the_pak() {
    let f = fixture("grow");
    let x = pack(&f, "x", &[(A, "one"), (A, "two")]);
    run(&f, &x, true).unwrap();
    run(&f, &x, false).unwrap();
    let len = fs::metadata(f.arc.join(A)).unwrap().len();
    run(&f, &x, true).unwrap();
    run(&f, &x, false).unwrap();
    assert_eq!(fs::metadata(f.arc.join(A)).unwrap().len(), len);
}

#[test]
fn restores_a_mod_the_app_did_not_install() {
    let f = fixture("foreign");
    let x = pack(&f, "x", &[(A, "one")]);
    run(&f, &x, true).unwrap();
    fs::remove_dir_all(&f.backups).unwrap();
    run(&f, &x, false).unwrap();
    assert_original(&f);
}

#[test]
fn refuses_running_game_conflict_and_damaged_pack() {
    let f = fixture("refuse");
    let x = pack(&f, "x", &[(A, "one"), (B, "three")]);
    let other = pack(&f, "other", &[(B, "three")]);
    let before = |f: &Fx| (fs::read(f.arc.join(A)).unwrap(), fs::read(f.arc.join(B)).unwrap());

    let b = before(&f);
    assert!(apply(&x, &f.arc, &f.backups, true, &|| true).unwrap_err().contains("running"));
    assert_eq!(before(&f), b);

    // another mod holds one entry in the second pak: the first pak must not be written either
    run(&f, &other, true).unwrap();
    let b = before(&f);
    assert_eq!(state(&x, &f.arc).unwrap(), State::Conflict);
    assert!(run(&f, &x, true).unwrap_err().contains("conflict"));
    assert!(run(&f, &x, false).unwrap_err().contains("conflict"));
    assert_eq!(before(&f), b);
    run(&f, &other, false).unwrap();

    fs::write(x.dir.join(format!("{}.bin", x.entries[1].patched)), b"junk").unwrap();
    let b = before(&f);
    assert!(run(&f, &x, true).unwrap_err().contains("damaged"));
    assert_eq!(before(&f), b);
}

#[test]
fn an_interrupted_write_is_undone() {
    let f = fixture("journal");
    let path = f.arc.join(A);
    let before = fs::read(&path).unwrap();
    let p = Pak::open(&path).unwrap();
    let edit = pak::plan(&p, &[(0, Write_::Append(vec![9; 100]))]);
    save_journal(&f.arc, A, p.len, &p.head, &edit.head).unwrap();
    // power lost half way through the header write
    let mut half = before.clone();
    half.extend(&edit.tail);
    half[..60].copy_from_slice(&edit.head[..60]);
    drop(p);
    fs::write(&path, &half).unwrap();
    recover(&f.arc).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);

    // but never over someone else's later change
    save_journal(&f.arc, A, before.len() as u64, &before[..edit.head.len()], &edit.head).unwrap();
    let mut changed = before.clone();
    changed[80] ^= 0x5a;
    fs::write(&path, &changed).unwrap();
    assert!(recover(&f.arc).is_err());
    assert_eq!(fs::read(&path).unwrap(), changed);
}

#[test]
fn rejects_path_traversal_in_a_pack() {
    let f = fixture("traversal");
    let d = f.root.join("packs/bad");
    fs::create_dir_all(&d).unwrap();
    let h = "0".repeat(64);
    let j = json!({"name": "b", "replaces": "x", "entries": [{"pak": "..\\a.pak", "asset": "one", "original": h, "patched": h}]});
    fs::write(d.join("pack.json"), j.to_string()).unwrap();
    assert!(load_packs(&f.root.join("packs")).is_err());
}

//! Mod packs, their state in the game, and install / restore with backups.
//!
//! packs/<id>/pack.json  {"name","replaces","entries":[{"pak","asset","original","patched"}]}
//! packs/<id>/<sha256>.bin  the bytes named by "original" and "patched"

use crate::pak::{self, Desc, Edit, Pak, Write_};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, String>;

fn ctx<T, E: std::fmt::Display>(r: std::result::Result<T, E>, what: impl std::fmt::Display) -> Result<T> {
    r.map_err(|e| format!("{what}: {e}"))
}

pub fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Desc> {
    let mut d = [0; 16];
    if s.len() != 32 || !s.is_ascii() {
        return None;
    }
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(d)
}

#[derive(Clone)]
pub struct Entry {
    pub pak: String,
    pub asset: String,
    pub original: String,
    pub patched: String,
}

#[derive(Clone)]
pub struct Pack {
    pub id: String,
    pub name: String,
    pub replaces: String,
    pub dir: PathBuf,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Original,
    Installed,
    Partial,
    Conflict,
}

pub fn load_packs(root: &Path) -> Result<Vec<Pack>> {
    let mut packs = Vec::new();
    let Ok(dir) = fs::read_dir(root) else { return Ok(packs) };
    for d in dir.flatten().map(|e| e.path()).filter(|p| p.join("pack.json").is_file()) {
        packs.push(ctx(load_pack(&d), d.display())?);
    }
    packs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(packs)
}

fn load_pack(dir: &Path) -> Result<Pack> {
    let j: Value = ctx(serde_json::from_slice(&ctx(fs::read(dir.join("pack.json")), "pack.json")?), "pack.json")?;
    let text = |v: &Value, k: &str| v[k].as_str().map(str::to_owned).ok_or(format!("pack.json: missing \"{k}\""));
    let mut entries = Vec::new();
    for e in j["entries"].as_array().ok_or("pack.json: missing \"entries\"")? {
        let x = Entry { pak: text(e, "pak")?, asset: text(e, "asset")?, original: text(e, "original")?, patched: text(e, "patched")? };
        // both become file names: nothing that could leave the archives or the pack folder
        if !x.pak.ends_with(".pak") || x.pak.contains(['/', '\\', ':']) {
            return Err(format!("bad pak name {:?}", x.pak));
        }
        if [&x.original, &x.patched].iter().any(|h| h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit())) {
            return Err("bad hash in pack.json".into());
        }
        entries.push(x);
    }
    let mut seen = HashSet::new();
    if entries.is_empty() || !entries.iter().all(|e| seen.insert((&e.pak, &e.asset))) {
        return Err("pack.json: no entries, or an entry twice".into());
    }
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Pack { id, name: text(&j, "name")?, replaces: text(&j, "replaces")?, dir: dir.to_owned(), entries })
}

/// The CUSA folder is the one holding eboot.bin; its paks are in archives/.
pub fn archives(game: &Path) -> Result<PathBuf> {
    let a = game.join("archives");
    if game.join("eboot.bin").is_file() && a.join("update.pak").is_file() {
        Ok(a)
    } else {
        Err("choose the game's CUSA folder (the one with eboot.bin and archives\\update.pak)".into())
    }
}

/// Same process check as the CTRNF modding SDK. If the check itself fails, assume the game runs.
pub fn game_running() -> bool {
    let mut c = std::process::Command::new("tasklist");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no console window
    c.output().map_or(true, |o| {
        let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
        !o.status.success() || t.contains("sacredfire") || t.contains("shadps4")
    })
}

fn by_pak(pack: &Pack) -> BTreeMap<&str, Vec<&Entry>> {
    let mut m: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
    for e in &pack.entries {
        m.entry(&e.pak).or_default().push(e);
    }
    m
}

pub fn state(pack: &Pack, arc: &Path) -> Result<State> {
    let (mut orig, mut ours) = (0, 0);
    for (name, entries) in by_pak(pack) {
        let mut p = ctx(Pak::open(&arc.join(name)), name)?;
        for e in entries {
            let d = p.desc(ctx(p.find(&e.asset), name)?);
            let cur = sha(&ctx(p.extract(d), &e.asset)?);
            if cur == e.patched {
                ours += 1;
            } else if cur == e.original {
                orig += 1;
            } else {
                return Ok(State::Conflict);
            }
        }
    }
    Ok(match (orig, ours) {
        (_, 0) => State::Original,
        (0, _) => State::Installed,
        _ => State::Partial,
    })
}

fn payload(pack: &Pack, hash: &str) -> Result<Vec<u8>> {
    let data = ctx(fs::read(pack.dir.join(format!("{hash}.bin"))), format!("pack file {hash}.bin"))?;
    if sha(&data) != *hash {
        return Err(format!("pack file {hash}.bin is damaged"));
    }
    Ok(data)
}

fn write_synced(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    let r = fs::File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all()));
    ctx(r.and_then(|()| fs::rename(&tmp, path)), path.display())
}

// ---- journal: the old and new header of every pak being written, so an interrupted write can be undone.
// It sits beside the paks, so it always belongs to the right game.

fn journal_path(arc: &Path, pak: &str) -> PathBuf {
    arc.join(format!("{pak}.astro-journal"))
}

fn save_journal(arc: &Path, pak: &str, old_len: u64, old: &[u8], new: &[u8]) -> Result<()> {
    let mut j = old_len.to_le_bytes().to_vec();
    j.extend_from_slice(old);
    j.extend_from_slice(new);
    write_synced(&journal_path(arc, pak), &j)
}

/// Put back the header of every journalled pak and cut off what was appended.
/// Refuses if the header holds anything that is neither the old nor the new byte (someone else wrote since).
pub fn recover(arc: &Path) -> Result<()> {
    let Ok(list) = fs::read_dir(arc) else { return Ok(()) };
    for path in list.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "astro-journal")) {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let j = ctx(fs::read(&path), path.display())?;
        if j.len() < 8 + 112 || (j.len() - 8) % 2 != 0 {
            return Err(format!("damaged journal {}", path.display()));
        }
        let old_len = u64::from_le_bytes(j[..8].try_into().unwrap());
        let (old, new) = j[8..].split_at((j.len() - 8) / 2);
        let mut f = ctx(pak::open_exclusive(&arc.join(&name)), &name)?;
        let mut head = vec![0; old.len()];
        ctx(pak::read_at(&mut f, 0, &mut head), &name)?;
        if head.iter().zip(old).zip(new).any(|((h, o), n)| h != o && h != n) {
            return Err(format!("{name} changed after an interrupted write; not touching it. Delete {} once checked.", path.display()));
        }
        ctx(pak::commit(&mut f, 0, &Edit { head: old.to_vec(), tail: Vec::new() }), &name)?;
        ctx(f.set_len(old_len), &name)?;
        ctx(fs::remove_file(&path), path.display())?;
    }
    Ok(())
}

// ---- apply

/// Descriptors seen for the bytes of each entry: restoring or re-installing can point back at them
/// instead of growing the pak again. Also the record of what was backed up.
fn load_manifest(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(b) => ctx(serde_json::from_slice(&b), path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

struct Job<'a> {
    name: &'a str,
    file: fs::File,
    old_len: u64,
    old_head: Vec<u8>,
    edit: Edit,
    /// (descriptor offset, expected bytes hash, asset)
    check: Vec<(usize, String, &'a str)>,
}

/// Install (`install = true`) or restore one pack. Every entry of every pak is checked before the first
/// write; if a write fails, every pak already written is put back.
pub fn apply(pack: &Pack, arc: &Path, backups: &Path, install: bool, running: &dyn Fn() -> bool) -> Result<String> {
    if running() {
        return Err("the game is running: close it first".into());
    }
    let dir = backups.join(&pack.id);
    ctx(fs::create_dir_all(&dir), dir.display())?;
    recover(arc)?;
    let mpath = dir.join("manifest.json");
    let mut man = load_manifest(&mpath)?;

    let mut jobs = Vec::new();
    for (name, entries) in by_pak(pack) {
        let file = ctx(pak::open_exclusive(&arc.join(name)), format!("{name} (is the game open?)"))?;
        let mut p = ctx(Pak::read(ctx(file.try_clone(), name)?), name)?;
        let mut todo = Vec::new();
        let mut check = Vec::new();
        for e in entries {
            let i = ctx(p.find(&e.asset), name)?;
            let d = p.desc(i);
            let data = ctx(p.extract(d), &e.asset)?;
            let cur = sha(&data);
            if cur != e.original && cur != e.patched {
                return Err(format!("conflict: {} in {name} was changed by another mod. Nothing was written.", e.asset));
            }
            let want = if install { &e.patched } else { &e.original };
            if cur == *want {
                continue;
            }
            // back up what is about to be replaced, and re-read it before the pak is touched
            let bak = dir.join(format!("{cur}.bin"));
            if fs::read(&bak).map_or(true, |b| sha(&b) != cur) {
                write_synced(&bak, &data)?;
                if sha(&ctx(fs::read(&bak), bak.display())?) != cur {
                    return Err(format!("backup write failed: {}", bak.display()));
                }
            }
            let key = format!("{name}|{}", e.asset);
            man[&key][&cur] = json!(hex(&d));
            let kept = man[&key][want].as_str().and_then(unhex);
            let w = match kept {
                Some(k) if p.extract(k).is_ok_and(|b| sha(&b) == *want) => Write_::Repoint(k),
                _ => Write_::Append(payload(pack, want)?),
            };
            check.push((p.desc_at(i), want.clone(), e.asset.as_str()));
            todo.push((i, w));
        }
        if !todo.is_empty() {
            let edit = pak::plan(&p, &todo);
            jobs.push(Job { name, file, old_len: p.len, old_head: p.head.clone(), edit, check });
        }
    }
    write_synced(&mpath, man.to_string().as_bytes())?;
    if jobs.is_empty() {
        return Ok(if install { "already installed" } else { "already original" }.into());
    }
    if running() {
        return Err("the game was started: close it first. Nothing was written.".into());
    }

    for j in &jobs {
        save_journal(arc, j.name, j.old_len, &j.old_head, &j.edit.head)?;
    }
    let mut written = 0;
    for j in &mut jobs {
        if let Err(e) = write_job(j) {
            drop(jobs); // release the exclusive handles
            return Err(match recover(arc) {
                Ok(()) => format!("write failed, nothing changed: {e}"),
                Err(r) => format!("write failed: {e}. Undo also failed: {r}"),
            });
        }
        written += j.check.len();
    }
    for j in &jobs {
        ctx(fs::remove_file(journal_path(arc, j.name)), "journal")?;
    }
    Ok(format!("{} {written} entries, verified", if install { "installed" } else { "restored" }))
}

fn write_job(j: &mut Job) -> Result<()> {
    ctx(pak::commit(&mut j.file, j.old_len, &j.edit), j.name)?;
    let mut p = ctx(Pak::read(ctx(j.file.try_clone(), j.name)?), j.name)?;
    // no descriptor other than ours may differ
    let mine: HashSet<usize> = j.check.iter().map(|c| c.0).collect();
    let others_ok = (0..p.count()).all(|i| {
        let at = p.desc_at(i);
        mine.contains(&at) || p.head[at..at + 16] == j.old_head[at..at + 16]
    });
    if !others_ok {
        return Err(format!("{}: another entry changed", j.name));
    }
    for (at, want, asset) in &j.check {
        let d: Desc = p.head[*at..*at + 16].try_into().unwrap();
        if sha(&ctx(p.extract(d), asset)?) != *want {
            return Err(format!("{}: {asset} did not read back", j.name));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

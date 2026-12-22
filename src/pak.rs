//! IGA v13 `.pak` archives: read, extract (stored / zlib / LZMA chunks) and entry-level writes.
//! A write appends the new bytes, repoints the entry's 16-byte descriptor and moves the name table after
//! the data. No other descriptor changes.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const STORED: u32 = 0xffff_ffff;
const CHUNK: usize = 32768;

pub type Desc = [u8; 16];

pub struct Pak {
    file: File,
    pub len: u64,
    /// header (56 bytes) + table of contents
    pub head: Vec<u8>,
    names: Vec<u8>,
    paths: Vec<String>,
    tables: [Vec<u32>; 3],
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// Open for writing and, on Windows, refuse while anyone else (the game) has the file open.
pub fn open_exclusive(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
    o.open(path)
}

impl Pak {
    pub fn open(path: &Path) -> io::Result<Pak> {
        Pak::read(File::open(path)?)
    }

    pub fn read(mut file: File) -> io::Result<Pak> {
        let len = file.seek(SeekFrom::End(0))?;
        let mut head = vec![0u8; 56];
        read_at(&mut file, 0, &mut head)?;
        if &head[..4] != b"IGA\x1a" || u32_at(&head, 4) != 13 {
            return Err(bad("not an IGA v13 archive"));
        }
        let (toc, count) = (u32_at(&head, 8) as u64, u32_at(&head, 12) as usize);
        let counts = [u32_at(&head, 28), u32_at(&head, 32), u32_at(&head, 36)].map(|n| n as usize);
        let names_off = u64::from_le_bytes(head[40..48].try_into().unwrap());
        let names_size = u32_at(&head, 48) as u64;
        let need = count as u64 * 20 + counts[0] as u64 * 4 + counts[1] as u64 * 2 + counts[2] as u64;
        if 56 + toc > len || need > toc || names_off.checked_add(names_size).is_none_or(|end| end > len) {
            return Err(bad("damaged archive header"));
        }
        head.resize(56 + toc as usize, 0);
        read_at(&mut file, 56, &mut head[56..])?;
        let mut names = vec![0u8; names_size as usize];
        read_at(&mut file, names_off, &mut names)?;

        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let at = names.get(i * 4..i * 4 + 4).ok_or_else(|| bad("damaged name table"))?;
            let rest = names.get(u32_at(at, 0) as usize..).ok_or_else(|| bad("damaged name table"))?;
            let path = rest.split(|&c| c == 0).nth(1).ok_or_else(|| bad("damaged name table"))?;
            paths.push(String::from_utf8_lossy(path).into_owned());
        }

        let mut p = 56 + count * 20;
        let mut tables: [Vec<u32>; 3] = Default::default();
        for (k, width) in [4usize, 2, 1].into_iter().enumerate() {
            tables[k] = head[p..p + counts[k] * width]
                .chunks_exact(width)
                .map(|c| c.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32))
                .collect();
            p += counts[k] * width;
        }
        Ok(Pak { file, len, head, names, paths, tables })
    }

    pub fn count(&self) -> usize {
        self.paths.len()
    }

    pub fn find(&self, path: &str) -> io::Result<usize> {
        let mut hits = self.paths.iter().enumerate().filter(|(_, p)| *p == path);
        match (hits.next(), hits.next()) {
            (Some((i, _)), None) => Ok(i),
            _ => Err(bad(format!("entry not found exactly once: {path}"))),
        }
    }

    pub fn desc_at(&self, i: usize) -> usize {
        56 + self.count() * 4 + i * 16
    }

    pub fn desc(&self, i: usize) -> Desc {
        self.head[self.desc_at(i)..][..16].try_into().unwrap()
    }

    /// The bytes a descriptor points at (the entry's current one, or an older one kept in a backup).
    pub fn extract(&mut self, d: Desc) -> io::Result<Vec<u8>> {
        let (lo, ordinal, size, comp) = (u32_at(&d, 0), u32_at(&d, 4), u32_at(&d, 8) as usize, u32_at(&d, 12));
        let off = lo as u64 | ((ordinal & 0xff) as u64) << 32;
        if size as u64 > 1 << 30 {
            return Err(bad("entry too large"));
        }
        if comp == STORED {
            if off + size as u64 > self.len {
                return Err(bad("entry runs past the end of the file"));
            }
            let mut out = vec![0; size];
            read_at(&mut self.file, off, &mut out)?;
            return Ok(out);
        }
        let sector = u32_at(&self.head, 16) as u64;
        let (table, shift) = if size as u64 <= 127 * sector {
            (2, 7)
        } else if size as u64 <= 32767 * sector {
            (1, 15)
        } else {
            (0, 31)
        };
        let mut out = Vec::with_capacity(size);
        for i in 0..size.div_ceil(CHUNK) {
            let t = *self.tables[table]
                .get((comp & 0x0fff_ffff) as usize + i)
                .ok_or_else(|| bad("chunk table index out of range"))?;
            let mut p = off + (t & ((1u32 << shift) - 1)) as u64 * sector;
            let n = CHUNK.min(size - i * CHUNK);
            let start = out.len();
            if t >> shift == 0 {
                out.resize(start + n, 0);
                read_at(&mut self.file, p, &mut out[start..])?;
                continue;
            }
            let mut l = [0; 4];
            read_at(&mut self.file, p, &mut l)?;
            let length = u32::from_le_bytes(l) as usize;
            if length > 4 * CHUNK {
                return Err(bad("bad chunk length"));
            }
            p += 4;
            match comp >> 28 {
                1 => {
                    let mut src = vec![0; length];
                    read_at(&mut self.file, p, &mut src)?;
                    flate2::read::DeflateDecoder::new(&src[..]).take(n as u64).read_to_end(&mut out)?;
                }
                2 => {
                    // 5 bytes of LZMA properties, then `length` bytes of raw stream
                    let mut src = vec![0; 5 + length];
                    read_at(&mut self.file, p, &mut src)?;
                    let opts = lzma_rs::decompress::Options {
                        unpacked_size: lzma_rs::decompress::UnpackedSize::UseProvided(Some(n as u64)),
                        ..Default::default()
                    };
                    lzma_rs::lzma_decompress_with_options(&mut &src[..], &mut out, &opts)
                        .map_err(|e| bad(format!("LZMA: {e:?}")))?;
                }
                k => return Err(bad(format!("unknown compression kind {k}"))),
            }
            if out.len() < start + n {
                return Err(bad("short chunk"));
            }
            out.truncate(start + n);
        }
        Ok(out)
    }
}

pub fn read_at(f: &mut File, off: u64, buf: &mut [u8]) -> io::Result<()> {
    f.seek(SeekFrom::Start(off))?;
    f.read_exact(buf)
}

pub enum Write_ {
    /// point the entry back at bytes that are still in the file
    Repoint(Desc),
    /// append these bytes (stored) and point the entry at them
    Append(Vec<u8>),
}

/// What an entry write will do to a pak, computed before anything is written.
pub struct Edit {
    pub head: Vec<u8>,
    /// bytes to append at the old end of file
    pub tail: Vec<u8>,
}

pub fn plan(pak: &Pak, todo: &[(usize, Write_)]) -> Edit {
    let sector = u32_at(&pak.head, 16).max(1) as u64;
    let mut head = pak.head.clone();
    let mut tail = Vec::new();
    let pad = |tail: &mut Vec<u8>| {
        let pos = pak.len + tail.len() as u64;
        tail.resize(tail.len() + (pos.next_multiple_of(sector) - pos) as usize, 0);
        pak.len + tail.len() as u64
    };
    for (i, w) in todo {
        let at = pak.desc_at(*i);
        match w {
            Write_::Repoint(d) => head[at..at + 16].copy_from_slice(d),
            Write_::Append(data) => {
                let pos = pad(&mut tail);
                let ordinal = (u32_at(&pak.head, at + 4) & 0xffff_ff00) | (pos >> 32) as u32;
                for (k, v) in [pos as u32, ordinal, data.len() as u32, STORED].into_iter().enumerate() {
                    head[at + k * 4..at + k * 4 + 4].copy_from_slice(&v.to_le_bytes());
                }
                tail.extend_from_slice(data);
            }
        }
    }
    if !tail.is_empty() {
        let pos = pad(&mut tail);
        head[40..48].copy_from_slice(&pos.to_le_bytes());
        tail.extend_from_slice(&pak.names);
    }
    Edit { head, tail }
}

/// Data first, then the header and table in one write: until that last write the pak reads as before.
pub fn commit(f: &mut File, old_len: u64, edit: &Edit) -> io::Result<()> {
    f.seek(SeekFrom::Start(old_len))?;
    f.write_all(&edit.tail)?;
    f.sync_all()?;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&edit.head)?;
    f.sync_all()
}

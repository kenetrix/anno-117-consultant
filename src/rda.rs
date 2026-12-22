//! Reads RDA archives (V2.2), the container format of Anno game data and savegames. Read-only.
use std::{collections::HashMap, fs::File, io::Read, ops::Deref, path::Path};

const COMPRESSED: u32 = 1;
const ENCRYPTED: u32 = 2;
const RESIDENT: u32 = 4;
const DELETED: u32 = 8;

pub type Res<T> = Result<T, String>;

enum Source {
    Memory(Vec<u8>),
    File(memmap2::Mmap),
}

impl Deref for Source {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Source::Memory(v) => v,
            Source::File(m) => m,
        }
    }
}

struct Entry {
    offset: u64,
    packed: u64,
    flags: u32,
    resident: Option<Vec<u8>>,
}

pub struct Archive {
    buf: Source,
    entries: HashMap<String, Entry>,
}

/// Slice with bounds check.
pub fn cut(buf: &[u8], at: u64, len: u64) -> Res<&[u8]> {
    let end = at.checked_add(len).filter(|&e| e <= buf.len() as u64).ok_or("Datei ist unvollständig")?;
    Ok(&buf[at as usize..end as usize])
}

pub fn u32_at(buf: &[u8], at: u64) -> Res<u32> {
    Ok(u32::from_le_bytes(cut(buf, at, 4)?.try_into().unwrap()))
}

fn u64_at(buf: &[u8], at: u64) -> Res<u64> {
    Ok(u64::from_le_bytes(cut(buf, at, 8)?.try_into().unwrap()))
}

pub fn inflate(data: &[u8]) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).map_err(|e| format!("Entpacken: {e}"))?;
    Ok(out)
}

fn decrypt(data: &[u8]) -> Vec<u8> {
    let (mut out, mut x) = (data.to_vec(), 0x71C7_1C71u32);
    for w in out.chunks_exact_mut(2) {
        x = x.wrapping_mul(0x343FD).wrapping_add(0x269EC3);
        let v = u16::from_le_bytes([w[0], w[1]]) ^ ((x >> 16) & 0x7FFF) as u16;
        w.copy_from_slice(&v.to_le_bytes());
    }
    out
}

fn unpack(data: &[u8], flags: u32) -> Res<Vec<u8>> {
    let data = if flags & ENCRYPTED != 0 { decrypt(data) } else { data.to_vec() };
    if flags & COMPRESSED != 0 { inflate(&data) } else { Ok(data) }
}

impl Archive {
    pub fn open(path: &Path) -> Res<Self> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        // SAFETY: the game's archives are only read; the game replaces them only during updates.
        Self::new(Source::File(unsafe { memmap2::Mmap::map(&file) }.map_err(|e| e.to_string())?))
    }

    pub fn from_bytes(data: Vec<u8>) -> Res<Self> {
        Self::new(Source::Memory(data))
    }

    fn new(buf: Source) -> Res<Self> {
        if !buf.starts_with(b"Resource File V2.2") {
            return Err("Kein RDA-V2.2-Archiv".into());
        }
        let mut entries = HashMap::new();
        let mut pos = u64_at(&buf, 784)?;
        while pos != 0 && pos < buf.len() as u64 {
            let (flags, count) = (u32_at(&buf, pos)?, u32_at(&buf, pos + 4)?);
            if flags & DELETED == 0 && count > 0 {
                block(&buf, &mut entries, pos, flags, count as usize, u64_at(&buf, pos + 8)?)?;
            }
            pos = u64_at(&buf, pos + 24)?;
        }
        Ok(Archive { buf, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.entries.keys()
    }

    pub fn read(&self, name: &str) -> Res<Vec<u8>> {
        let e = self.entries.get(name).ok_or_else(|| format!("„{name}“ fehlt im Archiv"))?;
        match &e.resident {
            Some(r) => Ok(r.clone()),
            None => unpack(cut(&self.buf, e.offset, e.packed)?, e.flags),
        }
    }
}

fn block(buf: &[u8], entries: &mut HashMap<String, Entry>, pos: u64, flags: u32, count: usize, dsize: u64) -> Res<()> {
    let bad = "Verzeichnis des Archivs ist beschädigt";
    let (mut end, mut blob) = (pos, None);
    if flags & RESIDENT != 0 {
        end = pos.checked_sub(16).ok_or(bad)?;
        let packed = u64_at(buf, end)?;
        let start = end.checked_sub(dsize).and_then(|x| x.checked_sub(packed)).ok_or(bad)?;
        blob = Some((start, unpack(cut(buf, start, packed)?, flags)?));
    }
    let dir = unpack(cut(buf, end.checked_sub(dsize).ok_or(bad)?, dsize)?, flags)?;
    let rec = dir.len() / count;
    if rec < 544 {
        return Err(bad.into());
    }
    for r in dir.chunks_exact(rec).take(count) {
        let wide: Vec<u16> = r[..520].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        let (offset, packed, size) = (u64_at(r, 520)?, u64_at(r, 528)?, u64_at(r, 536)?);
        let resident = match &blob {
            Some((start, b)) => {
                let inside = offset.checked_add(size).is_some_and(|x| x <= b.len() as u64);
                Some(cut(b, if inside { offset } else { offset.checked_sub(*start).ok_or(bad)? }, size)?.to_vec())
            }
            None => None,
        };
        entries.insert(String::from_utf16_lossy(&wide), Entry { offset, packed, flags, resident });
    }
    Ok(())
}

//! Converts the icons from the installed game files to PNG.
use crate::rda::{Archive, u32_at};
use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};
use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const SIZE: u32 = 64;
/// BC7, the only image format of the icons (DXGI 98 and 99).
const BC7: [u32; 2] = [98, 99];

/// Archives and the (archive, name) of each icon in them.
type Index = (Vec<Archive>, HashMap<String, (usize, String)>);

pub struct Icons {
    game: PathBuf,
    cache: PathBuf,
    index: OnceLock<Index>,
    busy: Mutex<()>,
}

/// Path without the resolution folder: data/ui/4k/icon_content/x -> icon_content/x
fn key(path: &str) -> &str {
    path.strip_prefix("data/ui/").and_then(|p| p.split_once('/')).map_or(path, |p| p.1)
}

fn build(game: &Path) -> Index {
    let dir = game.join("maindata");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| {
        let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        n.starts_with("zz_patchfiles_") && n.ends_with(".rda")
    }).collect();
    files.sort();
    files.insert(0, dir.join("ui.rda"));
    let (mut archives, mut index) = (Vec::new(), HashMap::new());
    for a in files.iter().filter_map(|f| Archive::open(f).ok()) {
        let icons: Vec<String> = a.names().filter(|n| n.contains("/icon_content/") && n.ends_with("_0.dds")).cloned().collect();
        if !icons.is_empty() {
            index.extend(icons.into_iter().map(|n| (key(&n).to_string(), (archives.len(), n))));
            archives.push(a);
        }
    }
    (archives, index)
}

fn decode(dds: &[u8]) -> Option<RgbaImage> {
    let (h, w) = (u32_at(dds, 12).ok()?, u32_at(dds, 16).ok()?);
    if !dds.starts_with(b"DDS ") || &dds.get(84..88)? != b"DX10" || !BC7.contains(&u32_at(dds, 128).ok()?) || !(1..=8192).contains(&w) || !(1..=8192).contains(&h) {
        return None;
    }
    let (across, down) = (w.div_ceil(4), h.div_ceil(4));
    let data = dds.get(148..)?;
    if data.len() < (across * down * 16) as usize {
        return None;
    }
    let mut img = RgbaImage::new(across * 4, down * 4);
    let pitch = across as usize * 16;
    for (i, b) in data.chunks_exact(16).take((across * down) as usize).enumerate() {
        let at = i / across as usize * 4 * pitch + i % across as usize * 16;
        bcdec_rs::bc7(b, &mut (*img)[at..], pitch);
    }
    Some(DynamicImage::from(img).crop_imm(0, 0, w, h).into_rgba8())
}

impl Icons {
    pub fn new(game: PathBuf, cache: PathBuf) -> Self {
        Icons { game, cache, index: OnceLock::new(), busy: Mutex::new(()) }
    }

    /// PNG for a GUID; path is the icon path from the game data.
    pub fn get(&self, guid: i64, path: Option<&str>) -> Option<Vec<u8>> {
        let file = self.cache.join(format!("{guid}.png"));
        if let Ok(b) = fs::read(&file) {
            return Some(b);
        }
        let name = format!("{}_0.dds", key(path?).rsplit_once('.')?.0);
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let (archives, index) = self.index.get_or_init(|| build(&self.game));
        let (a, n) = index.get(&name)?;
        let mut img = DynamicImage::from(decode(&archives[*a].read(n).ok()?)?);
        if img.width() > SIZE || img.height() > SIZE {
            img = img.resize(SIZE, SIZE, FilterType::CatmullRom);
        }
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).ok()?;
        let _ = fs::create_dir_all(&self.cache);
        let _ = fs::write(&file, out.get_ref());
        Some(out.into_inner())
    }
}

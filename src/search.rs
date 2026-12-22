//! Finds Anno 117 and its savegames: immediately in the usual places, otherwise by searching all fixed drives.
use crate::{rda::Res, savegame::seconds, text::order};
use std::{
    env, fs,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives},
    System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW},
};

const SKIP: [&str; 13] = ["windows", "$recycle.bin", "system volume information", "appdata", "node_modules", "recovery", "perflogs", "windows.old", "msocache",
    "$windows.~bt", "$windows.~ws", "windowsapps", "winsxs"];
const STORES: [&str; 9] = ["Ubisoft", r"Ubisoft\Ubisoft Game Launcher\games", r"Ubisoft Game Launcher\games", "Ubisoft Games", "Steam", "SteamLibrary", "Epic Games", "Games", "Spiele"];
const DEPTH: usize = 7;
const LIMIT: Duration = Duration::from_secs(180);
const REPARSE_POINT: u32 = 0x400;

fn low_name(d: &Path) -> String {
    d.file_name().map_or(String::new(), |n| n.to_string_lossy().to_lowercase())
}

pub fn has_data(d: &Path) -> bool {
    d.join("maindata").join("config.rda").is_file()
}

pub fn is_game(d: &Path) -> bool {
    !d.to_string_lossy().to_lowercase().contains("demo") && has_data(d) && (low_name(d).contains("anno 117") || d.join(r"Bin\Win64\Anno117.exe").is_file())
}

pub fn folders(d: &Path) -> Vec<PathBuf> {
    fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) || e.path().is_dir()).map(|e| e.path()).collect()
}

/// Subfolders named like the game.
pub fn named(d: &Path) -> Vec<PathBuf> {
    folders(d).into_iter().filter(|p| low_name(p).starts_with("anno 117")).collect()
}

/// All savegames in an "Anno 117 - Pax Romana" folder.
pub fn saves(d: &Path) -> Vec<PathBuf> {
    let games = folders(&d.join("accounts")).into_iter().flat_map(|a| folders(&a));
    games.flat_map(|g| fs::read_dir(g).into_iter().flatten().flatten().map(|e| e.path())).filter(|p| is_save(p)).collect()
}

pub fn is_save(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("a8s"))
}

/// Time of the newest savegame, 0 without savegames.
pub fn newest(d: &Path) -> f64 {
    saves(d).iter().filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok()).map(seconds).fold(0.0, f64::max)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Fixed drives. Network, CD and removable drives are left out, they can hold up the search.
fn drives() -> Vec<PathBuf> {
    // SAFETY: only queries with valid, null-terminated strings
    let mask = unsafe { GetLogicalDrives() };
    let all = (0..26u8).filter(|i| mask >> i & 1 == 1).map(|i| format!("{}:\\", (b'A' + i) as char));
    all.filter(|d| unsafe { GetDriveTypeW(wide(d).as_ptr()) } == 3).map(PathBuf::from).collect()
}

fn value(root: HKEY, key: &str, name: &str) -> String {
    let (mut buf, key, name) = (vec![0u16; 2048], wide(key), wide(name));
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: strings are null-terminated, size is the size of the buffer in bytes. Windows expands variables such as %USERPROFILE%
    let code = unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut size) };
    if code != 0 {
        return String::new();
    }
    buf.truncate(size as usize / 2);
    String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string()
}

fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let (mut out, mut h) = (Vec::new(), null_mut());
    // SAFETY: h is only used after it was opened successfully and is closed afterwards
    unsafe {
        if RegOpenKeyExW(root, wide(key).as_ptr(), 0, KEY_READ, &mut h) != 0 {
            return out;
        }
        let mut buf = [0u16; 256];
        for i in 0.. {
            let mut n = buf.len() as u32;
            if RegEnumKeyExW(h, i, buf.as_mut_ptr(), &mut n, null_mut(), null_mut(), null_mut(), null_mut()) != 0 {
                break;
            }
            out.push(format!("{key}\\{}", String::from_utf16_lossy(&buf[..n as usize])));
        }
        RegCloseKey(h);
    }
    out
}

/// Uniform spelling: backslashes, no duplicates, ".." resolved.
pub fn clean(p: &Path) -> PathBuf {
    use std::path::Component::*;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            RootDir => out.push("\\"),
            c => out.push(c),
        }
    }
    out
}

pub fn unique(paths: impl IntoIterator<Item = PathBuf>, good: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let (mut seen, mut out) = (Vec::new(), Vec::new());
    for p in paths.into_iter().map(|p| clean(&p)).filter(|p| !p.as_os_str().is_empty()) {
        let low = p.to_string_lossy().to_lowercase();
        if !seen.contains(&low) && good(&p) {
            seen.push(low);
            out.push(p);
        }
    }
    out
}

fn variable(name: &str) -> PathBuf {
    env::var_os(name).map(PathBuf::from).unwrap_or_default()
}

/// Installations according to Ubisoft Connect, Steam and Epic as well as in the usual folders of all drives.
pub fn known_games() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = [r"SOFTWARE\WOW6432Node\Ubisoft\Launcher\Installs", r"SOFTWARE\Ubisoft\Launcher\Installs"].iter()
        .flat_map(|b| subkeys(HKEY_LOCAL_MACHINE, b)).map(|k| value(HKEY_LOCAL_MACHINE, &k, "InstallDir").into()).collect();
    let steam = [value(HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"), value(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath")];
    let mut libs: Vec<PathBuf> = steam.into_iter().filter(|s| !s.is_empty()).map(PathBuf::from).collect();
    for s in libs.clone() {
        let list = fs::read(s.join(r"steamapps\libraryfolders.vdf")).unwrap_or_default();
        for line in String::from_utf8_lossy(&list).lines().filter_map(|l| l.trim().strip_prefix("\"path\"")) {
            libs.push(line.trim().trim_matches('"').replace("\\\\", "\\").into());
        }
    }
    let mut parents: Vec<PathBuf> = libs.iter().map(|x| x.join(r"steamapps\common")).collect();
    let data = env::var_os("ProgramData").map_or(PathBuf::from(r"C:\ProgramData"), PathBuf::from);
    for item in fs::read_dir(data.join(r"Epic\EpicGamesLauncher\Data\Manifests")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "item")) {
        let info: Option<serde_json::Value> = fs::read(item).ok().and_then(|b| serde_json::from_slice(&b).ok());
        out.extend(info.and_then(|i| i["InstallLocation"].as_str().map(PathBuf::from)));
    }
    for d in drives() {
        for base in ["", "Program Files", "Program Files (x86)", "Games", "Spiele"].map(|b| d.join(b)) {
            parents.extend(STORES.iter().flat_map(|s| [base.join(s), base.join(s).join(r"steamapps\common")]));
            parents.push(base);
        }
    }
    out.extend(unique(parents, Path::is_dir).iter().flat_map(|p| named(p)));
    unique(out, is_game)
}

/// The documents folder Windows currently uses.
pub fn documents() -> PathBuf {
    let d = value(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders", "Personal");
    if d.is_empty() { variable("USERPROFILE").join("Documents") } else { d.into() }
}

/// Folders with savegames in Documents, OneDrive and moved documents folders; the most recently used first.
pub fn known_docs() -> Vec<PathBuf> {
    let home = variable("USERPROFILE");
    let user = home.file_name().unwrap_or_default().to_os_string();
    let mut bases = vec![home, variable("OneDrive"), variable("OneDriveConsumer"), variable("OneDriveCommercial")];
    for d in drives() {
        bases.extend([d.join(&user), d.join("Users").join(&user), d]);
    }
    let inside = bases.into_iter().filter(|b| !b.as_os_str().is_empty()).flat_map(|b| ["", "Documents", "Dokumente", "Eigene Dateien"].map(|x| b.join(x)));
    by_age(unique([documents()].into_iter().chain(inside), Path::is_dir).iter().flat_map(|p| named(p)).collect())
}

pub fn by_age(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut l: Vec<(f64, PathBuf)> = unique(dirs, |_| true).into_iter().map(|d| (newest(&d), d)).filter(|x| x.0 > 0.0).collect();
    l.sort_by(|a, b| order(&b.0, &a.0));
    l.into_iter().map(|x| x.1).collect()
}

/// Searches all fixed drives, shallow folders first. Returns (games, savegame folders).
pub fn search(progress: impl Fn(&Path)) -> Res<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut games, mut docs, mut level, start) = (Vec::new(), Vec::new(), drives(), Instant::now());
    'all: for _ in 0..DEPTH {
        let mut below = Vec::new();
        for d in level {
            if start.elapsed() > LIMIT {
                break 'all;
            }
            progress(&d);
            // skip linked folders, otherwise the search runs in circles
            let subs: Vec<PathBuf> = fs::read_dir(&d).into_iter().flatten().flatten()
                .filter(|e| e.metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & REPARSE_POINT == 0)).map(|e| e.path()).collect();
            let has = |n: &str| subs.iter().any(|s| low_name(s) == n);
            if has("maindata") && is_game(&d) {
                games.push(d);
            } else if has("accounts") && low_name(&d).contains("anno 117") {
                docs.push(d);
            } else {
                below.extend(subs.into_iter().filter(|s| !SKIP.contains(&low_name(s).as_str())));
            }
        }
        level = below;
    }
    Ok((unique(games, is_game), by_age(docs)))
}

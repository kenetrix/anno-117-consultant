//! Live connection: reads the statistics pipe that Anno 117 itself opens with the launch parameter /pipe.
//!
//! Protocol based on the developers' example: github.com/UbisoftMainzAnno/anno117_pipe_example
//! Only reads, never writes.
use crate::{
    gamedata::Map,
    savegame::{Good, Key, seconds},
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    mem::{size_of, zeroed},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub const PIPE: &str = r"\\.\pipe\anno117";
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const GAME: [&str; 2] = ["anno117.exe", "anno117_plus.exe"];
/// Seconds the game has after launch to open the pipe.
const START: f64 = 90.0;

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Cargo {
    pub guid: i64,
    pub amount: i64,
    pub load: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Station {
    pub id: i64,
    pub session_id: u8,
    pub island: u8,
    pub area: u8,
    pub session: i64,
    pub owner: i64,
    pub flags: u8,
    pub goods: Vec<Cargo>,
}

impl Station {
    pub fn key(&self) -> Key {
        Key(self.session, self.island as i64, self.area as i64)
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Route {
    pub id: i64,
    pub name: String,
    pub folder: String,
    pub errors: i64,
    pub warnings: i64,
    pub ships: i64,
    pub lost: i64,
    pub stations: Vec<Station>,
}

#[derive(Clone, Default)]
pub struct Area {
    pub name: String,
    pub goods: Map<Good>,
}

#[derive(Clone, Default)]
pub struct Live {
    pub connected: bool,
    pub version: Option<i64>,
    pub error: String,
    pub headline: String,
    /// off, starting or no_pipe (running without /pipe)
    pub game: &'static str,
    pub areas: IndexMap<Key, Area>,
    pub routes: Vec<Route>,
    pub last: f64,
}

impl Live {
    fn reset(&mut self, headline: String) {
        (self.headline, self.last) = (headline, 0.0);
        self.areas.clear();
        self.routes.clear();
    }

    fn handle(&mut self, msg: &[u8]) -> Option<()> {
        let mut r = Reader(msg);
        match r.u8()? {
            0 => self.version = Some(r.i32()?),
            1 => {
                let name = r.text()?;
                self.reset(name);
            }
            2 => self.reset(String::new()),
            3 => {
                let (key, area) = r.area()?;
                self.areas.insert(key, area);
                self.last = seconds(SystemTime::now());
            }
            4 => self.routes = r.routes()?,
            _ => {} // 5 = offers of the traders: not needed here
        }
        Some(())
    }
}

/// Seconds since Anno 117 was started; None if it is not running.
fn game_age() -> Option<f64> {
    let mut oldest: Option<f64> = None;
    // SAFETY: calls as documented for the Windows API; all pointers point to live local values.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: PROCESSENTRY32W = zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut e);
        while more != 0 {
            let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            if GAME.contains(&String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase().as_str()) {
                let mut age = START;
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                if !h.is_null() {
                    let mut t: [FILETIME; 4] = zeroed();
                    let [a, b, c, d] = &mut t;
                    if GetProcessTimes(h, a, b, c, d) != 0 {
                        let ticks = (t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64;
                        age = seconds(SystemTime::now()) - (ticks as f64 / 1e7 - 11_644_473_600.0);
                    }
                    CloseHandle(h);
                }
                oldest = Some(oldest.map_or(age, |o| o.max(age)));
            }
            more = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    oldest
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, b) = self.0.split_first_chunk::<N>()?;
        self.0 = b;
        Some(*a)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn i32(&mut self) -> Option<i64> {
        self.take().map(|b| i32::from_le_bytes(b) as i64)
    }

    fn f32(&mut self) -> Option<f64> {
        self.take().map(|b| f32::from_le_bytes(b) as f64)
    }

    fn text(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(String::from_utf8_lossy(a).into_owned())
    }

    fn counts(&mut self) -> Option<Map<i64>> {
        let mut out = Map::new();
        for _ in 0..self.i32()? {
            // read separately: `+=` evaluates the right-hand side first
            let (id, n) = (self.i32()?, self.i32()?);
            *out.entry(id).or_insert(0) += n;
        }
        Some(out)
    }

    fn area(&mut self) -> Option<(Key, Area)> {
        let (_, island, area, session) = (self.u8()?, self.u8()?, self.u8()?, self.i32()?);
        let mut a = Area { name: self.text()?, goods: Map::new() };
        self.take::<8>()?; // game time
        for _ in 0..self.i32()? {
            let (g, output, con) = (self.i32()?, self.f32()?, self.f32()?);
            self.f32()?; // difference
            let (pgen, pcon, n, maint) = (self.f32()?, self.f32()?, self.i32()?, self.i32()? as f64);
            self.take::<12>()?; // income, profit, unknown
            let prod = self.f32()?;
            self.counts()?; // workforce
            a.goods.insert(g, Good { output, con, pgen, pcon, n, prod, bld: self.counts()?, maint, feast: None });
        }
        Some((Key(session, island as i64, area as i64), a))
    }

    fn routes(&mut self) -> Option<Vec<Route>> {
        let mut out = Vec::new();
        for _ in 0..self.i32()? {
            let mut t = Route { id: self.i32()?, name: self.text()?, folder: self.text()?, errors: self.i32()?, warnings: self.i32()?, ships: self.i32()?, lost: self.i32()?, stations: vec![] };
            for _ in 0..self.i32()? {
                let mut s = Station { id: self.i32()?, session_id: self.u8()?, island: self.u8()?, area: self.u8()?, session: self.i32()?, owner: self.i32()?, flags: self.u8()?, goods: vec![] };
                for _ in 0..self.i32()? {
                    s.goods.push(Cargo { guid: self.i32()?, amount: self.i32()?, load: self.u8()? & 1 != 0 });
                }
                t.stations.push(s);
            }
            out.push(t);
        }
        Some(out)
    }
}

/// Holds the latest live state; reconnects by itself.
#[derive(Default)]
pub struct PipeClient {
    now: Mutex<Live>,
}

impl PipeClient {
    pub fn snapshot(&self) -> Live {
        self.now.lock().unwrap().clone()
    }

    pub fn start(self: &Arc<Self>, name: String) {
        let me = self.clone();
        thread::spawn(move || {
            loop {
                let error = me.listen(&name);
                let age = game_age();
                let mut now = me.now.lock().unwrap();
                if now.connected {
                    now.reset(String::new());
                }
                (now.connected, now.error) = (false, error);
                now.game = match age {
                    None => "off",
                    Some(a) if a < START => "starting",
                    _ => "no_pipe",
                };
                drop(now);
                thread::sleep(Duration::from_secs(2));
            }
        });
    }

    /// Reads until the connection ends and returns the reason.
    fn listen(&self, name: &str) -> String {
        let mut pipe = match File::open(name) {
            Ok(p) => p,
            Err(e) if e.kind() == ErrorKind::NotFound => return String::new(), // the game is not running or was started without /pipe
            // pipe exists but is busy: after a reader ends, the game only releases it after about a minute
            Err(e) if e.raw_os_error() == Some(231) => return "busy".into(),
            Err(e) => return e.to_string(),
        };
        {
            let mut now = self.now.lock().unwrap();
            (now.connected, now.error) = (true, String::new());
            now.reset(String::new());
        }
        let (mut head, mut msg) = ([0; 4], Vec::new());
        loop {
            let read = pipe.read_exact(&mut head).and_then(|_| {
                let n = i32::from_le_bytes(head);
                let size = usize::try_from(n).ok().filter(|n| (1..=MAX_MESSAGE).contains(n)).ok_or(ErrorKind::InvalidData)?;
                msg.resize(size, 0);
                pipe.read_exact(&mut msg)
            });
            match read {
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => return "Verbindung beendet".into(),
                Err(e) if e.kind() == ErrorKind::InvalidData => return "Unerwartete Daten: Nachrichtenlänge".into(),
                Err(e) => return e.to_string(),
                Ok(()) => {}
            }
            if self.now.lock().unwrap().handle(&msg).is_none() {
                return "Unerwartete Daten: Nachricht ist unvollständig".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_id_then_number() {
        let bytes: Vec<u8> = [2i32, 700, 3, 701, 5].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(Reader(&bytes).counts(), Some(Map::from([(700, 3), (701, 5)])));
    }
}

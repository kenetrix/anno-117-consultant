//! Plays the role of the game: sends values from a savegame using the pipe protocol. For testing only.
//!
//! cargo run --features mock --example fake_game -- <game_data.json> <savegame.a8s> [seconds]
//! cargo run --features mock -- --pipe \\.\pipe\anno117_test
//!
//! `mock` replaces the names of islands and players with invented ones. Use it for both or for neither.
use anno_consultant::{
    engine::Engine,
    gamedata::Data,
    savegame::{self, Key, View},
};
use std::{env, fs, io::Write, path::Path, sync::Arc, thread, time::{Duration, Instant}};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, out: u32, input: u32, wait: u32, security: *const u8) -> *mut std::ffi::c_void;
    fn ConnectNamedPipe(pipe: *mut std::ffi::c_void, overlapped: *mut u8) -> i32;
}

#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn new(kind: u8) -> Self {
        Message(vec![kind])
    }
    fn byte(mut self, b: i64) -> Self {
        self.0.push(b as u8);
        self
    }
    fn int(mut self, v: i64) -> Self {
        self.0.extend((v as i32).to_le_bytes());
        self
    }
    fn float(mut self, v: f64) -> Self {
        self.0.extend((v as f32).to_le_bytes());
        self
    }
    fn text(mut self, t: &str) -> Self {
        self.0.push(t.len() as u8);
        self.0.extend(t.as_bytes());
        self
    }
    fn station(self, i: i64, k: Key, load: i64) -> Self {
        self.int(i).byte(1).byte(k.1).byte(k.2).int(k.0).int(41).byte(0).int(1).int(2119).int(50).byte(load)
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let gd: Arc<Data> = Arc::new(serde_json::from_slice(&fs::read(&args[1]).unwrap()).unwrap());
    let save = Arc::new(savegame::read(Path::new(&args[2]), &gd).unwrap());
    let player = save.owner.unwrap_or(41);
    let (view, en) = (View { save, player, how: "live" }, Engine::new(gd, None));
    let name: Vec<u16> = "\\\\.\\pipe\\anno117_test\0".encode_utf16().collect();
    // SAFETY: valid, null-terminated name; outbound, message mode
    let mut pipe = unsafe {
        let h = CreateNamedPipeW(name.as_ptr(), 2, 4, 1, 1 << 20, 1 << 20, 0, std::ptr::null());
        ConnectNamedPipe(h, std::ptr::null_mut());
        <fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(h)
    };
    let mut send = |m: Message| pipe.write_all(&[&(m.0.len() as i32).to_le_bytes()[..], &m.0].concat()).unwrap();
    send(Message::new(0).int(3));
    send(Message::new(1).text("Mock game"));
    let islands = &view.me().islands;
    let ends: Vec<Key> = islands.keys().copied().filter(|k| k.0 == 3245).take(2).collect();
    let end = Instant::now() + Duration::from_secs(args.get(3).map_or(60, |s| s.parse().unwrap()));
    while Instant::now() < end {
        for (k, i) in islands {
            let mut m = Message::new(3).byte(1).byte(k.1).byte(k.2).int(k.0).text(&en.save_name(&i.label));
            m.0.extend(1000i64.to_le_bytes());
            m = m.int(i.goods.len() as i64);
            for (g, e) in &i.goods {
                m = m.int(*g).float(e.output).float(e.con).float(e.output - e.con).float(e.pgen).float(e.pcon).int(e.n).int(e.maint as i64).float(0.0).int(0).float(0.0).float(e.prod);
                m = e.bld.iter().fold(m.int(0).int(e.bld.len() as i64), |m, (b, n)| m.int(*b).int(*n));
            }
            send(m);
        }
        if let [a, b] = ends[..] {
            send(Message::new(4).int(1).int(7).text("Supply route").text("").int(0).int(1).int(2).int(0).int(2).station(0, a, 1).station(1, b, 0));
        }
        send(Message::new(5).int(1).int(5).int(0));
        thread::sleep(Duration::from_secs(1));
    }
}

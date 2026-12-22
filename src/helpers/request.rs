//! Answers requests of the user interface in the terminal, for developing and testing without a window.
//!
//! cargo run --example request -- <cache folder> /api/state "/api/plan?goods=2119:2"
use anno_consultant::app::App;
use std::{env, thread, time::Duration};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let app = App::open(args[0].clone().into(), r"\\.\pipe\anno117_test".into());
    thread::sleep(Duration::from_secs(8)); // until the savegame has been read
    for a in &args[1..] {
        let r = app.handle(false, a, "");
        println!("{} {}", r.code, String::from_utf8_lossy(&r.body));
    }
}

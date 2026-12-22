//! Consultant for Anno 117: reads live values and savegames and answers the requests of the user interface.
pub mod app;
pub mod picker;
pub mod engine;
pub mod filedb;
pub mod gamedata;
pub mod gods;
pub mod origin;
pub mod icons;
#[cfg(feature = "mock")]
#[path = "helpers/mock.rs"]
mod mock;
pub mod model;
pub mod pipe;
pub mod rda;
pub mod calc;
pub mod routes;
pub mod savegame;
pub mod search;
pub mod text;
pub mod advice;
pub mod watcher;

use std::{fs::File, io::Write, path::Path, sync::Mutex};

static LOG: Mutex<Option<File>> = Mutex::new(None);

/// Writes messages to this file from now on; it starts over with each launch.
pub fn log_to(path: &Path) {
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = File::create(path).ok();
}

pub fn log(line: &str) {
    match LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(f) => drop(writeln!(f, "{line}")),
        None => eprintln!("{line}"),
    }
}

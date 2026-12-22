//! Loads each new savegame of the game that is currently running (without a live connection: the newest one).
use crate::{
    engine::Engine,
    gamedata::Data,
    log,
    pipe::PipeClient,
    rda::Res,
    savegame::{self, Save, View, seconds},
    search,
    text::{first_max, order},
};
use indexmap::IndexMap;
use std::{
    collections::HashMap,
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

/// Single player and host; other players have different numbers.
const PLAYER: i64 = 41;

/// (modification time, size, file)
type Sig = (f64, u64, PathBuf);

#[derive(Default)]
struct State {
    data: Option<View>,
    error: String,
    /// Game -> own participant number, for times without a live connection.
    me: IndexMap<String, i64>,
}

pub struct SaveWatcher {
    docs: PathBuf,
    gd: Arc<Data>,
    fixed: Option<PathBuf>,
    pipe: Arc<PipeClient>,
    engine: Arc<Engine>,
    memory: PathBuf,
    state: Mutex<State>,
    ended: AtomicBool,
}

/// Folder -> savegame; only the newest per game.
type Cache = HashMap<PathBuf, (Sig, Option<Arc<Save>>)>;

fn signature(p: PathBuf) -> std::io::Result<Sig> {
    let m = fs::metadata(&p)?;
    Ok((seconds(m.modified()?), m.len(), p))
}

/// Runs something and turns a panic into a message.
pub fn guarded<T>(f: impl FnOnce() -> Res<T>) -> Res<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("unerwartete Daten".into()))
}

/// Folder name = name of the game; for equal names the game appends _1, _2 ...
fn belongs(folder: &str, name: &str) -> bool {
    let (folder, name) = (folder.to_lowercase(), name.to_lowercase());
    folder.strip_prefix(&name).is_some_and(|r| r.is_empty() || r.strip_prefix('_').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
}

impl SaveWatcher {
    pub fn start(docs: PathBuf, gd: Arc<Data>, fixed: Option<PathBuf>, pipe: Arc<PipeClient>, engine: Arc<Engine>, memory: PathBuf) -> Arc<Self> {
        let me = fs::read(&memory).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let w = Arc::new(SaveWatcher { docs, gd, fixed, pipe, engine, memory, state: Mutex::new(State { me, ..Default::default() }), ended: false.into() });
        let me = w.clone();
        thread::spawn(move || {
            let mut cache = Cache::new();
            while !me.ended.load(Ordering::Relaxed) {
                let mut wait = 2;
                if let Err(e) = guarded(|| me.poll(&mut cache)) {
                    me.state.lock().unwrap().error = format!("Spielstand nicht lesbar: {e}");
                    log(&format!("Spielstand nicht lesbar: {e}"));
                    wait = 12;
                }
                thread::sleep(Duration::from_secs(wait));
            }
        });
        w
    }

    pub fn stop(&self) {
        self.ended.store(true, Ordering::Relaxed);
    }

    pub fn now(&self) -> (Option<View>, String) {
        let s = self.state.lock().unwrap();
        (s.data.clone(), s.error.clone())
    }

    /// Newest completely written savegame per game, newest game first.
    fn profiles(&self) -> Vec<Sig> {
        let (now, mut best) = (seconds(SystemTime::now()), HashMap::<PathBuf, Sig>::new());
        // whatever cannot be read is just being replaced
        for s in search::saves(&self.docs).into_iter().filter_map(|p| signature(p).ok()).filter(|s| now - s.0 >= 3.0) {
            let dir = s.2.parent().unwrap_or(&s.2).to_path_buf();
            if best.get(&dir).is_none_or(|b| s > *b) {
                best.insert(dir, s);
            }
        }
        let mut l: Vec<Sig> = best.into_values().collect();
        l.sort_by(|a, b| order(b, a));
        l
    }

    fn load(&self, sig: &Sig, cache: &mut Cache, error: &mut String) -> Option<Arc<Save>> {
        let dir = sig.2.parent().unwrap_or(&sig.2).to_path_buf();
        if cache.get(&dir).is_none_or(|c| c.0 != *sig) {
            let save = match guarded(|| savegame::read(&sig.2, &self.gd)) {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    // half-written or very old file: only read again after a change
                    *error = format!("Spielstand „{}“ nicht lesbar: {e}", sig.2.file_name().unwrap_or_default().to_string_lossy());
                    log(error);
                    cache.get(&dir).and_then(|c| c.1.clone())
                }
            };
            cache.insert(dir.clone(), (sig.clone(), save));
        }
        cache[&dir].1.clone()
    }

    /// Savegame from the own point of view if the game does not reveal the participant number.
    fn mine(&self, save: Option<Arc<Save>>) -> Option<View> {
        let save = save?;
        let only = Some(&save.humans).filter(|h| h.len() == 1).map(|h| h[0]);
        let s = self.state.lock().unwrap();
        let ways = [(s.me.get(&chosen(&save)).copied(), "chosen"), (save.owner, "account"), (s.me.get(&save.profile).copied(), "remembered"), (only, "only"), (Some(PLAYER), "guess")];
        let known = ways.into_iter().find_map(|(p, how)| Some((p.filter(|p| save.players.contains_key(p))?, how)));
        let (player, how) = known.or_else(|| Some((*save.players.keys().next()?, "guess")))?;
        drop(s);
        Some(View { save, player, how })
    }

    /// Manually chosen player for the game shown; None: automatic again.
    pub fn pick(&self, player: Option<i64>) -> Res<()> {
        let mut s = self.state.lock().unwrap();
        let save = s.data.as_ref().map(|d| d.save.clone()).filter(|d| player.is_none_or(|p| d.players.contains_key(&p)));
        let save = save.ok_or("Diesen Mitspieler gibt es in der Partie nicht.")?;
        match player {
            Some(p) => s.me.insert(chosen(&save), p),
            None => s.me.shift_remove(&chosen(&save)),
        };
        self.keep(&s.me);
        drop(s);
        // all players have already been read: switch immediately
        let view = self.mine(Some(save));
        self.state.lock().unwrap().data = view;
        Ok(())
    }

    fn remember(&self, view: &View) {
        let mut s = self.state.lock().unwrap();
        if s.me.get(&view.save.profile).copied().unwrap_or(PLAYER) != view.player {
            s.me.insert(view.save.profile.clone(), view.player);
            self.keep(&s.me);
        }
    }

    fn keep(&self, me: &IndexMap<String, i64>) {
        let _ = self.memory.parent().map(fs::create_dir_all);
        if let Err(e) = fs::write(&self.memory, serde_json::to_vec(me).unwrap_or_default()) {
            log(&format!("{}: {e}", self.memory.display()));
        }
    }

    /// (savegame, message if there is none)
    fn choose(&self, cache: &mut Cache, error: &mut String) -> Res<(Option<View>, String)> {
        if let Some(f) = &self.fixed {
            let sig = signature(f.clone()).map_err(|e| e.to_string())?;
            return Ok((self.mine(self.load(&sig, cache, error)), "Spielstand nicht lesbar".into()));
        }
        let (files, live) = (self.profiles(), self.pipe.snapshot());
        if !live.connected {
            return Ok((files.first().and_then(|f| self.mine(self.load(f, cache, error))), "Kein Spielstand gefunden".into()));
        }
        let name = &live.headline;
        if name.is_empty() && live.areas.is_empty() {
            // main menu or loading screen: do not switch
            return Ok((self.now().0, "Warte, bis im Spiel eine Partie geladen ist".into()));
        }
        let own: Vec<&Sig> = files.iter().filter(|f| !name.is_empty() && belongs(&f.2.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy(), name)).collect();
        let none = if name.is_empty() { "Für die laufende Partie gibt es noch keinen Spielstand".into() } else { format!("Für die laufende Partie „{name}“ gibt es noch keinen Spielstand") };
        if live.areas.is_empty() {
            return Ok((own.first().and_then(|f| self.mine(self.load(f, cache, error))), none));
        }
        let own = if own.is_empty() { files.iter().collect() } else { own };
        let mut views = Vec::new();
        for save in own.into_iter().filter_map(|f| self.load(f, cache, error)) {
            views.extend(save.players.keys().map(|&player| View { save: save.clone(), player, how: "live" }));
        }
        let rated = views.into_iter().map(|v| (self.engine.same_game(&live.areas, &v), v));
        match first_max(rated, |x| x.0).filter(|x| x.0 > 0.0) {
            // the newest in case of a tie
            Some((_, best)) => {
                self.remember(&best);
                Ok((Some(best), none))
            }
            None => Ok((None, none)),
        }
    }

    fn poll(&self, cache: &mut Cache) -> Res<()> {
        let mut error = String::new();
        let (mut data, missing) = self.choose(cache, &mut error)?;
        if data.as_ref().is_some_and(|d| d.how != "live") {
            data = self.mine(data.map(|d| d.save)); // the choice may have changed while reading
        }
        if data.is_none() && error.is_empty() {
            error = missing;
        }
        let mut s = self.state.lock().unwrap();
        let mark = |v: &Option<View>| v.as_ref().map(|v| (v.save.path.clone(), v.player));
        if data.is_some() && mark(&data) != mark(&s.data) {
            let v = data.as_ref().unwrap();
            log(&format!("Savegame: {} / {}", v.save.profile, v.save.file));
        }
        (s.data, s.error) = (data, error);
        Ok(())
    }
}

fn chosen(save: &Save) -> String {
    format!("chosen:{}", save.profile)
}

#[cfg(test)]
mod tests {
    #[test]
    fn folders() {
        use super::belongs;
        assert!(belongs("Johann_1", "johann") && belongs("Johann", "Johann"));
        assert!(!belongs("Johanna", "Johann") && !belongs("Johann_", "Johann") && !belongs("Johann_x", "Johann"));
    }
}

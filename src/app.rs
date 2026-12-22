//! Ties game data, savegame and settings together and answers the requests of the page in the window.
use crate::{
    picker,
    engine::{Engine, REGIONS},
    gamedata::{self, Data, Map},
    icons::Icons,
    log,
    pipe::PipeClient,
    rda::Res,
    calc::Order,
    savegame::seconds,
    search,
    watcher::{SaveWatcher, guarded},
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::SystemTime,
};

/// Files of the page: address, type, content.
const FILES: [(&str, &str, &[u8]); 5] = [
    ("/fonts/alegreya-sans-400.woff2", "font/woff2", include_bytes!("../ui/fonts/alegreya-sans-400.woff2")),
    ("/fonts/alegreya-sans-500.woff2", "font/woff2", include_bytes!("../ui/fonts/alegreya-sans-500.woff2")),
    ("/fonts/alegreya-sans-700.woff2", "font/woff2", include_bytes!("../ui/fonts/alegreya-sans-700.woff2")),
    ("/fonts/cinzel.woff2", "font/woff2", include_bytes!("../ui/fonts/cinzel.woff2")),
    ("/icon.png", "image/png", include_bytes!("../ui/icon.png")),
];
const PAGE: &[u8] = include_bytes!("../ui/index.html");

/// The installation folder for a selection; "maindata" itself or the folder above also count.
fn game_dir(path: &Path) -> Res<PathBuf> {
    let near = [Some(path), path.parent()].into_iter().flatten().map(Path::to_path_buf);
    near.chain(search::named(path)).find(|d| search::has_data(d)).map(|d| search::clean(&d))
        .ok_or_else(|| "In diesem Ordner liegt Anno 117 nicht. Gesucht ist der Ordner, der „maindata“ enthält.".into())
}

/// The folder containing "accounts" for a selection, even if a folder above or below was picked.
fn docs_dir(path: &Path) -> Res<PathBuf> {
    // accounts, account and game folder are below it
    [path.join("Anno 117 - Pax Romana")].into_iter().chain(path.ancestors().take(4).map(Path::to_path_buf)).find(|d| d.join("accounts").is_dir()).map(|d| search::clean(&d))
        .ok_or_else(|| "Hier liegen keine Spielstände. Gesucht ist der Ordner „Anno 117 - Pax Romana“, meist in den Dokumenten.".into())
}

fn save_file(path: &Path) -> Res<PathBuf> {
    if search::is_save(path) && path.is_file() { Ok(search::clean(path)) } else { Err("Das ist kein Spielstand von Anno 117 (Endung .a8s).".into()) }
}

/// What can be chosen in the settings.
struct Choice {
    key: &'static str,
    title: &'static str,
    pattern: Option<(&'static str, &'static str)>,
    check: fn(&Path) -> Res<PathBuf>,
}

const CHOICES: [Choice; 3] = [
    Choice { key: "game", title: "Ordner von Anno 117 wählen", pattern: None, check: game_dir },
    Choice { key: "docs", title: "Ordner mit den Spielständen wählen", pattern: None, check: docs_dir },
    Choice { key: "save", title: "Spielstand wählen", pattern: Some(("Spielstände von Anno 117", "a8s")), check: save_file },
];

/// Folders found, best first.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Places {
    games: Vec<PathBuf>,
    docs: Vec<PathBuf>,
}

/// Everything that depends on the chosen game folder.
struct Game {
    dir: PathBuf,
    gd: Arc<Data>,
    engine: Arc<Engine>,
    icons: Icons,
}

#[derive(Default)]
struct Now {
    game: Option<Arc<Game>>,
    saves: Option<Arc<SaveWatcher>>,
    docs: PathBuf,
    own: IndexMap<String, PathBuf>,
    error: String,
    searching: bool,
    /// Where the search currently is and what an earlier one found.
    at: String,
    found: Option<Places>,
}

pub struct App {
    cache: PathBuf,
    pipe: Arc<PipeClient>,
    now: Mutex<Now>,
    /// Held by whoever is applying settings.
    busy: Mutex<()>,
}

/// Error response for the page.
struct Fail(u16, String);

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail(400, e)
    }
}

pub struct Reply {
    pub code: u16,
    pub kind: &'static str,
    pub cache: &'static str,
    pub body: Vec<u8>,
}

type Query = HashMap<String, String>;

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn write(file: &Path, value: &impl serde::Serialize) -> Res<()> {
    let _ = file.parent().map(fs::create_dir_all);
    fs::write(file, serde_json::to_vec_pretty(value).unwrap_or_default()).map_err(|e| format!("{}: {e}", file.display()))
}

fn read<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

impl App {
    /// Reads everything and connects to the game.
    pub fn open(cache: PathBuf, pipe: String) -> Arc<Self> {
        let app = App::new(cache);
        app.start(true);
        app.pipe.start(pipe);
        app
    }

    fn new(cache: PathBuf) -> Arc<Self> {
        let own: IndexMap<String, Value> = read(&cache.join("settings.json")).unwrap_or_default();
        let own = own.into_iter().filter(|(k, _)| CHOICES.iter().any(|c| c.key == k)).filter_map(|(k, v)| Some((k, v.as_str()?.into()))).collect();
        let now = Now { own, found: read(&cache.join("places.json")), ..Default::default() };
        Arc::new(App { cache, pipe: Arc::default(), now: Mutex::new(now), busy: Mutex::new(()) })
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// All places that are currently valid, best first.
    fn places(&self) -> Places {
        let more = self.now().found.clone().unwrap_or_default();
        Places { games: search::unique(search::known_games().into_iter().chain(more.games), search::is_game), docs: search::by_age(search::known_docs().into_iter().chain(more.docs).collect()) }
    }

    /// Searches all drives in the background and uses a hit if something was missing so far.
    fn search(self: &Arc<Self>) {
        if std::mem::replace(&mut self.now().searching, true) {
            return;
        }
        let me = self.clone();
        thread::spawn(move || {
            let run = guarded(|| {
                let (games, docs) = search::search(|d| me.now().at = text(d))?;
                let (any_game, any_docs) = (!games.is_empty(), !docs.is_empty());
                let found = Places { games, docs };
                let kept = write(&me.cache.join("places.json"), &found);
                me.now().found = Some(found);
                let _one = me.busy.lock().unwrap_or_else(|e| e.into_inner());
                let (none, dir) = { let n = me.now(); (n.game.is_none(), n.docs.clone()) };
                if none && any_game || any_docs && search::newest(&dir) == 0.0 {
                    me.start(false);
                }
                kept
            });
            let mut now = me.now();
            if let Err(e) = run {
                log(&e);
                now.error = format!("Die Suche ist abgebrochen: {e}");
            }
            (now.searching, now.at) = (false, String::new());
        });
    }

    /// Reads game data and savegames again using the current settings; searches for whatever is missing.
    fn start(self: &Arc<Self>, search: bool) {
        let (places, own) = (self.places(), self.now().own.clone());
        let chosen = own.get("game");
        let dir = chosen.filter(|d| search::has_data(d)).or(places.games.first());
        let mut error = String::new();
        if chosen.is_some() && dir != chosen {
            error = format!("Der gewählte Spielordner ist nicht mehr da.{}", if dir.is_some() { " Das Tool nutzt den automatisch gefundenen." } else { "" });
        }
        let old = self.now().game.clone();
        if let Some(dir) = dir.filter(|d| old.as_ref().is_none_or(|g| g.dir != **d)) {
            log(&format!("Game: {}", dir.display()));
            match guarded(|| self.read_game(dir)) {
                Ok(g) => self.now().game = Some(Arc::new(g)),
                Err(e) => {
                    error = format!("Die Spieldaten in „{}“ sind nicht lesbar: {e}", dir.display());
                    log(&error);
                }
            }
        }
        let default = search::documents().join("Anno 117 - Pax Romana");
        let docs = own.get("docs").cloned().unwrap_or_else(|| if search::newest(&default) > 0.0 { default.clone() } else { places.docs.first().cloned().unwrap_or(default) });
        let (game, new) = {
            let mut now = self.now();
            (now.error, now.docs) = (error, docs.clone());
            (now.game.clone(), now.found.is_none())
        };
        if let Some(g) = &game {
            let saves = SaveWatcher::start(docs.clone(), g.gd.clone(), own.get("save").cloned(), self.pipe.clone(), g.engine.clone(), self.cache.join("players.json"));
            if let Some(old) = self.now().saves.replace(saves) {
                old.stop();
            }
        }
        if search && (game.is_none() || new && search::newest(&docs) == 0.0) {
            self.search(); // search for missing savegames only once: there may not be any yet
        }
    }

    fn read_game(&self, dir: &Path) -> Res<Game> {
        let gd = Arc::new(gamedata::load(dir, &self.cache.join("game_data.json"))?);
        let engine = Arc::new(Engine::new(gd.clone(), Some(self.cache.join("island_names.json"))));
        Ok(Game { dir: dir.to_path_buf(), gd, engine, icons: Icons::new(dir.to_path_buf(), self.cache.join("icons")) })
    }

    fn settings(&self) -> Value {
        let places = self.places();
        let count = |d: &Path| search::saves(d).iter().filter_map(|p| p.parent()).collect::<HashSet<_>>().len();
        let now = self.now();
        let (docs, games) = (&now.docs, count(&now.docs));
        let own = |k: &str| now.own.contains_key(k);
        let save = now.own.get("save");
        json!({ "version": env!("CARGO_PKG_VERSION"), "error": now.error, "searching": now.searching, "where": now.at, "searched": now.found.is_some(), "now": seconds(SystemTime::now()),
            "game": { "path": now.game.as_ref().map_or(String::new(), |g| text(&g.dir)), "own": own("game"), "ok": now.game.is_some(),
                "found": places.games.iter().map(|p| json!({ "path": text(p) })).collect::<Vec<_>>() },
            "docs": { "path": text(docs), "own": own("docs"), "ok": games > 0, "games": games,
                "found": places.docs.iter().map(|p| json!({ "path": text(p), "games": count(p), "time": search::newest(p) })).collect::<Vec<_>>() },
            "save": { "path": save.map_or(String::new(), |p| text(p)), "own": own("save"), "ok": save.is_some_and(|p| p.is_file()) } })
    }

    /// Applies a suggestion (path) or the choice made in the dialog. false if it was cancelled.
    fn change(self: &Arc<Self>, c: &Choice, automatic: bool, path: &str) -> Res<bool> {
        let mut new = None;
        if !automatic && !path.is_empty() {
            let places = self.places();
            let known = match c.key {
                "game" => places.games,
                "docs" => places.docs,
                _ => vec![],
            };
            new = Some(known.into_iter().find(|p| text(p) == path).ok_or("Diesen Ordner gibt es nicht mehr.")?);
        } else if !automatic {
            let start = {
                let now = self.now();
                match c.key {
                    "game" => now.game.as_ref().map_or(PathBuf::new(), |g| g.dir.clone()),
                    "docs" => now.docs.clone(),
                    _ => now.own.get(c.key).and_then(|p| p.parent()).map_or_else(|| now.docs.join("accounts"), Path::to_path_buf),
                }
            };
            let Some(path) = picker::choose(c.title, &start, c.pattern)? else { return Ok(false) };
            new = Some((c.check)(&path)?);
        }
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let mut own = self.now().own.clone();
        match new {
            Some(p) => drop(own.insert(c.key.into(), p)),
            None => drop(own.shift_remove(c.key)),
        }
        write(&self.cache.join("settings.json"), &own)?;
        self.now().own = own;
        self.start(true);
        Ok(true)
    }

    fn game(&self) -> Result<Arc<Game>, Fail> {
        self.now().game.clone().ok_or_else(|| Fail(503, "Anno 117 nicht gefunden".into()))
    }

    fn state(&self, g: &Game) -> crate::model::State {
        let (view, error) = self.now().saves.clone().map_or((None, String::new()), |s| s.now());
        g.engine.state(self.pipe.snapshot(), view.as_ref(), error)
    }

    fn plan(&self, g: &Game, q: &Query) -> Res<Value> {
        let bad = |x: &str| format!("ungültige Eingabe: {x}");
        let number = |x: &str| x.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| bad(x));
        let pairs = |key: &str| -> Res<Map<f64>> {
            q.get(key).map_or("", |s| s).split(',').filter(|x| !x.is_empty()).map(|x| {
                let (a, b) = x.split_once(':').ok_or_else(|| bad(x))?;
                Ok((a.trim().parse().map_err(|_| bad(x))?, number(b)?))
            }).collect()
        };
        let get = |k: &str, other: &'static str| q.get(k).map_or(other, |s| s.as_str());
        let (houses, goods, factor) = (pairs("houses")?, pairs("goods")?, number(get("factor", "1"))?);
        if let Some(h) = houses.keys().find(|h| !g.gd.residences.contains_key(*h)) {
            return Err(bad(&h.to_string()));
        }
        let state = self.state(g);
        let isl = state.islands.iter().find(|i| i.id.to_string() == get("island", ""));
        let plan = g.engine.plan(&state, &state.routes, &Order { houses, goods, region: get("region", "Roman"), factor, isl, unlocked_only: get("all", "0") != "1" });
        serde_json::to_value(plan).map_err(|e| e.to_string())
    }
}

/// Names and master data for the page.
fn meta(g: &Game) -> Value {
    fn all<T>(l: &Map<T>, f: impl Fn(i64, &T) -> Value) -> Value {
        l.iter().map(|(g, x)| (g.to_string(), f(*g, x))).collect::<serde_json::Map<_, _>>().into()
    }
    let (en, gd) = (&g.engine, &g.gd);
    json!({
        "products": all(&gd.products, |g, _| json!({ "name": en.pname(g), "makeable": en.producers.contains_key(&g) })),
        "factories": all(&gd.factories, |g, _| json!({ "name": en.fname(g) })),
        "levels": gd.levels.iter().enumerate().map(|(i, (g, l))| (g.to_string(), json!({ "name": l.name, "order": i }))).collect::<serde_json::Map<_, _>>(),
        "services": all(&gd.services, |g, _| en.pname(g).into()),
        "fertilities": all(&gd.fertilities, |_, f| f.name.clone().into()),
        "residences": all(&gd.residences, |_, r| json!({ "name": r.name, "level": r.level, "region": r.region })),
        "gods": all(&gd.gods, |_, x| json!({ "name": x.name, "second": { "title": x.second.title, "text": x.second.text } })),
        "chains": en.chains,
        "specialists": all(&gd.specialists, |_, s| json!({ "name": s.name, "rarity": s.rarity, "price": s.price, "for": s.used_for, "text": s.text, "prod": s.prod, "wf": s.wf })),
        "regions": REGIONS.iter().map(|(s, r)| (r.to_string(), gd.sessions.get(s).cloned().into())).collect::<serde_json::Map<_, _>>(),
    })
}

fn icon_path(gd: &Data, g: i64) -> Option<&str> {
    macro_rules! find {
        ($($part:ident)*) => { None$(.or_else(|| gd.$part.get(&g).map(|x| x.icon.as_deref())))* };
    }
    // the same GUID can occur several times: the most obvious one wins
    let own: Option<Option<&str>> = gd.incident_icons.get(&g).map(|x| x.as_deref());
    own.or_else(|| find!(products levels services fertilities factories specialists volcano festivals effects gods)).flatten()
}

// ---------- Requests ----------
fn decode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(if b[i] == b'+' { b' ' } else { b[i] }));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl App {
    fn answer(self: &Arc<Self>, post: bool, path: &str, q: &Query, body: &str) -> Result<Reply, Fail> {
        fn data(v: &impl serde::Serialize) -> Result<Reply, Fail> {
            let body = serde_json::to_vec(v).map_err(|e| Fail(500, e.to_string()))?;
            Ok(Reply { code: 200, kind: "application/json; charset=utf-8", cache: "no-store", body })
        }
        let unknown = || Err(Fail(404, "unbekannt".into()));
        if post {
            if path == "/api/player" {
                let Some(saves) = self.now().saves.clone() else { return unknown() };
                let nr = q.get("nr").map(|n| n.parse().map_err(|_| format!("ungültige Eingabe: {n}"))).transpose()?;
                saves.pick(nr)?;
                return data(&json!({ "changed": true }));
            }
            let Some(c) = CHOICES.iter().find(|c| path == "/api/settings" && q.get("what").is_some_and(|w| w == c.key)) else { return unknown() };
            if q.contains_key("search") {
                self.search();
                return data(&json!({ "searching": true }));
            }
            return data(&json!({ "changed": self.change(c, q.get("auto").is_some_and(|a| a == "1"), body)? }));
        }
        if path == "/" {
            return Ok(Reply { code: 200, kind: "text/html; charset=utf-8", cache: "no-store", body: PAGE.into() });
        }
        if let Some((_, kind, body)) = FILES.iter().find(|f| f.0 == path) {
            return Ok(Reply { code: 200, kind, cache: "max-age=86400", body: body.to_vec() });
        }
        match path {
            "/api/meta" => return self.game().map_or_else(|_| data(&json!({ "setup": true })), |g| data(&meta(&g))),
            "/api/settings" => return data(&self.settings()),
            _ => {}
        }
        let g = self.game()?;
        match path {
            "/api/state" => data(&self.state(&g)),
            "/api/plan" => data(&self.plan(&g, q)?),
            p => {
                let Some(id) = p.strip_prefix("/icon/") else { return unknown() };
                let id = id.parse().map_err(|_| format!("ungültige Eingabe: {id}"))?;
                Ok(match g.icons.get(id, icon_path(&g.gd, id)) {
                    Some(body) => Reply { code: 200, kind: "image/png", cache: "max-age=86400", body },
                    None => Reply { code: 404, kind: "text/plain", cache: "max-age=600", body: vec![] },
                })
            }
        }
    }

    /// Answers a request of the page, e.g. GET /api/state. Errors are returned as {"error": text}.
    pub fn handle(self: &Arc<Self>, post: bool, target: &str, body: &str) -> Reply {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let query = query.split('&').filter_map(|x| x.split_once('=')).filter(|x| !x.1.is_empty()).map(|(k, v)| (decode(k), decode(v))).collect();
        let mut fail = Fail(500, String::new());
        let reply = guarded(|| self.answer(post, path, &query, body).map_err(|f| {
            fail = f;
            String::new()
        }));
        reply.unwrap_or_else(|e| {
            let text = if fail.1.is_empty() { &e } else { &fail.1 };
            Reply { code: fail.0, kind: "application/json; charset=utf-8", cache: "no-store", body: json!({ "error": text }).to_string().into_bytes() }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_are_decoded() {
        assert_eq!(decode("a%20b+%C3%BC%"), "a b ü%");
        assert_eq!(decode("%zz%ü"), "%zz%ü");
    }
}

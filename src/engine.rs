//! Merges live and savegame data and remembers island names. The calculations per request are in `calc` and `advice`.
use crate::{
    gamedata::{Data, Map},
    log, origin,
    model::*,
    pipe::{Area, Live},
    savegame::{self, Facts, Good, Key, Label, Save, View, seconds},
    text::{num, order},
};
use indexmap::IndexMap;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

pub const REGIONS: [(i64, &str); 3] = [(3245, "Roman"), (6627, "Celtic"), (149679, "Egyptian")];
pub const EPS: f64 = 0.05;
/// Shorter effects (in seconds) count as temporary: wait instead of building.
pub const SOON: f64 = 7200.0;

pub fn region_of(session: i64) -> &'static str {
    REGIONS.iter().find(|r| r.0 == session).map_or("", |r| r.1)
}

/// Chain page and unlock of a good in a province, from annoinfo.de.
#[derive(Deserialize)]
struct Chain {
    from: Option<(i64, i64)>,
}

/// Game -> island -> (name, time)
type Names = IndexMap<String, IndexMap<String, (String, f64)>>;

pub struct Engine {
    pub gd: Arc<Data>,
    pub producers: HashMap<i64, Vec<i64>>,
    /// "province:good" -> (population level, residents) from which the good is unlocked.
    pub unlocks: HashMap<String, (i64, i64)>,
    pub chains: serde_json::Value,
    /// Island names reported live stay here until a savegame contains them.
    names: Mutex<Names>,
    names_file: Option<PathBuf>,
}

/// The pipe sends umlauts as "_" ("K_se"): correct name from the savegame, otherwise unchanged.
pub fn real_name<'a>(name: &'a str, mut known: impl Iterator<Item = &'a str>) -> &'a str {
    if !name.contains('_') {
        return name;
    }
    known.find(|k| !k.is_empty() && k.chars().map(|c| if c.is_ascii() { c } else { '_' }).eq(name.chars())).unwrap_or(name)
}

impl Engine {
    pub fn new(gd: Arc<Data>, names_file: Option<PathBuf>) -> Self {
        let mut producers: HashMap<i64, Vec<i64>> = HashMap::new();
        for (&g, f) in &gd.factories {
            for (p, _) in &f.out {
                producers.entry(*p).or_default().push(g);
            }
        }
        let mut sources: serde_json::Value = serde_json::from_str(include_str!("sources.json")).expect("sources.json");
        let chains = sources["chains"].take();
        let parsed: HashMap<String, Chain> = serde_json::from_value(chains.clone()).expect("sources.json");
        let names = names_file.as_ref().and_then(|f| fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Engine { gd, producers, unlocks: parsed.into_iter().filter_map(|(k, c)| Some((k, c.from?))).collect(), chains, names: Mutex::new(names), names_file }
    }

    pub fn pname(&self, g: i64) -> String {
        let name = self.gd.products.get(&g).map(|p| &p.name).or_else(|| self.gd.services.get(&g).map(|s| &s.name));
        name.map_or_else(|| format!("Ware {g}"), |n| n.replace('\u{ad}', ""))
    }

    pub fn fname(&self, g: i64) -> String {
        self.gd.factories[&g].name.replace('\u{ad}', "")
    }

    pub fn region_name(&self, region: &str) -> String {
        REGIONS.iter().find(|r| r.1 == region).and_then(|r| self.gd.sessions.get(&r.0)).map_or(region, |n| n).to_string()
    }

    // ---------- Merging ----------
    pub fn merge(&self, live: &Live, save: Option<&View>) -> (Vec<Island>, bool) {
        let mut mismatch = false;
        let mut sv = save.map(|s| (s, &s.me().islands));
        if let Some((s, isles)) = sv.filter(|x| !live.areas.is_empty() && !x.1.is_empty()) {
            mismatch = self.same_game(&live.areas, s) == 0.0;
            if mismatch {
                sv = None;
            } else {
                self.learn_names(&live.areas, s);
            }
            debug_assert!(!isles.is_empty());
        }
        let missing = sv.iter().flat_map(|x| x.1.keys()).filter(|k| !live.areas.contains_key(*k)); // islands not reported yet
        let keys: Vec<Key> = live.areas.keys().chain(missing).copied().collect();
        let islands = keys.into_iter().map(|k| self.island(k, live, sv.and_then(|(v, l)| Some((v, l.get(&k)?))))).collect();
        (islands, mismatch)
    }

    fn island(&self, k: Key, live: &Live, saved: Option<(&View, &savegame::Island)>) -> Island {
        let a = live.areas.get(&k);
        let name = match (a, saved) {
            (Some(a), Some((v, _))) => self.live_name(a, v, k),
            (Some(a), None) => a.name.clone(),
            (None, Some((v, _))) => self.name(v, k),
            (None, None) => String::new(),
        };
        let mut isl = Island { id: k, session: k.0, region: region_of(k.0).into(), live: a.is_some(), name,
            session_name: self.gd.sessions.get(&k.0).cloned().unwrap_or_else(|| k.0.to_string()),
            facts: saved.map_or_else(Facts::default, |s| s.1.facts.clone()), ..Default::default() };
        let mut goods = match (a, saved) {
            (Some(a), _) => a.goods.clone(),
            (None, Some((_, s))) => s.goods.clone(),
            _ => Map::new(),
        };
        if a.is_some() {
            goods.values_mut().for_each(|e| e.pcon = e.pcon.max(e.con));
        }
        for g in isl.facts.stock.iter().filter(|x| *x.1 != 0).map(|x| *x.0) {
            goods.entry(g).or_insert_with(Good::default);
        }
        goods.retain(|g, _| self.gd.products.contains_key(g));
        isl.goods = goods;
        isl.lent = origin::lent(self, &isl, saved.map_or(&[], |s| &s.0.me().techs));
        // substituted fertility: the factories only manage a part
        let mut goods = std::mem::take(&mut isl.goods);
        for (&g, e) in &mut goods {
            let part: Vec<(f64, f64)> = e.bld.iter().map(|(&b, &n)| (self.share(b, &isl), n as f64 * self.rate(b, g))).collect();
            if part.iter().any(|x| x.0 < 1.0) {
                e.pgen = e.pgen.min(e.output.max(part.iter().map(|x| x.0 * x.1).sum()));
            }
        }
        isl.goods = goods;
        if let Some((v, _)) = saved {
            self.active(&mut isl, v, live);
        }
        isl.workforce = self.workforce(&isl);
        isl
    }

    /// What currently affects the island (fx) and which factories run slower because of it (slow).
    fn active(&self, isl: &mut Island, view: &View, live: &Live) {
        let (db, save) = (&self.gd.effects, &view.save);
        let age = if live.connected && live.last != 0.0 { (live.last - save.time).max(0.0) } else { 0.0 };
        let clock = save.clock as f64 + age * 1000.0; // the game clock has kept running since saving
        let until = |end: Option<i64>| end.map(|e| (e as f64 - clock) / 1000.0);
        let mut act: Vec<(i64, Option<i64>)> = isl.facts.effects.iter().copied().filter(|x| db[&x.0].src != "feast").collect();
        let used = |isl: &Island, b: i64| isl.goods.values().any(|e| e.bld.contains_key(&b));
        if let Some(feast) = isl.facts.feast.clone().filter(|f| f.left as f64 / 1000.0 > age) {
            let f = &self.gd.festivals[&feast.id];
            let mut hit: Vec<i64> = f.effects.iter().flat_map(|e| db[e].targets.iter().copied()).collect();
            hit.sort_unstable();
            hit.dedup();
            let here: Vec<i64> = hit.iter().copied().filter(|&b| used(isl, b)).collect();
            if !here.is_empty() || f.money != 0.0 || f.fuel != 0.0 || f.trade != 0.0 {
                isl.fx.push(Fx { id: feast.id, left: Some(feast.left as f64 / 1000.0 - age), bld: here, feast: true, ..Default::default() });
            }
            for e in isl.goods.values_mut().filter(|e| e.n != 0 && e.bld.keys().any(|b| hit.contains(b))) {
                let plus: f64 = f.effects.iter().map(|x| db[x].flat * e.bld.iter().filter(|b| db[x].targets.contains(b.0)).map(|b| *b.1).sum::<i64>() as f64).sum();
                e.feast = Some(plus / e.bld.values().sum::<i64>() as f64);
            }
        }
        let seasons = &self.gd.seasons;
        let now = save.seasons.get(&isl.session).and_then(|s| Some((seasons.iter().position(|x| x.id == s.id)?, s.end.filter(|&e| e != 0)? as f64)));
        if let Some((mut at, mut end)) = now {
            // if the season ends immediately (duration 0), the loop would never end
            while end <= clock && seasons.iter().any(|s| s.duration > 0.0) {
                at = (at + 1) % seasons.len();
                end += seasons[at].duration * 1000.0;
                act.retain(|x| db[&x.0].src != "season");
                act.extend(seasons[at].effects.iter().filter(|g| db.contains_key(*g)).map(|&g| (g, Some(end as i64))));
            }
            let after = &seasons[(at + 1) % seasons.len()].effects;
            isl.flood_in = after.iter().find(|g| db.get(*g).is_some_and(|x| x.prod < 0.0)).map(|&id| Flood { left: (end - clock) / 1000.0, id });
        }
        let mut seen: Map<Vec<(f64, Option<f64>, &str)>> = Map::new();
        for (g, end) in act {
            let (left, x) = (until(end), &db[&g]);
            if left.is_some_and(|l| l <= 0.0) {
                continue;
            }
            let here: Vec<i64> = x.targets.iter().copied().filter(|&f| used(isl, f)).collect();
            if x.prod < 0.0 {
                for f in &x.targets {
                    seen.entry(*f).or_default().push((x.prod, left, &x.name));
                }
            }
            if !here.is_empty() && (x.prod < 0.0 || !x.src.is_empty() || left.is_some()) || left.is_some() && (x.cons != 0.0 || x.wf != 0.0) {
                isl.fx.push(Fx { id: g, left, bld: here, ..Default::default() });
            }
        }
        if let Some(v) = save.volcano.get(&isl.session).filter(|v| self.gd.volcano.get(&v.id).is_some_and(|p| p.step != 0)) {
            // level 0: the volcano is dormant
            let left = until(v.end);
            if left.is_none_or(|l| l > 0.0) {
                isl.fx.push(Fx { id: v.id, left, phase: true, ..Default::default() });
            }
        }
        for (f, l) in seen {
            let (short, long): (Vec<_>, Vec<_>) = l.iter().copied().partition(|x| x.1.is_some_and(|t| t <= SOON));
            let factor = |l: &[(f64, Option<f64>, &str)]| (1.0 + l.iter().map(|x| x.0).sum::<f64>() / 100.0).max(0.0);
            let ends = || short.iter().filter_map(|x| x.1);
            let by = crate::text::unique(if short.is_empty() { &l } else { &short }.iter().map(|x| x.2));
            isl.slow.insert(f, Slow { f: factor(&l), perm: factor(&long), left: ends().min_by(order), until: ends().fold(0.0, f64::max), name: by.join(" und ") });
        }
    }

    fn workforce(&self, isl: &Island) -> Map<Workforce> {
        let mut out: Map<Workforce> = Map::new();
        for (&lv, p) in &isl.facts.pop {
            if let Some(l) = self.gd.levels.get(&lv).filter(|l| l.workforce != 0) {
                out.entry(l.workforce).or_insert_with(|| Workforce { name: l.name.clone(), supply: 0.0, demand: 0.0, level: lv, sat: 1.0 }).supply += p.residents * l.wf_factor;
            }
        }
        let mut counts: Map<i64> = Map::new();
        for (&b, &n) in isl.goods.values().flat_map(|e| &e.bld) {
            let c = counts.entry(b).or_insert(0);
            *c = n.max(*c);
        }
        for (b, n) in counts {
            for (w, a) in self.gd.factories.get(&b).into_iter().flat_map(|f| &f.workforce) {
                if let Some(e) = out.get_mut(w) {
                    e.demand += a * n as f64;
                }
            }
        }
        for (w, &s) in &isl.facts.wf_sat {
            if let Some(e) = out.get_mut(w) {
                e.sat = s;
            }
        }
        out
    }

    // ---------- Names ----------
    /// Does the savegame belong to the running game? The same island must have the same name. 0 = no, 1 = all islands match.
    pub fn same_game(&self, areas: &IndexMap<Key, Area>, view: &View) -> f64 {
        let sv = &view.me().islands;
        let same = areas.iter().filter(|(k, a)| {
            sv.get(*k).is_some_and(|s| {
                let n = self.live_name(a, view, **k);
                n == self.save_name(&s.label) || n == self.name(view, **k) || view.save.texts.contains(&n)
            })
        }).count();
        if same == 0 { 0.0 } else { same as f64 / (areas.len() + sv.keys().filter(|k| !areas.contains_key(*k)).count()) as f64 }
    }

    /// Remembers renamed islands until a savegame contains the new name.
    fn learn_names(&self, areas: &IndexMap<Key, Area>, view: &View) {
        let isles = &view.me().islands;
        let news: Vec<(String, String, bool)> = areas.iter().filter_map(|(k, a)| {
            let (name, saved) = (self.live_name(a, view, *k), self.save_name(&isles.get(k)?.label));
            let known = name == saved;
            Some((k.to_string(), name, known))
        }).collect();
        let mut names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        let known = names.entry(view.save.profile.clone()).or_default();
        let mut changed = false;
        for (i, name, saved) in news {
            if saved {
                changed |= known.shift_remove(&i).is_some();
            } else if !name.is_empty() {
                changed |= known.get(&i).is_none_or(|x| x.0 != name);
                known.insert(i, (name, seconds(SystemTime::now())));
            }
        }
        if let Some(f) = self.names_file.as_ref().filter(|_| changed) {
            if let Err(e) = fs::write(f, serde_json::to_vec(&*names).unwrap_or_default()) {
                log(&format!("{}: {e}", f.display()));
            }
        }
    }

    fn live_name(&self, a: &Area, view: &View, k: Key) -> String {
        if !a.name.contains('_') {
            return a.name.clone();
        }
        let own = [self.save_name(&view.me().islands[&k].label), self.name(view, k)];
        real_name(&a.name, own.iter().chain(&view.save.texts).map(String::as_str)).to_string()
    }

    /// Name without a live report: the remembered one as long as no newer savegame disproves it.
    fn name(&self, view: &View, k: Key) -> String {
        let (save, s): (&Save, _) = (&view.save, &view.me().islands[&k].label);
        let names = self.names.lock().unwrap_or_else(|e| e.into_inner());
        match names.get(&save.profile).and_then(|p| p.get(&k.to_string())) {
            Some((name, seen)) if !name.is_empty() && (save.time < *seen || s.name.is_empty() && save.texts.contains(name)) => name.clone(),
            _ => self.save_name(s),
        }
    }

    pub fn save_name(&self, s: &Label) -> String {
        if !s.name.is_empty() {
            return s.name.clone();
        }
        let n = s.guid.and_then(|g| self.gd.names.get(&g)).cloned().unwrap_or_else(|| format!("Insel {}", s.island));
        if s.iter > 1 { format!("{n} {}", s.iter) } else { n }
    }

    // ---------- Factories ----------
    /// Factory for a good: the existing one, otherwise the one with the best yield. Empty province: anywhere.
    pub fn pick_factory(&self, product: i64, region: &str, isl: Option<&Island>) -> Option<i64> {
        let c = self.producers.get(&product)?;
        if let Some(own) = isl.and_then(|i| i.goods.get(&product)).and_then(|e| c.iter().find(|f| e.bld.get(*f).is_some_and(|&n| n != 0))) {
            return Some(*own);
        }
        let share = |f: i64| isl.map_or(0.0, |i| -self.share(f, i));
        c.iter().copied().filter(|f| self.gd.factories[f].region.contains(region)).min_by(|&a, &b| order(&(share(a), a), &(share(b), b)))
    }

    /// t/min of a factory at 100 %.
    pub fn rate(&self, f: i64, product: i64) -> f64 {
        let fac = &self.gd.factories[&f];
        fac.makes(product).unwrap_or(0.0) * 60.0 / fac.cycle
    }

    /// Yield due to fertility: 1 = present or not needed, less = only substituted by research or a specialist, 0 = missing.
    pub fn share(&self, f: i64, isl: &Island) -> f64 {
        let need = self.gd.factories[&f].fertility;
        if need == 0 || isl.facts.fert.is_none() || isl.has(need) { 1.0 } else { isl.lent.get(&f).map_or(0.0, |l| l.share) }
    }

    pub fn has_fertility(&self, f: i64, isl: &Island) -> bool {
        self.share(f, isl) > 0.0
    }

    /// "+12 t/min" for several goods
    pub fn amounts(&self, l: &[(i64, f64)]) -> String {
        l.iter().map(|(g, t)| format!("{} +{} t/min", self.pname(*g), num(*t))).collect::<Vec<_>>().join(", ")
    }

    pub fn upkeep(&self, builds: &Map<i64>) -> f64 {
        builds.iter().map(|(b, &n)| self.gd.factories[b].money * n as f64).sum()
    }
}

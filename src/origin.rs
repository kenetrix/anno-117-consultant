//! Where a good can come from: fertilities of own islands, researched substitutes and free islands.
use crate::{
    engine::{EPS, Engine, REGIONS},
    gamedata::Map,
    model::*,
    calc::{Calc, value},
    text::{first_max, names, num, order, unique},
};
use std::{
    collections::{BTreeSet, HashSet},
    f64::consts::FRAC_PI_4,
};

const WINDS: [&str; 8] = ["Osten", "Nordosten", "Norden", "Nordwesten", "Westen", "Südwesten", "Süden", "Südosten"];
/// Closer to the center of the map an island counts as "center" (edge about 0.7).
const MIDDLE: f64 = 0.2;

fn fert(en: &Engine, f: i64) -> &str {
    en.gd.fertilities.get(&f).map_or("Fruchtbarkeit", |x| &x.name)
}

fn ferts(en: &Engine, l: &BTreeSet<i64>, word: &str) -> String {
    names(l.iter().map(|&f| fert(en, f)), word)
}

/// Rough direction on the minimap (north is up).
pub fn wind(place: Option<(f64, f64)>) -> &'static str {
    match place {
        None => "",
        Some((x, y)) if x.hypot(y) < MIDDLE => "Mitte",
        Some((x, y)) => WINDS[((y.atan2(x) / FRAC_PI_4).round_ties_even() as i64).rem_euclid(8) as usize],
    }
}

/// Factories that get their missing fertility from research or from a specialist in the villa.
pub fn lent(en: &Engine, isl: &Island, techs: &[i64]) -> Map<Lent> {
    let mut out: Map<Lent> = Map::new();
    if isl.facts.fert.is_none() {
        return out;
    }
    let gd = &en.gd;
    let techs = techs.iter().filter_map(|t| gd.techs.get(t)).map(|t| (t.fert, t.share, &t.name, &t.targets));
    let specs = isl.used().iter().filter_map(|x| gd.specialists.get(x)).filter(|s| s.fert != 0).map(|s| (s.fert, s.share, &s.name, &s.targets));
    for (fert, share, by, targets) in techs.chain(specs).filter(|s| !isl.has(s.0)) {
        for f in targets {
            let fits = gd.factories.get(f).is_some_and(|x| x.fertility == fert && x.in_region(&isl.region));
            if fits && share > out.get(f).map_or(0.0, |l| l.share) {
                out.insert(*f, Lent { share, by: by.clone() });
            }
        }
    }
    out
}

/// Step of a chain that requires a fertility: (fertility, factory, good).
type Step = (i64, i64, i64);

/// All fertilities the chain of a good requires in this province; None if it cannot be made.
fn chain(en: &Engine, g: i64, region: &str, path: &[i64]) -> Option<BTreeSet<Step>> {
    let f = en.pick_factory(g, region, None)?;
    let (fac, mut out) = (&en.gd.factories[&f], BTreeSet::new());
    if fac.fertility != 0 {
        out.insert((fac.fertility, f, g));
    }
    for &(p, _) in fac.input.iter().filter(|x| !path.contains(&x.0)) {
        out.extend(chain(en, p, region, &[path, &[g]].concat()).unwrap_or_default());
    }
    Some(out)
}

/// Own islands where this factory can work, full fertility first.
pub fn grows<'a>(en: &Engine, islands: impl IntoIterator<Item = &'a Island>, f: i64) -> Vec<&'a Island> {
    let mut can: Vec<&Island> = islands.into_iter().filter(|o| en.gd.factories[&f].in_region(&o.region) && o.facts.fert.is_some() && en.has_fertility(f, o)).collect();
    can.sort_by(|a, b| order(&en.share(f, b), &en.share(f, a)));
    can
}

/// Own islands for a step of the chain. Ingredients may come from any province, the good itself (good) is made in factory f.
fn sources<'a>(en: &Engine, islands: &[&'a Island], (_, f, p): Step, good: i64) -> Vec<&'a Island> {
    let mut out = grows(en, islands.iter().copied(), f);
    for &x in en.producers.get(&p).filter(|_| p != good).into_iter().flatten().filter(|x| **x != f) {
        for o in grows(en, islands.iter().copied(), x) {
            if !out.iter().any(|i| i.id == o.id) {
                out.push(o);
            }
        }
    }
    out
}

/// (province, fertilities no own island has there) for the province missing the least; None without production.
fn lacking(en: &Engine, islands: &[&Island], g: i64) -> Option<(&'static str, BTreeSet<i64>)> {
    let found = REGIONS.iter().filter_map(|&(_, r)| {
        let miss: BTreeSet<i64> = chain(en, g, r, &[])?.into_iter().filter(|&s| sources(en, islands, s, g).is_empty()).map(|s| s.0).collect();
        Some((r, miss))
    });
    found.min_by_key(|(r, miss)| (miss.len(), !islands.iter().any(|o| o.region == *r)))
}

impl<'a> Calc<'a> {
    /// Free islands with as many of these fertilities as possible: discovered ones by name, undiscovered ones only roughly by direction.
    fn hint(&self, region: &str, miss: &BTreeSet<i64>) -> String {
        let have: Vec<(&Place, BTreeSet<i64>)> = self.vacant.iter().filter(|x| x.region == region)
            .map(|x| (x, miss.iter().copied().filter(|f| x.at.fert.contains(f)).collect())).collect();
        let most = have.iter().map(|x| x.1.len()).max().unwrap_or(0);
        if most == 0 {
            return "Dort ist laut Spielstand keine freie Insel damit übrig.".into();
        }
        let best: Vec<_> = have.into_iter().filter(|x| x.1.len() == most).collect();
        let what = if most == miss.len() { "damit".into() } else { format!("mit {}", ferts(self.en, &best.iter().flat_map(|x| x.1.iter().copied()).collect(), "oder")) };
        let known = unique(best.iter().map(|x| x.0.name.as_str()).filter(|n| !n.is_empty()));
        let dark: Vec<&Place> = best.iter().map(|x| x.0).filter(|x| x.name.is_empty()).collect();
        let side = |w: &str| if w == "Mitte" { "in der Mitte".to_string() } else { format!("im {w}") };
        let place = names(dark.iter().filter(|x| !x.wind.is_empty()).map(|x| side(x.wind)), "oder");
        let mut text = if known.is_empty() { String::new() } else { format!("Freie Insel{} {what}: {}.", if known.len() > 1 { "n" } else { "" }, names(&known, "und")) };
        if !dark.is_empty() {
            let (are, some) = if dark.len() == 1 { ("ist", "eine") } else { ("sind", "welche") };
            text += &format!(" Noch unentdeckt {are} {some} {}{}.", if known.is_empty() { format!("{what} ") } else { String::new() },
                if place.is_empty() { "in dieser Provinz" } else { &place });
        }
        text.trim().to_string()
    }

    /// Where the island best gets this amount from: (short form after the name of the good, sentence for the details).
    pub fn origin(&self, isl: &Island, g: i64, amount: f64) -> (String, String) {
        let (others, name) = (self.others(isl), self.en.pname(g));
        let left = |o: &Island| self.free.get(&(o.id, g)).copied().unwrap_or(0.0);
        if let Some(src) = first_max(others.iter(), |o| left(o)).filter(|o| left(o) >= amount - EPS) {
            return (format!(" von {} einführen", src.name), format!("{name} von {}: dort sind {} t/min übrig.", src.name, num(left(src))));
        }
        if let Some(m) = self.cheapest(&others, g, amount) {
            let short = names(m.hands.iter().map(|(w, n)| format!("{:.0} Arbeitskräfte der {w}", n.ceil())), "und");
            let lack = if short.is_empty() { short } else { format!(", dafür fehlen noch {short}") };
            return (format!(" auf {} herstellen", m.isl.name), format!("{name} von {}: dort {} bauen{lack}.", m.isl.name, self.list(&m.builds)));
        }
        (" einführen".into(), self.obstacle(&others, g))
    }

    /// Why no own island can supply the good yet and what is missing for it.
    pub fn obstacle(&self, islands: &[&Island], g: i64) -> String {
        let (en, name) = (self.en, self.en.pname(g));
        let Some((region, miss)) = lacking(en, islands, g) else { return format!("{name} gibt es nur beim Händler.") };
        let land = en.region_name(region);
        if !miss.is_empty() {
            return format!("Für {name} brauchst du in {land} noch {}. {}", ferts(en, &miss, "und"), self.hint(region, &miss));
        }
        let need = chain(en, g, region, &[]).unwrap_or_default();
        // preferably the island that has most of it itself
        let mine = islands.iter().filter(|o| o.region == region);
        let Some(o) = first_max(mine, |o| need.iter().filter(|s| en.has_fertility(s.1, o)).count()) else {
            return format!("{name} aus {land}: Dort hast du noch keine Insel.");
        };
        let (have, rest): (Vec<Step>, Vec<Step>) = need.iter().partition(|s| en.has_fertility(s.1, o));
        let mut text = format!("{name} ab {}: ", o.name);
        text += &match have.len() {
            0 if need.is_empty() => "Dort geht es ohne besondere Fruchtbarkeit".into(),
            0 => "Die Betriebe dafür gehen dort".into(),
            n => format!("{} {} dort vorhanden", names(have.iter().map(|s| fert(en, s.0)), "und"), if n == 1 { "ist" } else { "sind" }),
        };
        if !rest.is_empty() {
            text += &format!(", {}", names(rest.iter().map(|&s| format!("{} gibt es auf {}", fert(en, s.0), sources(en, islands, s, g).first().map_or("", |x| &x.name))), "und"));
        }
        let people = self.missing_people(o, g, &[]);
        if !people.is_empty() {
            text += &format!(". Es fehlt noch die Bevölkerungsstufe {}", names(people, "und"));
        }
        if let Some(l) = self.locked(o, g) {
            text += &format!(", freigeschaltet ab {l}");
        }
        text + "."
    }

    /// Short form if an island has to be settled for the good first.
    pub fn settle(&self, g: i64) -> Option<String> {
        let (region, miss) = lacking(self.en, &self.islands.iter().collect::<Vec<_>>(), g).filter(|x| !x.1.is_empty())?;
        let (what, land) = (ferts(self.en, &miss, "und"), self.en.region_name(region));
        let fits = |x: &&Place| !x.name.is_empty() && x.region == region && miss.iter().all(|f| x.at.fert.contains(f));
        let known = unique(self.vacant.iter().filter(fits).map(|x| x.name.as_str()));
        Some(if (1..3).contains(&known.len()) { format!("{} in {land} besiedeln ({what})", names(known, "oder")) } else { format!("Insel mit {what} in {land} besiedeln") })
    }

    /// Population levels needed for the chain that do not live on the island.
    fn missing_people(&self, isl: &Island, g: i64, path: &[i64]) -> Vec<String> {
        let gd = &self.en.gd;
        let Some(f) = self.en.pick_factory(g, &isl.region, Some(isl)).filter(|&f| self.en.has_fertility(f, isl)) else { return vec![] }; // comes from elsewhere anyway
        let absent = gd.factories[&f].workforce.keys().filter(|w| isl.workforce.get(*w).is_none_or(|x| x.supply == 0.0));
        let mut out: Vec<String> = absent.flat_map(|w| gd.levels.values().filter(move |l| l.workforce == *w).map(|l| l.name.clone())).collect();
        for &(p, _) in &gd.factories[&f].input {
            if !path.contains(&p) && self.surplus(isl, p) == 0.0 {
                out.extend(self.missing_people(isl, p, &[path, &[g]].concat()));
            }
        }
        unique(out)
    }

    /// Fertilities of an island and what uses them.
    pub fn soil(&self, i: &Island) -> Vec<Soil> {
        let stands = |b: &i64| i.facts.buildings.get(b).is_some_and(|&n| n != 0) || i.goods.values().any(|e| e.bld.contains_key(b));
        let built = |x: i64| self.en.gd.factories.iter().filter(|(b, f)| f.fertility == x && stands(b)).map(|f| *f.0).collect();
        let mut soil: Vec<Soil> = i.facts.fert.iter().flatten().map(|&id| Soil { id, share: 1.0, by: String::new(), bld: built(id) }).collect();
        let mut seen = HashSet::new();
        for (f, l) in &i.lent {
            let id = self.en.gd.factories[f].fertility;
            if seen.insert(id) {
                soil.push(Soil { id, share: l.share, by: l.by.clone(), bld: built(id) });
            }
        }
        soil
    }

    /// Rates free islands by which open wishes they fulfil.
    pub fn land(&self) -> Land {
        /// Good whose chain fails because of a fertility.
        struct Want {
            good: i64,
            region: &'static str,
            miss: BTreeSet<i64>,
            value: f64,
        }
        let mut wants: Map<Want> = Map::new();
        let all: Vec<&Island> = self.islands.iter().collect();
        for i in self.islands {
            for &g in i.goods.keys() {
                if self.supply.contains_key(&(i.id, g)) || self.route_to(i, g).is_some() || self.lack(i, g) == 0.0 {
                    continue;
                }
                if let Some((region, miss)) = lacking(self.en, &all, g).filter(|x| !x.1.is_empty()) {
                    let gain = self.gain(i, g);
                    wants.entry(g).or_insert(Want { good: g, region, miss, value: 0.0 }).value += value(gain.pop, gain.money);
                }
            }
        }
        let mut free: Vec<FreeIsland> = self.vacant.iter().map(|x| {
            let hits = wants.values().filter(|w| w.region == x.region).map(|w| (w, w.miss.iter().copied().filter(|f| x.at.fert.contains(f)).collect::<BTreeSet<i64>>()));
            let mut mine: Vec<_> = hits.filter(|m| !m.1.is_empty()).collect();
            mine.sort_by(|a, b| order(&(a.1 != a.0.miss, -a.0.value), &(b.1 != b.0.miss, -b.0.value)));
            let score = mine.iter().map(|(w, m)| w.value.max(1.0) * m.len() as f64 / (w.miss.len() as f64).powi(2)).sum();
            FreeIsland { region: x.region, wind: x.wind, name: x.name.clone(), fert: x.at.fert.clone(), score,
                new: mine.iter().flat_map(|m| m.1.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect(),
                goods: mine.iter().map(|(w, m)| Demand { good: w.good, rest: w.miss.difference(m).copied().collect() }).collect() }
        }).collect();
        free.sort_by(|a, b| order(&b.score, &a.score));
        let mut open: Vec<Want> = wants.into_values().collect();
        open.sort_by(|a, b| order(&b.value, &a.value));
        Land { free, missing: open.into_iter().map(|w| Missing { good: w.good, region: w.region, fert: w.miss.into_iter().collect() }).collect() }
    }
}

//! Calculates for one request: production and demand per island, distribution of surpluses, effort for new factories and the planner.
//!
//! All amounts are per minute in continuous operation. Travel time and cargo space of ships are unknown.
use crate::{
    engine::{EPS, Engine, region_of},
    gamedata::Map,
    origin,
    model::*,
    pipe::Route,
    savegame::{Good, Key, View},
    text::{first_max, order, short},
};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};

/// A route only pays off if it covers at least this share of the gap ...
pub const WORTH: f64 = 0.25;
/// ... and yields at least this many t/min.
const LEAST: f64 = 0.1;
/// A need may cost at most this share of the balance without being moved back.
const SPEND: f64 = 0.25;

pub struct Calc<'a> {
    pub en: &'a Engine,
    pub islands: &'a [Island],
    pub routes: &'a [Route],
    pub view: Option<&'a View>,
    /// Residents per level in the whole empire.
    people: Option<HashMap<i64, f64>>,
    pub specs: Vec<Spec>,
    /// (destination, good) -> delivery
    pub supply: IndexMap<(Key, i64), Supply>,
    /// What is left after all deliveries.
    pub free: HashMap<(Key, i64), f64>,
    /// What existing routes already need.
    pub reserved: HashMap<(Key, i64), f64>,
    /// Free islands according to the savegame.
    pub vacant: Vec<Place<'a>>,
    /// Largest city.
    pub main: Option<Key>,
    /// Balance without current festivals: their income will soon be gone, so it is not used for planning.
    pub balance: Option<f64>,
    pub feast: f64,
    pub cash: Option<i64>,
    pub factor: f64,
    /// Goods other islands supply for the largest city, including ingredients.
    feeds: HashSet<(Key, i64)>,
}

/// What the island would have to build: factories, missing workforce and ingredients from elsewhere.
struct Effort {
    builds: Map<i64>,
    hands: IndexMap<String, f64>,
    ext: Map<f64>,
}

/// Island that makes an amount all by itself with the smallest expansion.
pub struct Maker<'a> {
    pub isl: &'a Island,
    pub builds: Map<i64>,
    pub hands: IndexMap<String, f64>,
}

/// What full supply yields.
#[derive(Default)]
pub struct Gain {
    pub pop: f64,
    pub money: f64,
    pub levels: Vec<String>,
    pub rate: f64,
}

pub struct Order<'a> {
    pub houses: Map<f64>,
    pub goods: Map<f64>,
    pub region: &'a str,
    pub factor: f64,
    pub isl: Option<&'a Island>,
    pub unlocked_only: bool,
}

/// Permanent output per factory (1 = 100 %), without the bonus of a current festival.
pub fn speed(e: Option<&Good>) -> f64 {
    e.filter(|e| e.n != 0).map_or(1.0, |e| ((e.prod - e.feast.unwrap_or(0.0)) / 100.0).max(1.0))
}

/// Is there currently a festival boosting this good?
pub fn festive(e: &Good) -> bool {
    e.feast.is_some_and(|f| f != 0.0)
}

/// Possible production in t/min that also remains after a current festival.
pub fn lasting(e: &Good) -> f64 {
    if festive(e) { e.pgen * speed(Some(e)) / (e.prod / 100.0).max(1.0) } else { e.pgen }
}

/// Current production that remains after a current festival.
fn steady(e: &Good) -> f64 {
    if festive(e) && e.pgen != 0.0 { e.output * lasting(e) / e.pgen } else { e.output }
}

/// Free workforce; none while some is already missing.
pub fn hands(w: &Workforce) -> f64 {
    if w.sat >= 0.98 { (w.supply - w.demand).max(0.0) } else { 0.0 }
}

/// Benefit in denarii per minute; a resident counts as a quarter denarius because they only provide workforce.
pub fn value(pop: f64, money: f64) -> f64 {
    money + pop / 4.0
}

fn with(path: &[i64], g: i64) -> Vec<i64> {
    [path, &[g]].concat()
}

/// Number of factories, rounded up without rounding noise adding one more.
pub fn count(v: f64) -> i64 {
    (v - 1e-6).ceil() as i64
}

impl<'a> Calc<'a> {
    pub fn new(en: &'a Engine, islands: &'a [Island], view: Option<&'a View>, routes: &'a [Route]) -> Self {
        let (me, save) = (view.map(View::me), view.map(|v| &v.save));
        let vacant = view.iter().flat_map(|v| v.save.free.iter().map(move |x| (v, x))).filter(|(_, x)| !region_of(x.session).is_empty()).map(|(v, x)| Place {
            at: x, region: region_of(x.session), wind: origin::wind(x.place),
            name: if x.seen.contains(&v.player) { en.save_name(&x.label).trim().to_string() } else { String::new() },
        }).collect();
        let people = view.map(|_| {
            let mut out = HashMap::new();
            for (&lv, p) in islands.iter().flat_map(|i| &i.facts.pop) {
                *out.entry(lv).or_default() += p.residents;
            }
            out
        });
        let size = |i: &&Island| -> f64 { i.facts.pop.values().map(|p| p.residents).sum() };
        let feast = view.map_or(0.0, |_| islands.iter().filter_map(|i| i.facts.feast.as_ref()).map(|f| f.money).sum());
        let mut c = Calc { en, islands, routes, view, people, specs: vec![], supply: IndexMap::new(), free: HashMap::new(), reserved: HashMap::new(), vacant,
            main: first_max(islands, size).filter(|i| size(i) != 0.0).map(|i| i.id), balance: me.and_then(|m| m.money_per_min).map(|b| b - feast), feast,
            cash: me.and_then(|m| m.money), factor: save.map_or(1.0, |s| s.factor), feeds: HashSet::new() };
        c.find_feeds();
        c.distribute();
        c
    }

    pub fn at(&self, k: Key) -> Option<&'a Island> {
        self.islands.iter().find(|i| i.id == k)
    }

    pub fn others(&self, isl: &Island) -> Vec<&'a Island> {
        self.islands.iter().filter(|o| o.id != isl.id).collect()
    }

    fn find_feeds(&mut self) {
        let mut todo = Vec::new();
        for r in self.routes {
            let down: HashSet<i64> = r.stations.iter().filter(|s| Some(s.key()) == self.main).flat_map(|s| &s.goods).filter(|x| !x.load).map(|x| x.guid).collect();
            for i in r.stations.iter().filter(|s| Some(s.key()) != self.main) {
                if let Some(isl) = self.at(i.key()) {
                    todo.extend(i.goods.iter().filter(|x| x.load && down.contains(&x.guid)).map(|x| (isl, x.guid)));
                }
            }
        }
        while let Some((i, g)) = todo.pop() {
            if self.feeds.insert((i.id, g)) {
                todo.extend(self.inputs(i, g).map(|p| (i, p)));
            }
        }
    }

    /// Does a suggestion belong to the largest city or its supply?
    pub fn is_main(&self, island: Option<Key>, g: Option<i64>) -> bool {
        island.is_some_and(|i| Some(i) == self.main || g.is_some_and(|g| self.feeds.contains(&(i, g))))
    }

    /// Can the balance bear this expense?
    pub fn bearable(&self, net: Option<f64>) -> bool {
        match (net, self.balance) {
            (Some(n), Some(b)) => n >= 0.0 || -n <= SPEND * b,
            _ => true,
        }
    }

    // ---------- Production ----------
    /// Ingredients of the factories making a good here.
    fn inputs<'b>(&'b self, isl: &'b Island, g: i64) -> impl Iterator<Item = i64> + 'b {
        isl.makers(g).flat_map(|b| self.en.gd.factories[&b].input.iter().map(|x| x.0))
    }

    /// Slowdown of the factories making this good here.
    pub fn slow<'b>(&self, isl: &'b Island, g: i64) -> Option<&'b Slow> {
        isl.makers(g).find_map(|b| isl.slow.get(&b))
    }

    /// Is the good or one of its ingredients currently slowed down?
    pub fn braked(&self, isl: &Island, g: i64) -> bool {
        self.braked_in(isl, g, &[])
    }

    fn braked_in(&self, isl: &Island, g: i64, path: &[i64]) -> bool {
        !path.contains(&g) && !isl.slow.is_empty() && (self.slow(isl, g).is_some() || self.inputs(isl, g).any(|p| self.braked_in(isl, p, &with(path, g))))
    }

    /// Seconds until the good and all its ingredients run unslowed; infinite for permanent effects.
    fn until(&self, isl: &Island, g: i64, path: &[i64]) -> f64 {
        if path.contains(&g) {
            return 0.0;
        }
        let own = self.slow(isl, g).map_or(0.0, |s| if s.perm < 1.0 { f64::INFINITY } else { s.until });
        self.inputs(isl, g).map(|p| self.until(isl, p, &with(path, g))).fold(own, f64::max)
    }

    /// Slowed ingredients whose stock runs out before the effect ends: {ingredient: (covered share, minutes until empty)}.
    pub fn scarce(&self, isl: &Island, g: i64, path: &[i64]) -> Map<(f64, f64)> {
        let mut out = Map::new();
        for p in self.inputs(isl, g) {
            let Some(q) = isl.goods.get(&p).filter(|q| q.pcon > EPS && !out.contains_key(&p) && !path.contains(&p)) else { continue };
            if self.braked(isl, p) {
                let got = self.sustain_in(isl, p, &with(path, g));
                let lasts = isl.stock(p).unwrap_or(0) as f64 / (q.pcon - got).max(1e-6);
                if got < q.pcon && lasts * 60.0 <= self.until(isl, p, &[]) {
                    out.insert(p, (got / q.pcon, lasts));
                }
            }
        }
        out
    }

    /// Production that can be sustained while slowed ingredients only arrive slowly.
    pub fn sustain(&self, isl: &Island, g: i64) -> f64 {
        self.sustain_in(isl, g, &[])
    }

    fn sustain_in(&self, isl: &Island, g: i64, path: &[i64]) -> f64 {
        let Some(e) = isl.goods.get(&g) else { return 0.0 };
        let Some(least) = self.scarce(isl, g, path).values().map(|x| e.pgen * x.0).min_by(order) else { return e.output };
        if self.slow(isl, g).is_none() && isl.stock(g).unwrap_or(0) != 0 && isl.trend(g) > -0.1 {
            return least; // the factory waits for ingredients in cycles: the average counts, not the moment
        }
        e.output.min(least)
    }

    /// Real demand: factories only count as far as their own good is needed or shipped.
    pub fn need(&self, isl: &Island, g: i64) -> f64 {
        self.need_in(isl, g, &[])
    }

    fn need_in(&self, isl: &Island, g: i64, path: &[i64]) -> f64 {
        let Some(e) = isl.goods.get(&g) else { return 0.0 };
        let (mut used, mut real) = (0.0, 0.0);
        for (&p, q) in &isl.goods {
            for (&b, &n) in &q.bld {
                let fac = &self.en.gd.factories[&b];
                let a = fac.input.iter().find(|x| x.0 == g).map_or(0.0, |x| x.1);
                if a == 0.0 {
                    continue;
                }
                let full = n as f64 * a * 60.0 / fac.cycle;
                let ships = || self.routes.iter().flat_map(|r| &r.stations).any(|s| s.key() == isl.id && s.goods.iter().any(|x| x.load && x.guid == p));
                let share = if path.contains(&p) || ships() { 1.0 } else { (self.need_in(isl, p, &with(path, g)) / (n as f64 * self.en.rate(b, p)).max(0.01)).min(1.0) };
                used += full;
                real += full * share;
            }
        }
        (e.pcon - used).max(0.0) + real
    }

    /// What the factories manage if someone takes the good: with full storage the game throttles them. Ingredients must keep up.
    fn capacity(&self, isl: &Island, g: i64, path: &[i64]) -> f64 {
        let Some(e) = isl.goods.get(&g) else { return 0.0 };
        let (output, top) = (steady(e), lasting(e));
        if !isl.full(g) || e.n == 0 || path.contains(&g) {
            return output;
        }
        let mut share = 1.0f64;
        for b in e.bld.keys() {
            let fac = &self.en.gd.factories[b];
            let per = fac.makes(g).unwrap_or(1.0);
            for &(p, a) in &fac.input {
                let used = isl.goods.get(&p).map_or(0.0, |q| q.pcon).max(top * a / per);
                share = share.min(if used != 0.0 { self.capacity(isl, p, &with(path, g)) / used } else { 1.0 });
            }
        }
        output.max(top * share)
    }

    pub fn surplus(&self, isl: &Island, g: i64) -> f64 {
        let Some(e) = isl.goods.get(&g) else { return 0.0 };
        if self.braked(isl, g) { (self.sustain(isl, g) - self.need(isl, g)).max(0.0) } else { (self.capacity(isl, g, &[]) - e.pcon).max(0.0) }
    }

    /// Surplus not yet needed by any route.
    pub fn spare(&self, isl: &Island, g: i64) -> f64 {
        (self.surplus(isl, g) - self.reserved.get(&(isl.id, g)).copied().unwrap_or(0.0)).max(0.0)
    }

    /// Permanent slowdown of a factory, also through substituted fertility; temporary effects do not count here.
    pub fn held(&self, isl: &Island, f: i64) -> f64 {
        let share = self.en.share(f, isl);
        (isl.slow.get(&f).map_or(1.0, |s| s.perm) * if share != 0.0 { share } else { 1.0 }).max(0.05)
    }

    /// Output of all existing factories of a good. The game only reports what they currently manage: calculate with full output.
    pub fn full_output(&self, isl: &Island, e: &Good, f: Option<i64>, g: i64) -> f64 {
        f.map_or(lasting(e), |f| lasting(e).max(e.n as f64 * self.en.rate(f, g) * self.held(isl, f)))
    }

    /// t/min missing even at full output of the own factories; 0 if stock or deliveries suffice.
    pub fn lack(&self, isl: &Island, g: i64) -> f64 {
        let Some(e) = isl.goods.get(&g).filter(|e| e.pcon > 0.0) else { return 0.0 };
        let (output, need) = if self.braked(isl, g) { (self.sustain(isl, g), self.need(isl, g)) } else { (e.output, e.pcon) };
        if need - output <= EPS || isl.stock(g).is_some_and(|s| s >= 15) && isl.trend(g) > -0.5 {
            return 0.0;
        }
        let f = if e.n != 0 { self.en.pick_factory(g, &isl.region, Some(isl)) } else { None };
        let gap = need - self.full_output(isl, e, f, g);
        if gap > EPS { gap } else { 0.0 }
    }

    // ---------- Distribution ----------
    /// Assigns each surplus only once, greatest benefit first. What existing routes need is deducted beforehand.
    fn distribute(&mut self) {
        // Only what the island makes itself and can spare qualifies for a route
        let mut free: HashMap<(Key, i64), f64> = self.islands.iter()
            .flat_map(|i| i.goods.iter().map(move |(&g, e)| (i, g, e.n))).map(|(i, g, n)| ((i.id, g), if n != 0 { self.surplus(i, g) } else { 0.0 })).collect();
        let mut seen = HashSet::new();
        for r in self.routes.iter().filter(|r| r.ships != 0) {
            let stops: Vec<_> = r.stations.iter().filter_map(|s| Some((self.at(s.key())?, &s.goods))).collect();
            for (a, up) in &stops {
                for (b, down) in stops.iter().filter(|x| x.0.id != a.id) {
                    for g in up.iter().filter(|x| x.load && down.iter().any(|y| !y.load && y.guid == x.guid)).map(|x| x.guid) {
                        let Some(left) = free.get_mut(&(a.id, g)).filter(|_| seen.insert((a.id, b.id, g))) else { continue };
                        let take = left.min(b.goods.get(&g).map_or(0.0, |e| (e.pcon - e.output).max(0.0)));
                        *left -= take;
                        *self.reserved.entry((a.id, g)).or_default() += take;
                    }
                }
            }
        }
        struct Ask<'b> {
            rank: ((bool, bool), f64),
            gap: f64,
            isl: &'b Island,
            good: i64,
            gain: Gain,
        }
        let mut asks = Vec::new();
        for i in self.islands {
            for &g in i.goods.keys() {
                let gap = if self.route_to(i, g).is_some() { 0.0 } else { self.lack(i, g) };
                if gap != 0.0 {
                    let gain = self.gain(i, g);
                    // Ingredients of running factories come first, then the largest city, after that the benefit per ton counts
                    let rank = ((gain.pop == 0.0 && gain.money == 0.0, Some(i.id) == self.main), value(gain.pop, gain.money) / gap);
                    asks.push(Ask { rank, gap, isl: i, good: g, gain });
                }
            }
        }
        asks.sort_by(|a, b| order(&b.rank, &a.rank));
        for Ask { gap, isl, good: g, gain, .. } in asks {
            let have = |o: &Island| free.get(&(o.id, g)).copied().unwrap_or(0.0);
            let Some(src) = first_max(self.others(isl), |o| have(o)) else { continue };
            let left = have(src);
            if left >= (WORTH * gap).max(LEAST.min(gap)) {
                let part = (left / gap).min(1.0);
                free.insert((src.id, g), left - gap * part);
                self.supply.insert((isl.id, g), Supply { src: src.id, good: g, gap, avail: left, stock: None, pop: gain.pop * part, money: gain.money * part, sev: 2, score: 0.0,
                    kind: "now", swings: self.swings(src, g) });
            }
        }
        self.free = free;
    }

    /// Does the good depend on the Nile flood or harvest time here?
    fn swings(&self, isl: &Island, g: i64) -> bool {
        let gd = &self.en.gd;
        gd.seasons.iter().flat_map(|s| &s.effects).filter_map(|x| gd.effects.get(x)).any(|x| (x.prod != 0.0 || x.flat != 0.0) && isl.makers(g).any(|b| x.targets.contains(&b)))
    }

    /// Name of an existing route bringing this good here.
    pub fn route_to(&self, isl: &Island, g: i64) -> Option<&'a str> {
        let brings = |r: &&Route| {
            let mut stops = r.stations.iter().flat_map(|s| s.goods.iter().filter(|x| x.guid == g).map(|x| (s.key(), x.load)));
            stops.clone().any(|x| x == (isl.id, false)) && stops.any(|x| x.1)
        };
        self.routes.iter().find(brings).map(|r| r.name.as_str()).filter(|n| !n.is_empty())
    }

    /// Name of a route with a ship between two islands.
    pub fn link(&self, a: &Island, b: &Island) -> Option<&'a str> {
        let calls = |r: &Route, k| r.stations.iter().any(|s| s.key() == k);
        self.routes.iter().find(|r| r.ships != 0 && calls(r, a.id) && calls(r, b.id)).map(|r| r.name.as_str()).filter(|n| !n.is_empty())
    }

    pub fn gain(&self, isl: &Island, g: i64) -> Gain {
        let mut out = Gain::default();
        for (lv, needs) in &isl.facts.needs {
            let (Some(s), Some(p)) = (needs.get(&g).filter(|s| !s.off && s.sat <= 0.95), isl.facts.pop.get(lv)) else { continue };
            if let Some(n) = self.en.gd.residences[&p.guid].need(g) {
                let lost = s.houses as f64 * (1.0 - s.sat);
                out.pop += lost * n.people();
                out.money += lost * n.money();
                out.rate = n.rate;
                out.levels.push(format!("{} {:.0} %", self.en.gd.levels[lv].name, s.sat * 100.0));
            }
        }
        out
    }

    // ---------- Effort ----------
    /// "500 Equites (du hast 406)" as long as the good is not unlocked in this province yet.
    pub fn locked(&self, isl: &Island, g: i64) -> Option<String> {
        let (lv, n) = self.en.unlocks.get(&format!("{}:{g}", isl.region))?;
        let have = self.people.as_ref()?.get(lv).copied().unwrap_or(0.0);
        let runs = isl.goods.get(&g).is_some_and(|e| e.n != 0);
        (have < *n as f64 && !runs).then(|| format!("{n} {} (du hast {have:.0})", self.en.gd.levels[lv].name))
    }

    /// Adds the factories for all ingredients the island's surplus does not cover; ext: ingredients from elsewhere in t/min.
    pub fn chain(&self, isl: &Island, f: i64, g: i64, amount: f64, builds: &mut Map<i64>, ext: &mut Map<f64>, path: &[i64]) {
        let fac = &self.en.gd.factories[&f];
        let per = fac.makes(g).unwrap_or(1.0);
        for &(p, a) in &fac.input {
            let lack = amount / per * a - self.spare(isl, p);
            if lack <= EPS || path.contains(&p) {
                continue;
            }
            match self.en.pick_factory(p, &isl.region, Some(isl)).filter(|&x| self.en.has_fertility(x, isl)) {
                None => *ext.entry(p).or_default() += lack,
                Some(x) => {
                    let boost = speed(isl.goods.get(&p)) * self.held(isl, x);
                    *builds.entry(x).or_default() += count(lack / (self.en.rate(x, p) * boost));
                    self.chain(isl, x, p, lack, builds, ext, &with(path, p));
                }
            }
        }
    }

    /// Workforce these factories need.
    pub fn labour(&self, builds: &Map<i64>) -> Map<f64> {
        let mut out = Map::new();
        for (b, &n) in builds {
            for (&w, a) in &self.en.gd.factories[b].workforce {
                *out.entry(w).or_default() += a * n as f64;
            }
        }
        out
    }

    /// What the island would have to build to deliver an additional amount t/min. None if it is not possible here.
    fn effort(&self, isl: &Island, g: i64, amount: f64) -> Option<Effort> {
        let f = self.en.pick_factory(g, &isl.region, Some(isl)).filter(|&f| self.en.has_fertility(f, isl))?;
        if self.locked(isl, g).is_some() {
            return None;
        }
        let e = isl.goods.get(&g);
        // The island's own demand counts as well, existing factories at full output
        let own = e.map_or(0.0, |e| e.pcon - self.full_output(isl, e, Some(f), g));
        let extra = amount + self.reserved.get(&(isl.id, g)).copied().unwrap_or(0.0) + own;
        if extra <= EPS {
            return None; // enough factories, they are just not running: there are separate hints for that
        }
        let (mut builds, mut ext) = (Map::new(), Map::new());
        builds.insert(f, count(extra / (self.en.rate(f, g) * speed(e) * self.held(isl, f))));
        self.chain(isl, f, g, extra, &mut builds, &mut ext, &[g]);
        let mut short = IndexMap::new();
        for (w, a) in self.labour(&builds) {
            let w = isl.workforce.get(&w).filter(|w| w.supply != 0.0)?; // otherwise the required population level does not live here
            if a - hands(w) >= 0.5 {
                short.insert(w.name.clone(), a - hands(w));
            }
        }
        Some(Effort { builds, hands: short, ext })
    }

    pub fn cheapest(&self, islands: &[&'a Island], g: i64, amount: f64) -> Option<Maker<'a>> {
        let can = islands.iter().filter_map(|&isl| Some((isl, self.effort(isl, g, amount).filter(|e| e.ext.is_empty())?)));
        let cost = |e: &Effort| (e.hands.values().sum::<f64>(), e.builds.values().sum::<i64>());
        can.min_by(|a, b| order(&cost(&a.1), &cost(&b.1))).map(|(isl, e)| Maker { isl, builds: e.builds, hands: e.hands })
    }

    /// "2 × Mühle, 1 × Bäckerei"
    pub fn list(&self, builds: &Map<i64>) -> String {
        builds.iter().map(|(b, n)| format!("{n} × {}", self.en.fname(*b))).collect::<Vec<_>>().join(", ")
    }

    // ---------- Planner ----------
    /// Demand and number of buildings per good for houses and goods in t/min.
    pub fn plan(&self, o: &Order) -> Plan {
        let gd = &self.en.gd;
        let (mut demand, mut residents): (Map<f64>, Map<f64>) = Default::default();
        for (h, &n) in &o.houses {
            let Some(res) = gd.residences.get(h).filter(|_| n > 0.0) else { continue };
            let known = o.isl.and_then(|i| i.facts.needs.get(&res.level)).filter(|_| o.unlocked_only);
            for need in &res.needs {
                if known.map_or(need.buff, |k| k.get(&need.product).is_none_or(|s| s.off)) {
                    continue;
                }
                *residents.entry(res.level).or_default() += n * need.people();
                if need.rate != 0.0 {
                    *demand.entry(need.product).or_default() += n * need.rate * o.factor;
                }
            }
        }
        for (&g, &v) in o.goods.iter().filter(|x| *x.1 > 0.0) {
            *demand.entry(g).or_default() += v;
        }
        let mut rows = Map::new();
        for (g, v) in demand {
            self.add_row(&mut rows, o, g, v, &[]);
        }
        let (mut money, mut wf) = (0.0, Map::<f64>::new());
        for r in rows.values_mut() {
            let own = o.isl.and_then(|i| i.goods.get(&r.good));
            r.have = own.map_or(0, |e| e.n);
            let Some(f) = r.factory else { continue };
            let (fac, here) = (&gd.factories[&f], o.isl.filter(|_| r.local));
            let boost = if r.local { speed(own) } else { 1.0 } * here.map_or(1.0, |i| self.held(i, f));
            let low = gd.seasons.iter().flat_map(|s| &s.effects).filter_map(|x| gd.effects.get(x)).filter(|x| x.targets.contains(&f)).map(|x| x.prod).min_by(order);
            let exact = r.demand / (self.en.rate(f, r.good) * boost);
            let need = count(exact);
            if r.local {
                money += fac.money * need as f64;
                for (&w, a) in &fac.workforce {
                    *wf.entry(w).or_default() += a * need as f64;
                }
            }
            let fertility = here.filter(|i| !self.en.has_fertility(f, i)).map_or(0, |_| fac.fertility);
            let from = o.isl.filter(|_| fac.fertility != 0 && (fertility != 0 || !r.local))
                .map_or(vec![], |i| origin::grows(self.en, self.islands, f).into_iter().filter(|x| x.id != i.id).map(|x| x.name.clone()).collect());
            r.build = Some(Build { boost, flood: low.filter(|&l| l < 0.0 && r.local).map(|l| 100.0 + l), exact, need, fertility, from, lent: here.and_then(|i| i.lent.get(&f).cloned()) });
        }
        let supply: Map<f64> = residents.iter().map(|(lv, n)| (gd.levels[lv].workforce, n * gd.levels[lv].wf_factor)).collect();
        let names: HashMap<i64, &str> = gd.levels.values().map(|l| (l.workforce, l.name.as_str())).collect();
        let kinds = crate::text::unique(supply.keys().chain(wf.keys()).copied());
        let get = |m: &Map<f64>, w| m.get(&w).copied().unwrap_or(0.0);
        let workforce = kinds.into_iter().filter_map(|w| Some(Hands { name: names.get(&w)?.to_string(), supply: get(&supply, w), demand: get(&wf, w) })).collect();
        Plan { rows: rows.into_values().collect(), residents, upkeep: money, workforce }
    }

    fn add_row(&self, rows: &mut Map<Row>, o: &Order, g: i64, amount: f64, path: &[i64]) {
        let f = self.en.pick_factory(g, o.region, o.isl).or_else(|| self.en.pick_factory(g, "", None));
        let fac = f.map(|f| &self.en.gd.factories[&f]);
        let r = rows.entry(g).or_insert_with(|| Row { good: g, factory: f, local: fac.is_some_and(|x| x.region.contains(o.region)), ..Default::default() });
        r.demand += amount;
        if let Some(fac) = fac.filter(|_| !path.contains(&g)) {
            let per = fac.makes(g).unwrap_or(1.0);
            for &(p, a) in &fac.input {
                self.add_row(rows, o, p, amount / per * a, &with(path, g));
            }
        }
    }
}

/// "15 % weniger": number without superfluous zeros, with a comma.
pub fn percent(v: f64) -> String {
    short(v).replace('.', ",")
}

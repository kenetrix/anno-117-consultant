//! Checks existing trade routes, fills empty trips and suggests new routes.
use crate::{
    engine::EPS,
    model::*,
    pipe::Cargo,
    calc::{Calc, WORTH, value},
    savegame::Key,
    text::{first_max, names, num, order, unique},
};
use indexmap::IndexMap;
use std::collections::{BTreeSet, HashSet};

/// Deliveries per leg (from, to).
type Want = IndexMap<(Key, Key), Vec<Supply>>;

pub fn span(minutes: f64) -> String {
    if minutes >= 90.0 { format!("noch etwa {} h", format!("{:.1}", minutes / 60.0).trim_end_matches(".0").replace('.', ",")) } else { format!("noch etwa {minutes:.0} min") }
}

impl Calc<'_> {
    /// Checks each route good by good and suggests cargo for empty trips as well as new routes.
    pub fn trade(&self) -> Vec<Card> {
        let mut want = Want::new();
        let mut supply: Vec<_> = self.supply.iter().collect();
        supply.sort_by(|a, b| order(&b.1.score, &a.1.score));
        for ((dst, _), x) in supply {
            want.entry((x.src, *dst)).or_default().push(x.clone());
        }
        for (dst, x) in self.materials() {
            want.entry((x.src, dst)).or_default().push(x);
        }
        // benefit of the cargo for the destination
        let worth = |k: (Key, Key)| want.get(&k).map_or((0, 0.0), |l| (l.iter().map(|x| x.sev).max().unwrap_or(0), l.iter().map(|x| x.score).sum::<f64>()));
        let (mut cards, mut linked) = (Vec::new(), HashSet::new());
        let mut routes: Vec<_> = self.routes.iter().collect();
        routes.sort_by_key(|r| r.ships == 0); // assign cargo to routes with a ship first
        for r in routes {
            cards.push(self.check(r, &want, &worth, &mut linked));
        }
        for c in cards.iter_mut().filter(|c| c.ids.len() > 2 && c.ships != 0) {
            // round trips can also load between ports they do not connect yet
            for (a, b) in pairs(&c.ids) {
                let add: Vec<Supply> = want.get(&(a, b)).filter(|_| !linked.contains(&(a, b))).into_iter().flatten().filter(|x| x.kind == "now").cloned().collect();
                if !add.is_empty() {
                    linked.insert((a, b));
                    c.legs.push(Leg { from: a, to: b, add, extra: true, ..Default::default() });
                    let w = worth((a, b));
                    (c.score, c.sev, c.main) = (c.score + w.1, c.sev.max(w.0.min(2)), c.main || Some(b) == self.main);
                }
            }
        }
        let mut fresh: IndexMap<(Key, Key), Vec<Leg>> = IndexMap::new();
        for (&(from, to), add) in want.iter().filter(|x| !linked.contains(x.0)) {
            fresh.entry((from.min(to), from.max(to))).or_default().push(Leg { from, to, add: add.clone(), ..Default::default() });
        }
        for legs in fresh.into_values() {
            let now = legs.iter().flat_map(|l| &l.add).any(|x| x.kind == "now");
            let all: Vec<(i64, f64)> = legs.iter().map(|l| worth((l.from, l.to))).collect();
            cards.push(Card { name: format!("{} – {}", self.named(legs[0].from), self.named(legs[0].to)), new: true, kind: if now { "now" } else { "stock" }, main: legs.iter().any(|l| Some(l.to) == self.main),
                score: all.iter().map(|w| w.1).sum(), sev: all.iter().map(|w| w.0).max().unwrap_or(0), legs, ..Default::default() });
        }
        self.improve(&mut cards);
        let key = |c: &Card| (c.new, c.kind == "stock", -c.sev, !c.main, -c.score);
        cards.sort_by(|a, b| order(&key(a), &key(b)));
        cards
    }

    fn named(&self, k: Key) -> &str {
        self.at(k).map_or("", |i| &i.name)
    }

    /// An existing route with notes and possible additional cargo.
    fn check(&self, r: &crate::pipe::Route, want: &Want, worth: &impl Fn((Key, Key)) -> (i64, f64), linked: &mut HashSet<(Key, Key)>) -> Card {
        let stops: Vec<(&Island, &Vec<Cargo>)> = r.stations.iter().filter_map(|s| Some((self.at(s.key())?, &s.goods))).collect();
        let cargo = |load: bool| stops.iter().flat_map(move |(i, l)| l.iter().filter(move |x| x.load == load).map(move |x| (i.id, x))).collect::<Vec<_>>();
        let (load, drop, known) = (cargo(true), cargo(false), stops.len() == r.stations.len());
        let mut notes = Vec::new();
        if r.ships == 0 {
            notes.push(Note { sev: 3, text: if r.lost != 0 { "Schiff verloren: ein neues zuweisen." } else { "Kein Schiff zugewiesen." }.into() });
        }
        if r.errors != 0 || r.warnings != 0 {
            notes.push(Note { sev: if r.errors != 0 { 3 } else { 2 }, text: "Das Spiel meldet ein Problem mit dieser Route.".into() });
        }
        let mut legs: IndexMap<(Key, Key), IndexMap<i64, (i64, i64)>> = IndexMap::new();
        for (d, x) in &drop {
            if let Some((src, _)) = load.iter().find(|(i, y)| y.guid == x.guid && i != d) {
                // the same good in several cargo slots is added up
                let e = legs.entry((*src, *d)).or_default().entry(x.guid).or_default();
                *e = (e.0 + x.amount, e.1 + 1);
            } else if known {
                notes.push(Note { sev: 2, text: format!("{} wird entladen, aber nirgends geladen.", self.en.pname(x.guid)) });
            }
        }
        if known {
            let lost = load.iter().filter(|(_, x)| !drop.iter().any(|(_, y)| y.guid == x.guid));
            notes.extend(lost.map(|(_, x)| Note { sev: 2, text: format!("{} wird geladen, aber nirgends entladen.", self.en.pname(x.guid)) }));
        }
        let ids = unique(stops.iter().map(|s| s.0.id));
        let mut ways = if ids.len() == 2 { pairs(&ids) } else { legs.keys().copied().collect() };
        ways.sort_by_key(|p| !legs.contains_key(p));
        let mut out = Vec::new();
        for (from, to) in ways {
            let goods: Vec<Load> = match (self.at(from), self.at(to)) {
                (Some(a), Some(b)) => legs.get(&(from, to)).into_iter().flatten().map(|(&g, &(amount, slots))| Load { good: g, amount, slots, ..self.cargo(a, b, g, amount) }).collect(),
                _ => vec![],
            };
            let mut add: Vec<Supply> = Vec::new();
            if !linked.contains(&(from, to)) {
                add.extend(want.get(&(from, to)).into_iter().flatten().filter(|x| !goods.iter().any(|y| y.good == x.good)).cloned());
            }
            if !add.is_empty() {
                linked.insert((from, to));
            }
            out.push(Leg { from, to, goods, add, extra: false });
        }
        let sevs = notes.iter().map(|x| x.sev).chain(out.iter().flat_map(|l| l.goods.iter().map(|g| g.sev).chain(l.add.iter().map(|x| x.sev.min(2)))));
        Card { name: r.name.clone(), route: Some(r.id), ships: r.ships, main: out.iter().any(|l| Some(l.to) == self.main), sev: sevs.max().unwrap_or(0),
            score: out.iter().filter(|l| !l.add.is_empty()).map(|l| worth((l.from, l.to)).1).sum(), ids, notes, legs: out, ..Default::default() }
    }

    /// Rates a good on an existing route.
    fn cargo(&self, src: &Island, dst: &Island, g: i64, amount: i64) -> Load {
        let (output, pcon) = dst.goods.get(&g).map_or((0.0, 0.0), |e| (e.output, e.pcon));
        let (gap, spare, stock, trend) = (pcon - output, self.surplus(src, g), dst.stock(g), dst.trend(g));
        let say = |sev, old, text| Load { sev, old, text, ..Default::default() };
        // largest stock as an approximation of the storage size
        let cap = dst.facts.stock.values().copied().max().unwrap_or(0);
        if let Some(s) = stock.filter(|&s| cap >= 50 && (dst.full(g) || s as f64 >= 0.9 * cap as f64)) {
            let rest = (gap > EPS).then(|| s as f64 / gap);
            let lasts = rest.filter(|&r| r != 0.0).map_or(String::new(), |r| format!(", reicht {}", span(r)));
            return Load { full: true, rest, ..say(2, true, format!("Ziellager fast voll ({s} t{lasts}): weniger laden")) };
        }
        if gap > EPS && spare < gap - EPS {
            if let Some((b, left)) = self.slow(src, g).and_then(|b| Some((b, b.left.filter(|&l| l != 0.0)?))) {
                return say(1, true, format!("„{}“ bremst {} noch etwa {:.0} min: nur {} von {} t/min übrig", b.name, src.name, left / 60.0, num(spare), num(gap)));
            }
            let tip = self.en.pick_factory(g, &src.region, Some(src)).map_or(String::new(), |f| format!(": dort {}", self.build_short(src, f, g, gap - spare)));
            return say(2, false, format!("{} hat nur {} von {} t/min übrig{tip}", src.name, num(spare), num(gap)));
        }
        if gap <= EPS && pcon > 0.0 {
            return say(1, false, format!("{} versorgt sich selbst: Platz für andere Waren", dst.name));
        }
        let empty = stock.is_some_and(|s| s < 5);
        if gap > EPS && (trend < -0.3 || empty) {
            let there = src.stock(g);
            if let Some(t) = there.filter(|&t| t >= amount) {
                return say(if empty { 3 } else { 2 }, true, format!("Ziel wird leerer, aber {t} t liegen bereit: mehr laden oder zweites Schiff"));
            }
            let only = there.map_or(String::new(), |t| format!(", nur {t} t im Quelllager"));
            return say(1, true, format!("reicht knapp: {} t/min übrig, {} gebraucht{only}", num(spare), num(gap)));
        }
        say(0, false, if gap > EPS { format!("passt ({} t/min gebraucht)", num(gap)) } else { "passt".into() })
    }

    /// What can be improved on existing routes, most important first.
    fn improve(&self, cards: &mut [Card]) {
        let mut ideas: Vec<&Card> = cards.iter().filter(|c| c.new && c.kind == "now").collect();
        ideas.sort_by(|a, b| order(&(-a.sev, !a.main, -a.score), &(-b.sev, !b.main, -b.score)));
        let mut ideas = ideas.into_iter();
        let mut old: Vec<(usize, &Card)> = cards.iter().enumerate().filter(|c| !c.1.new).collect();
        let all: Vec<&Card> = old.iter().map(|x| x.1).collect();
        old.sort_by(|a, b| order(&a.1.score, &b.1.score)); // a new destination first for the ships with the least to do
        let found: Vec<(usize, Vec<Tip>)> = old.into_iter().filter(|c| c.1.ships != 0).map(|(n, c)| (n, self.route_tips(c, &all, &mut ideas))).collect();
        for (n, tips) in found {
            if !tips.is_empty() {
                cards[n].sev = cards[n].sev.max(1);
            }
            cards[n].tips = tips;
        }
    }

    fn route_tips<'c>(&self, c: &Card, all: &[&Card], ideas: &mut impl Iterator<Item = &'c Card>) -> Vec<Tip> {
        fn cargo(c: &Card) -> impl Iterator<Item = (Key, Key, &Load)> {
            c.legs.iter().flat_map(|l| l.goods.iter().map(|x| (l.from, l.to, x)))
        }
        let (mut tips, mut moved) = (Vec::new(), HashSet::new());
        let stock = |k: Key, g: i64| self.at(k).and_then(|i| i.stock(g));
        let load: Vec<_> = cargo(c).collect();
        let full: Vec<_> = load.iter().copied().filter(|x| x.2.full).collect();
        for &(a, b, x) in &full {
            // does the full island take the good away from another one?
            for o in all.iter().filter(|o| o.ships != 0) {
                for (_, b2, y) in cargo(o).filter(|(a2, b2, y)| *a2 == a && *b2 != b && y.good == x.good && !y.full) {
                    if let Some(left) = stock(b2, x.good).filter(|&l| l < 15 && stock(a, x.good).unwrap_or(0) < y.amount) {
                        moved.insert((a, b, x.good));
                        tips.push(Tip { good: Some(x.good), add: false, text: format!("{} hier vorerst weglassen: {} hat {} t, {} nur {left} t. So bleibt mehr für „{}“.",
                            self.en.pname(x.good), self.named(b), stock(b, x.good).unwrap_or(0), self.named(b2), o.name) });
                    }
                }
            }
        }
        let mut more: Vec<(&Leg, Vec<&Supply>)> = c.legs.iter().map(|l| (l, l.add.iter().filter(|x| x.kind == "now").collect::<Vec<_>>())).filter(|x| !x.1.is_empty()).collect();
        let gain = |l: &[&Supply]| -> f64 { l.iter().map(|y| value(y.pop, y.money)).sum() };
        more.sort_by(|a, b| order(&gain(&b.1), &gain(&a.1)));
        for (l, now) in &more {
            let win = self.gain_sum(now.iter().map(|x| x.pop).sum(), now.iter().map(|x| x.money).sum(), 0.0).replace("Volle Versorgung bringt", "Das bringt etwa");
            let what = names(now.iter().map(|x| self.en.pname(x.good)), "und");
            tips.push(Tip { good: Some(now[0].good), add: true, text: format!("{} → {}: {what} mitladen. {}", self.named(l.from), self.named(l.to), win.trim()).trim().to_string() });
        }
        if !load.is_empty() && full.len() == load.len() && more.is_empty() {
            // if there is useful additional cargo, the ship is better off here
            let rest = full.iter().filter_map(|x| x.2.rest.filter(|&r| r != 0.0)).min_by(order).map_or(String::new(), |r| format!(", der knappste Vorrat reicht {}", span(r)));
            let then = match ideas.next() {
                Some(new) => format!("Es könnte solange die neue Route „{}“ übernehmen ({}).", new.name, names(new.legs.iter().flat_map(|l| &l.add).map(|x| self.en.pname(x.good)), "und")),
                None => "Es könnte solange pausieren oder eine andere Route verstärken.".into(),
            };
            tips.push(Tip { good: None, add: false, text: format!("Schiff hat Luft: Alle Ziellager sind fast voll{rest}. {then}") });
        } else {
            for &(_, b, x) in full.iter().filter(|(a, b, x)| !moved.contains(&(*a, *b, x.good))) {
                let less = if x.slots > 1 { format!("1 Frachtplatz statt {} genügt", x.slots) } else { "kann vorerst wegbleiben".into() };
                let rest = x.rest.filter(|&r| r != 0.0).map_or(String::new(), |r| format!(" ({})", span(r)));
                tips.push(Tip { good: Some(x.good), add: false, text: format!("{}: {less}, {} hat {} t{rest}. Der Platz wird für andere Waren frei.", self.en.pname(x.good), self.named(b), stock(b, x.good).unwrap_or(0)) });
            }
        }
        let twin = all.iter().find(|o| o.route != c.route && o.ships != 0 && c.ids.iter().all(|i| o.ids.contains(i)) && (o.ids.len() > c.ids.len() || o.name < c.name));
        if let Some(t) = twin.filter(|_| !load.is_empty() && more.is_empty() && load.iter().all(|x| x.2.sev < 3)) {
            tips.push(Tip { good: None, add: false, text: format!("Zusammenlegen: „{}“ fährt dieselben Häfen an. Ist dort Laderaum frei, spart das ein Schiff.", t.name) });
        }
        tips
    }

    /// Construction materials a full storage can spare and another island does not make itself: (destination, item).
    fn materials(&self) -> Vec<(Key, Supply)> {
        let (gd, mut out) = (&self.en.gd, Vec::new());
        for i in self.islands {
            let cost: Vec<_> = gd.factories.values().filter(|f| f.in_region(&i.region) && i.facts.pop.contains_key(&f.tier)).map(|f| &f.cost).collect();
            let cap = i.facts.stock.values().copied().max().unwrap_or(0);
            let goods: BTreeSet<i64> = cost.iter().flat_map(|c| c.keys().copied()).filter(|g| gd.products.contains_key(g)).collect();
            let makes = |o: &Island, g: i64| o.goods.get(&g).is_some_and(|e| e.n != 0);
            for g in goods {
                let own = i.stock(g).unwrap_or(0);
                let common = cost.iter().filter(|c| c.contains_key(&g)).count() as f64 >= WORTH * cost.len() as f64;
                if !common || makes(i, g) || own as f64 >= cap as f64 / 2.0 || self.route_to(i, g).is_some() {
                    continue;
                }
                let from = self.islands.iter().filter(|o| o.session == i.session && o.full(g) && makes(o, g));
                if let Some(src) = first_max(from, |o| o.stock(g)) {
                    out.push((i.id, Supply { src: src.id, good: g, gap: 0.0, avail: src.stock(g).unwrap_or(0) as f64, stock: Some(own), pop: 0.0, money: 0.0, sev: 1, score: 0.0, kind: "stock", swings: false }));
                }
            }
        }
        out
    }
}

/// All legs between different ports.
fn pairs(ids: &[Key]) -> Vec<(Key, Key)> {
    ids.iter().flat_map(|&a| ids.iter().filter(move |&&b| b != a).map(move |&b| (a, b))).collect()
}

//! Derives suggestions from the calculation.
use crate::{
    engine::{EPS, Engine, REGIONS, SOON},
    gamedata::Map,
    origin,
    model::*,
    pipe::{Live, Route},
    calc::{Calc, Gain, Order, WORTH, count, festive, hands, lasting, speed, value},
    savegame::{Good, Key, View, seconds},
    text::{first_max, names, num, order, unique},
};
use indexmap::IndexMap;
use std::{collections::HashSet, time::SystemTime};

/// The balance counts as high if at least this share of the income remains.
const HIGH: f64 = 0.2;
/// Hint about missing workforce; such suggestions are moved back in the next steps.
const HANDS: &str = "Dafür fehlen noch";

fn category(c: &str) -> &str {
    match c {
        "Food" => "Nahrung",
        "Fashion" => "Kleidung",
        "Public" => "öffentliche Gebäude",
        "Household" => "Haushalt",
        "Wonders" => "Prachtbauten",
        "Culture" => "Kultur",
        c => c,
    }
}

fn percent(v: f64) -> String {
    format!("{v:+.0} %").replace('-', "−")
}

/// Good that can be combined with others into one suggestion.
struct Part {
    good: i64,
    name: String,
    gap: f64,
    avail: f64,
    sev: i64,
    issue: bool,
    pop: f64,
    money: f64,
    score: f64,
    /// Provinces that make it and what is missing for that (imports only).
    from: Vec<String>,
    how: String,
}

#[derive(PartialEq)]
enum Bundle {
    None,
    Ship(Key),
    Import,
}

/// Building suggestion: detailed, short and upkeep.
struct Advice {
    text: String,
    todo: String,
    cost: f64,
}

/// By-products of checking the goods of an island.
struct Found {
    calm: Vec<i64>,
    /// Urgency and benefit for deliveries already planned.
    ranks: Vec<(i64, i64, f64)>,
}

impl Engine {
    /// Everything for the page.
    pub fn state(&self, live: Live, save: Option<&View>, save_error: String) -> State {
        let (mut islands, mismatch) = self.merge(&live, save);
        let mut routes = live.routes;
        if let Some(v) = save.filter(|_| !mismatch) {
            for r in &mut routes {
                r.name = crate::engine::real_name(&r.name, v.save.routes.get(&r.id).map(String::as_str).into_iter()).to_string();
            }
        }
        let view = save.filter(|_| !mismatch);
        let mut c = Calc::new(self, &islands, view, &routes);
        let mut calm = Vec::new();
        let (rec, religion) = c.recommend(&mut calm);
        let (soil, land) = match view {
            Some(_) => (islands.iter().map(|i| Some(c.soil(i))).collect(), Some(c.land())),
            None => (vec![None; islands.len()], None),
        };
        let steps = if view.is_some() { c.steps(&rec) } else { IndexMap::new() };
        let trade = c.trade();
        let (main, specialists) = (c.main, std::mem::take(&mut c.specs));
        let fx: Vec<Vec<Fx>> = islands.iter().zip(&calm).map(|(i, calm)| c.fx_notes(i, calm)).collect();
        for (((i, calm), fx), (soil, religion)) in islands.iter_mut().zip(calm).zip(fx).zip(soil.into_iter().zip(religion)) {
            (i.calm, i.fx, i.soil, i.religion) = (calm, fx, soil, religion);
            for x in &mut i.facts.incidents {
                x.name = self.gd.incidents.get(&x.id).cloned().unwrap_or_else(|| "Vorfall".into());
            }
        }
        State { now: seconds(SystemTime::now()), save_error, specialists, mismatch, land, main, islands, recommendations: rec, steps, trade, routes,
            pipe: PipeInfo { connected: live.connected, version: live.version, error: live.error, headline: live.headline, last: live.last, game: live.game },
            save: save.map(|v| {
                let (s, me) = (&v.save, v.me());
                let humans = s.humans.iter().map(|&id| Human { id, name: s.players[&id].name.clone(), islands: s.players[&id].islands.len() }).collect();
                SaveInfo { profile: s.profile.clone(), file: s.file.clone(), time: s.time, factor: s.factor, money: me.money, money_per_min: me.money_per_min, income: me.income,
                    player: v.player, how: v.how, humans }
            }) }
    }

    /// Demand plan for an island or for a province in general.
    pub fn plan(&self, state: &State, routes: &[Route], order: &Order) -> Plan {
        Calc::new(self, &state.islands, None, routes).plan(order)
    }
}

impl<'a> Calc<'a> {
    fn rec(&self, isl: &Island, sev: i64, kind: &'static str) -> Rec {
        Rec { sev, kind, island: isl.name.clone(), island_id: Some(isl.id), ..Default::default() }
    }

    fn recommend(&mut self, calm: &mut Vec<Vec<i64>>) -> (Vec<Rec>, Vec<Option<crate::gods::Religion>>) {
        let (mut rec, islands) = (Vec::new(), self.islands);
        let begun = if self.view.is_some() { islands.iter().any(|i| !i.facts.pop.is_empty()) } else { islands.iter().any(|i| !i.goods.is_empty()) };
        if let Some(first) = islands.first().filter(|_| !begun) {
            rec.extend(self.start_tip(first));
        }
        self.specs = self.find_specs();
        for isl in islands {
            let found = self.goods(isl, &mut rec);
            calm.push(found.calm);
            for (g, sev, score) in found.ranks {
                let s = &mut self.supply[&(isl.id, g)];
                (s.sev, s.score) = (sev, score);
            }
            self.workforce_tips(isl, &mut rec);
            self.population(isl, &mut rec);
            self.upgrades(isl, &mut rec);
            rec.extend(self.villa_tip(isl));
        }
        let religion = islands.iter().map(|i| self.religion(i, &mut rec)).collect();
        rec.extend(self.money_tip());
        for r in &mut rec {
            r.main = self.is_main(r.island_id, r.good);
        }
        self.balance_tip(&mut rec);
        rec.sort_by(|a, b| order(&(a.kind != "money", -a.sev, self.tier(a), -a.score), &(b.kind != "money", -b.sev, self.tier(b), -b.score)));
        (rec, religion)
    }

    // ---------- Balance ----------
    fn money_tip(&self) -> Option<Rec> {
        let me = self.view?.me();
        let base = Rec { kind: "money", label: "Bilanz".into(), score: 1e6, ..Default::default() };
        if let Some(per) = me.money_per_min.filter(|&m| m < 0.0) {
            let lasts = me.money.unwrap_or(0) as f64 / -per;
            let rest = if lasts != 0.0 { format!("Das Geld reicht noch etwa {lasts:.0} Minuten. ") } else { String::new() };
            return Some(Rec { sev: if lasts < 60.0 { 3 } else { 2 }, title: "Negative Bilanz".into(), value: format!("{per:.0} je min"), todo: "Einnahmen erhöhen oder Betriebe pausieren".into(),
                text: format!("{per:.0} Denare je Minute. {rest}Wohnhäuser ausbauen, Bedürfnisse mit Geldbonus erfüllen oder Überproduktion pausieren."), ..base });
        }
        let b = self.balance.filter(|&b| b < 0.0)?;
        Some(Rec { sev: 2, title: "Bilanz nach den Festen negativ".into(), value: format!("{b:.0} je min"), todo: "vor dem Ende der Feste Einnahmen erhöhen".into(),
            text: format!("Laufende Feste bringen gerade {:.0} Denare je Minute. Ohne sie bleiben {b:.0}.", self.feast), ..base })
    }

    /// Order for equal urgency: balance, largest city, income elsewhere, finally whatever strains the balance too much.
    fn tier(&self, r: &Rec) -> i64 {
        match r.kind {
            "money" | "start" => 0,
            _ if !self.bearable(r.net) => 3,
            _ if r.main => 1,
            _ => 2,
        }
    }

    /// If the balance is low, names the items with the largest net gain.
    fn balance_tip(&self, rec: &mut Vec<Rec>) {
        let income = self.view.and_then(|v| v.me().income).unwrap_or(0.0) - self.feast;
        let Some(balance) = self.balance.filter(|&b| income > 0.0 && b < HIGH * income) else { return };
        // what has to be unlocked first does not help now
        let mut best: Vec<(&Rec, f64)> = rec.iter().filter(|r| !r.later).filter_map(|r| Some((r, r.net.filter(|&n| n >= 1.0)?))).collect();
        best.sort_by(|a, b| order(&(-a.1, !a.0.main), &(-b.1, !b.0.main)));
        best.truncate(3);
        let parts = |r: &Rec| if r.parts.is_empty() { String::new() } else { format!(" {}", r.parts.iter().map(|&g| self.en.pname(g)).collect::<Vec<_>>().join(", ")) };
        let tips = best.iter().map(|(r, n)| format!("{}: {}, {}{} (+{n:.0} Denare/min)", r.island, r.label, r.todo, parts(r))).collect::<Vec<_>>().join("; ");
        let first = best.first().map(|(r, n)| format!("heben: zuerst {} auf {} (+{n:.0})", r.label, r.island));
        let most = if tips.is_empty() { String::new() } else { format!("Am meisten bringen: {tips}.") };
        if let Some(old) = rec.iter_mut().find(|r| r.kind == "money") {
            if !most.is_empty() {
                old.text += &format!(" {most}");
            }
        } else if let Some(todo) = first {
            let late = if self.feast >= 1.0 { " ohne die laufenden Feste" } else { "" };
            rec.push(Rec { sev: 2, kind: "money", title: "Bilanz zu niedrig".into(), label: "Bilanz".into(), value: format!("{balance:+.0} je min"), todo, score: 1e6,
                text: format!("Von {income:.0} Denaren Einnahmen je Minute bleiben{late} {balance:.0} übrig ({:.0} %), gut sind ab {:.0} %. {most}", 100.0 * balance / income, HIGH * 100.0), ..Default::default() });
        }
    }

    // ---------- Next steps ----------
    /// If everything is running, the two most useful next steps: {island or "" for all: suggestions}. A missing entry means there are still problems.
    fn steps(&self, rec: &[Rec]) -> IndexMap<String, Vec<Rec>> {
        struct Pick {
            rank: (bool, bool, f64),
            group: &'static str,
            rec: Rec,
        }
        let grow: Vec<Rec> = self.islands.iter().filter_map(|i| self.grow(i)).collect();
        let mut out = IndexMap::new();
        for at in [None].into_iter().chain(self.islands.iter().filter(|i| !i.facts.pop.is_empty()).map(|i| Some(i.id))) {
            let here: Vec<&Rec> = rec.iter().filter(|r| at.is_none() || r.island_id.is_none() || r.island_id == at).collect();
            if here.iter().any(|r| r.sev == 3 || r.issue || ["money", "workforce", "start"].contains(&r.kind)) {
                continue;
            }
            let mut picks = Vec::new();
            for r in here.iter().copied().chain(grow.iter().filter(|x| at.is_none() || x.island_id == at)) {
                let worth = if r.kind == "villa" { 40.0 } else if r.kind == "shortage" && !r.wish { 50.0 } else { r.score };
                if let Some((group, step)) = step_kind(r).filter(|_| !r.side && !r.later && worth >= 1.0 && self.bearable(r.net)) {
                    // first whatever works immediately, then worthwhile steps of the largest city, otherwise by benefit
                    picks.push(Pick { rank: (r.text.contains(HANDS), !(r.main && worth >= 20.0), -worth), group, rec: Rec { step, ..r.clone() } });
                }
            }
            picks.sort_by(|a, b| order(&a.rank, &b.rank));
            // preferably one expansion and one optimization
            let other = picks.iter().skip(1).position(|x| x.group != picks[0].group && x.rank.2 <= -5.0).map_or(1, |i| i + 1);
            let mut chosen: Vec<Rec> = picks.into_iter().enumerate().filter(|(i, _)| *i == 0 || *i == other).map(|x| x.1.rec).collect();
            if chosen.len() < 2 {
                // otherwise show what the next level still lacks
                let mut goals: Vec<&Rec> = here.into_iter().filter(|r| r.kind == "upgrade" && r.todo.starts_with("Aufstieg blockiert")).collect();
                goals.sort_by(|a, b| order(&(!a.main, -a.score), &(!b.main, -b.score)));
                chosen.extend(goals.into_iter().take(2 - chosen.len()).map(|r| Rec { step: "Nächstes Ziel", ..r.clone() }).collect::<Vec<_>>());
            }
            out.insert(at.map_or(String::new(), |k| k.to_string()), chosen);
        }
        out
    }

    /// New houses of the lowest level as far as the island's spare goods can supply them.
    fn grow(&self, isl: &Island) -> Option<Rec> {
        let gd = &self.en.gd;
        let higher: HashSet<i64> = gd.residences.values().flat_map(|r| &r.upgrades).map(|u| u.to).collect();
        let mut best: Option<Rec> = None;
        for (lv, p) in isl.facts.pop.iter().filter(|x| !higher.contains(&x.1.guid) && x.1.houses != 0) {
            let (mut room, mut money) = (Vec::new(), 0.0);
            for x in &gd.residences[&p.guid].needs {
                let Some(s) = isl.facts.needs.get(lv).and_then(|n| n.get(&x.product)).filter(|s| !s.off && s.sat >= 0.5) else { continue };
                money += x.money() * s.sat;
                if x.rate != 0.0 {
                    room.push((self.spare(isl, x.product) / (x.rate * self.factor), x.product));
                }
            }
            let Some((most, tight)) = room.into_iter().min_by(order) else { continue };
            let n = most.floor().min(30.0);
            let (pop, gain, name) = (n * p.residents / p.houses as f64, n * money, &gd.levels[lv].name);
            let score = value(pop, gain);
            if n >= 5.0 && best.as_ref().is_none_or(|b| score > b.score) {
                let next = if most < 31.0 { format!("Danach wird {} zuerst knapp. ", self.en.pname(tight)) } else { String::new() };
                best = Some(Rec { main: Some(isl.id) == self.main, label: "Wohnhäuser".into(), value: format!("{n} Häuser"), todo: format!("{n} Häuser für {name} bauen"),
                    title: format!("Platz für Wohnhäuser der {name}"), net: Some(gain), score,
                    text: format!("Die übrigen Waren versorgen {n} weitere Häuser mit. Das bringt etwa +{pop:.0} Einwohner, neue Arbeitskraft und +{gain:.0} Denare/min. {next}Baue sie in Reichweite der öffentlichen Gebäude."),
                    ..self.rec(isl, 1, "grow") });
            }
        }
        best
    }

    // ---------- Effects ----------
    /// What a festival yields and what is missing afterwards.
    fn feast_note(&self, isl: &Island, x: &Fx) -> Fx {
        let (gd, mut text) = (&self.en.gd, Vec::new());
        let f = &gd.festivals[&x.id];
        let money = isl.facts.feast.as_ref().map_or(0.0, |f| f.money);
        if money >= 1.0 {
            text.push(format!("Bringt etwa {money:.0} Denare je Minute; danach fallen sie wieder weg."));
        }
        for e in f.effects.iter().map(|e| &gd.effects[e]) {
            let who = unique(x.bld.iter().filter(|b| e.targets.contains(b)).map(|&b| self.en.fname(b)));
            if !who.is_empty() {
                text.push(format!("+{:.0} % Produktivität für {}.", e.flat, who.join(", ")));
            }
        }
        if f.fuel != 0.0 {
            text.push("Betriebe mit Kohlebedarf kommen so lange mit deutlich weniger Kohle aus.".into());
        }
        if f.trade != 0.0 {
            text.push(format!("Der Handel im Kontor bringt {:.0} % mehr Gewinn.", f.trade));
        }
        let after = isl.goods.iter().filter(|(_, e)| festive(e) && e.pcon > 0.0).map(|(g, e)| (g, e.pcon - lasting(e), e.pcon - e.pgen));
        let short: Vec<String> = after.filter(|x| x.1 > EPS && EPS >= x.2).map(|(g, d, _)| format!("{} {} t/min", self.en.pname(*g), num(d))).collect();
        if !short.is_empty() {
            text.push(format!("Danach fehlen: {}.", short.join(", ")));
        }
        Fx { name: f.name.clone(), text: text.join(" "), ..x.clone() }
    }

    fn effect_note(&self, isl: &Island, calm: &[i64], x: &Fx) -> Fx {
        let gd = &self.en.gd;
        let s = &gd.effects[&x.id];
        let what = [(s.prod, "Produktivität"), (s.flat, "Produktion"), (s.cons, "Verbrauch"), (s.wf, "Arbeitskraft")];
        let what: Vec<String> = what.iter().filter(|w| w.0 != 0.0).map(|(v, t)| format!("{} {t}", percent(*v))).collect();
        let who = if (1..=8).contains(&x.bld.len()) { unique(x.bld.iter().map(|&f| self.en.fname(f))) } else { s.used_for.clone() };
        let mut text = format!("{} für {}.", what.join(", "), who.join(", "));
        if s.prod < 0.0 && x.left.is_some_and(|l| l != 0.0 && l <= SOON) {
            // nobody consumes construction materials continuously: their ingredients do not "suffice", supply just gets slower
            let held: Vec<i64> = calm.iter().copied().filter(|&g| self.braked(isl, g)).collect();
            let uses = |p: i64, g: i64| isl.makers(p).any(|b| gd.factories[&b].input.iter().any(|x| x.0 == g));
            let idle: Vec<i64> = isl.goods.iter().filter(|x| x.1.pcon <= EPS).map(|x| *x.0).collect();
            let less = unique(held.iter().flat_map(|&g| idle.iter().filter(move |&&p| uses(p, g))).map(|&p| self.en.pname(p)));
            let calm: Vec<String> = held.iter().filter(|&&g| !idle.iter().any(|&p| uses(p, g))).map(|&g| self.en.pname(g)).collect();
            if !less.is_empty() {
                text += &format!(" {}: kommt bis dahin nur langsam nach, Vorrat einteilen.", less.join(", "));
            }
            if !calm.is_empty() {
                text += &format!(" {}: reicht trotzdem, kein Neubau nötig.", calm.join(", "));
            }
        }
        Fx { name: s.name.clone(), bad: s.prod < 0.0 || s.cons > 0.0 || s.wf < 0.0, text, ..x.clone() }
    }

    /// What the effects mean for this island and when stock is needed for the Nile flood.
    fn fx_notes(&self, isl: &Island, calm: &[i64]) -> Vec<Fx> {
        let gd = &self.en.gd;
        let mut out: Vec<Fx> = isl.fx.iter().map(|x| if x.phase { x.clone() } else if x.feast { self.feast_note(isl, x) } else { self.effect_note(isl, calm, x) }).collect();
        if let Some(phase) = out.iter().find(|x| x.phase).cloned() {
            // the effects of the volcano phase are shown in its line, not in lines of their own
            let p = &gd.volcano[&phase.id];
            let (own, mut rest): (Vec<Fx>, Vec<Fx>) = out.into_iter().partition(|x| !x.phase && !x.feast && gd.effects[&x.id].src == "volcano");
            let text = own.iter().map(|x| format!("{}: {}", x.name, x.text)).collect::<Vec<_>>().join(" ");
            for x in rest.iter_mut().filter(|x| x.phase) {
                *x = Fx { name: p.name.clone(), bad: p.step < 4, about: p.text.clone(), text: text.clone(), ..phase.clone() };
            }
            out = rest;
        }
        if let Some(w) = isl.flood_in.as_ref().filter(|w| w.left <= 3600.0) {
            let s = &gd.effects[&w.id];
            let long = gd.seasons.iter().find(|x| x.effects.contains(&w.id)).map_or(0.0, |x| x.duration) / 60.0;
            let hit: Vec<(i64, &Good, i64)> = isl.goods.iter().filter_map(|(&g, e)| Some((g, e, *e.bld.keys().find(|b| s.targets.contains(b))?))).collect();
            let stock: Vec<String> = hit.iter().filter_map(|&(g, e, f)| {
                let lack = (self.need(isl, g) - e.n as f64 * self.en.rate(f, g) * (1.0 + s.prod / 100.0)) * long;
                (lack > 1.0).then(|| format!("{} {lack:.0} t", self.en.pname(g)))
            }).collect();
            if !hit.is_empty() {
                let todo = if stock.is_empty() { "Die Produktion reicht trotzdem.".into() } else { format!("Vorrat anlegen: {}.", stock.join(", ")) };
                out.push(Fx { id: w.id, left: Some(w.left), name: s.name.clone(), bad: true, soon: true,
                    text: format!("Danach {long:.0} min lang {} Produktivität im Schwemmland. {todo}", percent(s.prod)), ..Default::default() });
            }
        }
        out
    }

    // ---------- Specialists ----------
    /// Where specialists are currently available: own ones (free or in use) and offers of the traders.
    fn find_specs(&self) -> Vec<Spec> {
        let (Some(v), gd) = (self.view, &self.en.gd) else { return vec![] };
        let mut out: Vec<Spec> = Vec::new();
        let mut add = |id: i64, at, place: String, island| {
            if gd.specialists.contains_key(&id) {
                let hits = self.islands.iter().map(|i| Hit { island: i.name.clone(), n: self.hits(id, i) }).filter(|h| h.n != 0).collect();
                out.push(Spec { id, at, place, island, hits });
            }
        };
        v.me().items.iter().for_each(|&g| add(g, "free", "weltweites Lager".into(), None));
        for i in self.islands {
            i.facts.items.iter().for_each(|&g| add(g, "free", format!("Lager von {}", i.name), Some(i.id)));
            i.used().iter().for_each(|&g| add(g, "in_use", format!("Villa auf {}", i.name), Some(i.id)));
        }
        for &(s, t, g) in v.save.offers.iter().filter(|o| self.islands.iter().any(|i| i.session == o.0 && !i.goods.is_empty())) {
            let trader = t.and_then(|t| gd.traders.get(&t)).map_or("Händler", |n| n);
            let land = gd.sessions.get(&s).cloned().unwrap_or_else(|| s.to_string());
            add(g.unwrap_or(0), "trader", format!("{trader} ({land})"), None);
        }
        out
    }

    /// How many buildings of the island a specialist affects.
    fn hits(&self, spec: i64, isl: &Island) -> i64 {
        let s = &self.en.gd.specialists[&spec];
        if s.fert != 0 && s.prod == 0.0 && s.wf == 0.0 && isl.has(s.fert) {
            return 0; // only provides a fertility the island already has
        }
        s.targets.iter().filter_map(|t| isl.facts.buildings.get(t)).sum()
    }

    /// Suitable specialists for these factories, available ones first. missing: factories lacking the fertility here.
    fn helpers(&self, isl: &Island, factories: &[i64], missing: &[i64]) -> Vec<Helper> {
        let gd = &self.en.gd;
        let here = |g: i64| self.specs.iter().find(|x| x.id == g && x.at != "in_use");
        let mut out = Vec::new();
        for (&g, s) in gd.specialists.iter().filter(|x| !isl.used().contains(x.0)) {
            let fert = s.fert != 0 && missing.iter().any(|f| s.targets.contains(f) && gd.factories[f].fertility == s.fert);
            if fert || s.prod > 0.0 && factories.iter().any(|f| s.targets.contains(f)) {
                let rank = match here(g).map(|x| x.at) {
                    Some("free") => 0,
                    Some(_) => 1,
                    None => 2,
                };
                out.push((rank, !fert, -s.prod, g));
            }
        }
        out.sort_by(order);
        // at most two that are not available right now: for orientation only
        let (near, far): (Vec<_>, Vec<_>) = out.into_iter().partition(|x| x.0 < 2);
        near.iter().take(3).chain(far.iter().take(2)).map(|x| Helper { id: x.3, at: here(x.3).map_or("", |h| h.at).into(), place: here(x.3).map_or(String::new(), |h| h.place.clone()) }).collect()
    }

    fn villa_tip(&self, isl: &Island) -> Option<Rec> {
        // without a villa only recommend where the specialist reaches the most buildings
        let villa = isl.facts.villa.as_ref();
        if villa.is_some_and(|v| v.slots <= v.items.len() as i64) {
            return None;
        }
        let best = |g| self.islands.iter().all(|i| i.facts.villa.is_none()) && first_max(self.islands, |i| self.hits(g, i)).is_some_and(|i| i.id == isl.id);
        let mut free: Vec<i64> = self.specs.iter().filter(|x| x.at == "free" && self.hits(x.id, isl) != 0 && (villa.is_some() || best(x.id))).map(|x| x.id).collect();
        free.sort_unstable();
        free.dedup();
        if free.is_empty() {
            return None;
        }
        let who: Vec<String> = free.iter().map(|g| &self.en.gd.specialists[g]).map(|s| format!("{} ({}: {})", s.name, s.used_for.join(", "), s.text)).collect();
        let none = "Auf dieser Insel steht noch keine Villa; erst dort wirken Spezialisten auf Gebäude im Umkreis. ";
        Some(Rec { label: "Spezialisten".into(), value: format!("{} frei", free.len()), title: "Spezialisten einsetzen".into(), score: 400.0 + free.len() as f64,
            todo: if villa.is_some() { "in die Villa einsetzen" } else { "Villa bauen, dann einsetzen" }.into(),
            text: format!("{}Passend: {}.", if villa.is_some() { "" } else { none }, who.join("; ")), ..self.rec(isl, 1, "villa") })
    }

    fn start_tip(&self, isl: &Island) -> Option<Rec> {
        let (&house, res) = self.en.gd.residences.iter().find(|x| x.1.region == isl.region)?;
        let plan = self.plan(&Order { houses: Map::from([(house, 20.0)]), goods: Map::new(), region: &isl.region, factor: self.factor, isl: Some(isl), unlocked_only: false });
        let need: Vec<String> = plan.rows.iter().filter(|r| r.local).filter_map(|r| Some(format!("{} × {}", r.build.as_ref()?.need, self.en.fname(r.factory?)))).collect();
        let from = if self.view.is_some() { "Der letzte Spielstand enthält noch keine Wohnhäuser. " } else { "Gerechnet mit niedrigem Verbrauch, bis der erste Spielstand da ist. " };
        Some(Rec { score: 2e6, title: "Start: erst Wohnhäuser, dann Bedürfnisse".into(), label: "Start".into(), todo: "Wohnhäuser und eine Nahrungsware bauen".into(),
            text: format!("{from}Bei voller Versorgung brauchen 20 Häuser ({}): {}. Beginne mit einer Nahrungsware und ergänze den Rest nach und nach, damit der Unterhalt klein bleibt.", res.name, need.join(", ")),
            ..self.rec(isl, 2, "start") })
    }

    // ---------- Goods ----------
    fn goods(&self, isl: &Island, rec: &mut Vec<Rec>) -> Found {
        let en = self.en;
        let mut found = Found { calm: vec![], ranks: vec![] };
        let (mut ships, mut imports): (IndexMap<Key, Vec<Part>>, Vec<Part>) = Default::default();
        for (&g, e) in &isl.goods {
            let name = en.pname(g);
            let (brake, mut output, mut need) = (self.slow(isl, g), e.output, e.pcon);
            if self.braked(isl, g) {
                (output, need) = (self.sustain(isl, g), self.need(isl, g));
                if e.pcon - e.output > EPS && EPS >= need - output {
                    found.calm.push(g); // looks like a shortage but suffices
                }
            }
            let (gap, stock, trend) = (need - output, isl.stock(g), isl.trend(g));
            if gap <= EPS || e.pcon <= 0.0 {
                if e.n != 0 && isl.full(g) && e.output - e.con > 0.5 {
                    rec.extend(self.surplus_tip(isl, g, e));
                }
                continue;
            }
            if stock.is_some_and(|s| s >= 15) && trend > -0.5 {
                continue; // imports or stock cover the gap
            }
            let fb = if e.n != 0 { en.pick_factory(g, &isl.region, Some(isl)) } else { None };
            let full = self.full_output(isl, e, fb, g);
            let lack = need - full;
            let have = stock.filter(|&s| s != 0).unwrap_or(0) as f64;
            // temporary slowdown and its time left in seconds
            let brief = brake.and_then(|b| Some((b, b.left.filter(|&l| l != 0.0)?)));
            if brief.is_some_and(|(_, left)| have != 0.0 && trend < 0.0 && lack <= EPS && have / -trend * 60.0 > left) {
                found.calm.push(g); // the stock bridges the effect
                continue;
            }
            let (mut tips, mut todo): (Vec<String>, Vec<String>) = Default::default();
            if let Some(f) = fb {
                let base = (e.n as f64 * en.rate(f, g)).max(0.01); // 100 % as in the game: without bonuses and with full fertility
                let runs = 100.0 * output / base;
                match brief.filter(|(b, _)| runs >= b.f * 100.0 - 7.0) {
                    Some((b, left)) => self.wait_tip(isl, g, f, b, left / 60.0, runs, gap, lack, &mut tips, &mut todo),
                    None if full - output > EPS.max(0.1 * full) && brake.is_none_or(|b| runs < b.f * 100.0 - 7.0) => self.idle_tip(isl, g, e, base, full, &mut tips, &mut todo),
                    None => {}
                }
            }
            let (mut bundle, mut lacking, mut cost, mut away, mut avail, mut locked, mut from) = (Bundle::None, vec![], 0.0, false, 0.0, None, vec![]);
            let route = self.route_to(isl, g);
            if lack > EPS {
                let others = self.others(isl);
                let ship = self.supply.get(&(isl.id, g));
                let src = match ship {
                    Some(s) => self.at(s.src),
                    None if route.is_some() => first_max(others.iter().copied(), |o| self.surplus(o, g)),
                    None => None,
                };
                avail = ship.map(|s| s.avail).or_else(|| Some(self.surplus(src?, g))).unwrap_or(0.0);
                let f = en.pick_factory(g, &isl.region, Some(isl));
                let enough = avail >= lack * WORTH;
                if let Some(r) = route {
                    todo.push(format!("Route „{r}“ prüfen"));
                    tips.push(format!("Die Handelsroute „{r}“ liefert diese Ware bereits, aber zu wenig."));
                } else if let Some(src) = src.filter(|_| enough) {
                    if avail >= lack * 0.7 && tips.is_empty() {
                        bundle = Bundle::Ship(src.id);
                    }
                    todo.push(format!("Route von {}", src.name));
                    tips.push(format!("Handelsroute von {} einrichten: dort sind {} t/min übrig, hier fehlen {} t/min.", src.name, num(avail), num(lack)));
                }
                locked = f.and_then(|_| self.locked(isl, g));
                if let Some(l) = locked.as_ref().filter(|_| avail < lack) {
                    if todo.is_empty() {
                        todo.push(format!("erst ab {l}"));
                    }
                    tips.push(format!("Selbst herstellen geht erst ab {l}."));
                } else if let Some(f) = f.filter(|_| avail < lack) {
                    lacking = self.infertile(isl, f, &[g]);
                    let a = self.build_tip(isl, f, g, lack - if enough { avail } else { 0.0 }, Some(e));
                    tips.push(a.text);
                    cost = a.cost;
                    if route.is_none() {
                        todo.push(a.todo);
                    }
                } else if f.is_none() && !enough {
                    let made = |r: &str| en.producers.get(&g).is_some_and(|l| l.iter().any(|x| en.gd.factories[x].in_region(r)));
                    from = REGIONS.iter().filter(|r| made(r.1)).filter_map(|r| en.gd.sessions.get(&r.0).cloned()).collect::<Vec<String>>();
                    if let Some(m) = self.cheapest(&others, g, lack) {
                        cost = en.upkeep(&m.builds);
                        todo.push(format!("auf {} herstellen", m.isl.name));
                        tips.push(format!("Die Ware ist hier nicht herstellbar. Am einfachsten ab {}: dort {} bauen, dann eine Route einrichten.", m.isl.name, self.list(&m.builds)));
                    } else {
                        away = true;
                        todo.push(self.settle(g).unwrap_or_else(|| if from.is_empty() { "beim Händler kaufen".into() } else { format!("aus {} einführen", from.join(" oder ")) }));
                        if !from.is_empty() && tips.is_empty() && !self.islands.iter().any(|o| made(&o.region) && !o.goods.is_empty()) {
                            bundle = Bundle::Import;
                        }
                        tips.push(format!("Die Ware ist hier nicht herstellbar. {}", self.obstacle(&self.islands.iter().collect::<Vec<_>>(), g)));
                    }
                }
            }
            if tips.is_empty() {
                continue;
            }
            let left = (have != 0.0 && trend < -0.1).then(|| have / -trend);
            let empty = stock.is_some_and(|s| s < 5);
            // a need that was never supplied is an opportunity, not an emergency
            let best = isl.facts.needs.values().filter_map(|n| n.get(&g)).filter(|s| !s.off).map(|s| s.sat).max_by(order);
            let wish = e.n == 0 && best.is_some_and(|b| b < 0.05) && route.is_none();
            let first_locked = locked.is_some() && todo.first().is_some_and(|d| d.starts_with("erst ab"));
            let mut sev = match left {
                _ if wish => if first_locked { 1 } else { 2 },
                _ if empty => 3,
                Some(l) if l < 15.0 => 3,
                Some(l) if l > 60.0 => 1,
                _ => 2,
            };
            let Gain { pop, money, .. } = self.gain(isl, g);
            let net = money - cost;
            if wish && sev == 2 && !self.bearable(Some(net)) && Some(isl.id) != self.main {
                sev = 1;
            }
            // ingredients and ongoing supply keep priority; new needs count by net gain
            let score = if wish { value(pop, net) / if away { 2.0 } else { 1.0 } } else { 1000.0 + gap / e.pcon.max(0.1) * 100.0 + gap };
            if lack > EPS && self.supply.contains_key(&(isl.id, g)) {
                found.ranks.push((g, sev, score));
            }
            let issue = sev > 1 && !wish;
            if bundle != Bundle::None {
                let import = bundle == Bundle::Import;
                let part = Part { good: g, name, gap: lack, avail, sev, issue, pop, money, score: if import { score } else { score.max(value(pop, money)) }, from: if import { from } else { vec![] },
                    how: if import { self.obstacle(&self.islands.iter().collect::<Vec<_>>(), g) } else { String::new() } };
                match bundle {
                    Bundle::Ship(src) => ships.entry(src).or_default().push(part),
                    _ => imports.push(part),
                }
                continue;
            }
            let state = if empty { "Lager leer. ".into() } else { left.map_or(String::new(), |l| format!("Lager reicht noch etwa {l:.0} min. ")) };
            let makes = if e.output - output <= EPS { num(output) } else { format!("gerade {}, auf Dauer nur {}", num(e.output), num(output)) };
            let todo = todo.join(" + ");
            let bld: Vec<i64> = if lack > EPS { e.bld.keys().copied().collect() } else { vec![] };
            rec.push(Rec { good: Some(g), title: format!("{name}: es fehlen {} t/min", num(gap)), label: name, value: format!("−{}", num(gap)), score, later: away || first_locked, wish, issue,
                text: format!("{state}Bedarf {}, Produktion {makes} t/min. {}{}", num(need), tips.join(" "), self.gain_sum(pop, money, cost)),
                net: (cost != 0.0 || money >= 1.0 && !away).then_some(net), side: route.is_some_and(|r| todo == format!("Route „{r}“ prüfen")), todo,
                helpers: self.helpers(isl, &bld, &lacking), ..self.rec(isl, sev, "shortage") });
        }
        for (sid, l) in ships {
            let Some(src) = self.at(sid) else { continue };
            let link = self.link(src, isl);
            let how = link.map_or_else(|| format!("Eine Handelsroute von {} einrichten. ", src.name),
                |r| format!("Auf der Route „{r}“ fährt schon ein Schiff zwischen beiden Inseln: diese Waren dort zusätzlich laden. "));
            let what: Vec<String> = l.iter().map(|x| format!("{} {} t (übrig {})", x.name, num(x.gap), num(x.avail))).collect();
            let sev = l.iter().map(|x| x.sev).max().unwrap_or(1);
            let (mut r, l) = self.bundle(isl, l, "route", format!("{} → {}", src.name, isl.name), sev, format!("{how}Benötigt je Minute: {}.", what.join(", ")));
            r.todo = if link.is_some() { "mitladen:" } else { "Route mit:" }.into();
            (r.side, r.src, r.items) = (true, Some(sid), l.iter().map(|x| RouteItem { good: x.good, gap: x.gap, avail: x.avail }).collect());
            rec.push(r);
        }
        if !imports.is_empty() {
            let what: Vec<String> = imports.iter().map(|x| format!("{} {} t/min ({})", x.name, num(x.gap), x.from.join(" oder "))).collect();
            let how: Vec<&str> = imports.iter().map(|x| x.how.as_str()).collect();
            let text = format!("Hier nicht herstellbar, und in diesen Provinzen hast du noch keine Produktion: {}. {}", what.join(", "), how.join(" "));
            let sev = if imports.iter().any(|x| x.sev == 3) { 3 } else { 1 };
            let r = self.bundle(isl, imports, "import", "Andere Provinzen".into(), sev, text).0;
            rec.push(Rec { todo: "einführen:".into(), later: true, ..r });
        }
        found
    }

    /// A temporary effect slows the factories down.
    #[allow(clippy::too_many_arguments)]
    fn wait_tip(&self, isl: &Island, g: i64, f: i64, brake: &Slow, minutes: f64, runs: f64, gap: f64, lack: f64, tips: &mut Vec<String>, todo: &mut Vec<String>) {
        let after = if lack <= EPS { " Danach reicht die Produktion wieder." } else { "" };
        tips.push(format!("Grund ist „{}“: Die Betriebe schaffen gerade nur {runs:.0} %, noch etwa {minutes:.0} min.{after}", brake.name));
        if lack > EPS {
            return;
        }
        if let Some(o) = first_max(self.others(isl), |o| self.surplus(o, g)).filter(|o| self.surplus(o, g) >= gap * 0.5) {
            todo.push(format!("bis dahin von {} holen", o.name));
            return;
        }
        todo.push(format!("noch {minutes:.0} min überbrücken"));
        if brake.f > 0.0 {
            tips.push(format!("Nur wenn du nicht warten willst: {} × {} zusätzlich.", count(gap / (self.en.rate(f, g) * brake.f.max(0.01))), self.en.fname(f)));
        }
    }

    /// The factories run slower than they could.
    #[allow(clippy::too_many_arguments)]
    fn idle_tip(&self, isl: &Island, g: i64, e: &Good, base: f64, full: f64, tips: &mut Vec<String>, todo: &mut Vec<String>) {
        let runs = e.prod.min(100.0 * e.output / base); // the reported value is an average and lags behind
        let scarce = if runs >= 90.0 * full / base { self.scarce(isl, g, &[]) } else { Map::new() };
        if !scarce.is_empty() {
            // still running well, but a slowed ingredient runs out first
            let rest = |p: i64, m: f64| isl.stock(p).filter(|&s| s != 0 && isl.trend(p) < -0.1).map_or(m, |s| s as f64 / -isl.trend(p));
            todo.push(format!("Nachschub sichern: {}", scarce.keys().map(|&p| self.en.pname(p)).collect::<Vec<_>>().join(", ")));
            let what: Vec<String> = scarce.iter().map(|(&p, x)| format!("{} (Vorrat reicht noch etwa {:.0} min)", self.en.pname(p), rest(p, x.1))).collect();
            tips.push(format!("Die Betriebe laufen mit {runs:.0} %, aber es kommt zu wenig nach: {}.", what.join(", ")));
            return;
        }
        let speed = if full <= 1.05 * base { format!("{runs:.0} %") } else { format!("{runs:.0} statt {:.0} %", 100.0 * full / base) };
        let who = if e.n == 1 { "Der Betrieb läuft".into() } else { format!("Die {} Betriebe laufen", e.n) };
        let lack = self.bottleneck(isl, e);
        if lack.is_empty() {
            todo.push(if runs < 1.0 { "steht still: prüfen".into() } else { format!("Betriebe prüfen ({speed})") });
            tips.push(format!("{who} gerade nur mit {speed}. Prüfe Felder, Arbeitskraft, Straßen, Lagerhäuser und pausierte Betriebe. Neu gebaute brauchen etwas Anlaufzeit."));
        } else {
            let lack = lack.join(" und ");
            tips.push(format!("{who} gerade nur mit {speed}, weil es an {lack} fehlt."));
            todo.push(format!("Engpass: {lack}"));
        }
    }

    /// Ingredients and workforce the factories of a good are lacking.
    fn bottleneck(&self, isl: &Island, e: &Good) -> Vec<String> {
        let mut lack = Vec::new();
        for fac in e.bld.keys().map(|b| &self.en.gd.factories[b]) {
            for &(p, _) in &fac.input {
                let short = isl.goods.get(&p).is_some_and(|q| q.pcon > q.output + EPS);
                if isl.stock(p).map_or(short, |s| s < 5) {
                    lack.push(self.en.pname(p));
                }
            }
            lack.extend(fac.workforce.keys().filter_map(|w| isl.workforce.get(w)).filter(|w| w.sat < 0.98).map(|w| format!("Arbeitskraft der {}", w.name)));
        }
        unique(lack)
    }

    fn surplus_tip(&self, isl: &Island, g: i64, e: &Good) -> Option<Rec> {
        let (&f, _) = first_max(&e.bld, |b| *b.1)?;
        let spare = if e.pgen != 0.0 { ((lasting(e) - e.pcon) / (lasting(e) / e.n as f64) + 1e-6).floor() } else { 0.0 };
        if spare < 1.0 {
            return None;
        }
        let (name, over, who, saves) = (self.en.pname(g), num(e.output - e.con), self.en.fname(f), self.en.gd.factories[&f].money * spare);
        Some(Rec { good: Some(g), title: format!("{name}: Überschuss {over} t/min"), label: name, value: format!("+{over}"), todo: format!("verkaufen oder {spare} × {who} pausieren"), score: saves, net: Some(saves),
            text: format!("Das Lager ist voll. Auf andere Inseln liefern, verkaufen oder bis zu {spare} × {who} pausieren (spart etwa {saves:.0} Denare/min)."), ..self.rec(isl, 1, "surplus") })
    }

    fn bundle(&self, isl: &Island, mut l: Vec<Part>, kind: &'static str, label: String, sev: i64, text: String) -> (Rec, Vec<Part>) {
        l.sort_by(|a, b| order(&b.score, &a.score));
        let (pop, money) = (l.iter().map(|x| x.pop).sum(), l.iter().map(|x| x.money).sum::<f64>());
        (Rec { title: label.clone(), label, value: format!("{} Ware{}", l.len(), if l.len() > 1 { "n" } else { "" }), parts: l.iter().map(|x| x.good).collect(), text: text + &self.gain_sum(pop, money, 0.0),
            score: l.iter().map(|x| x.score).sum(), net: Some(money).filter(|&m| m >= 1.0), issue: l.iter().any(|x| x.issue), ..self.rec(isl, sev, kind) }, l)
    }

    /// Income of the houses minus upkeep of the new factories.
    pub fn gain_sum(&self, pop: f64, money: f64, cost: f64) -> String {
        let mut x = Vec::new();
        if pop >= 1.0 {
            x.push(format!("+{pop:.0} Einwohner"));
        }
        if money >= 1.0 {
            x.push(format!("+{money:.0} Denare/min"));
        }
        if x.is_empty() {
            return if cost >= 1.0 { format!(" Unterhalt: {cost:.0} Denare/min.") } else { String::new() };
        }
        let net = money - cost;
        let mut out = format!(" Volle Versorgung bringt {}", x.join(" und "));
        if cost >= 1.0 {
            out += &format!(", Unterhalt {cost:.0}: netto {net:+.0} Denare/min").replace('-', "−");
        }
        out += ".";
        if let Some(b) = self.balance.filter(|_| !self.bearable(Some(net))) {
            out += &format!(" Das drückt die Bilanz ({} {b:+.0}) spürbar: erst Einnahmen erhöhen.", if self.feast >= 1.0 { "ohne Feste" } else { "jetzt" }).replace('-', "−");
        }
        out
    }

    // ---------- Building ----------
    fn build_tip(&self, isl: &Island, f: i64, g: i64, gap: f64, e: Option<&Good>) -> Advice {
        let en = self.en;
        let n = count(gap / (en.rate(f, g) * speed(e) * self.held(isl, f)));
        if !en.has_fertility(f, isl) {
            return self.elsewhere(isl, f, g, gap, n);
        }
        let (mut builds, mut ext) = (Map::from([(f, n)]), Map::new());
        self.chain(isl, f, g, gap, &mut builds, &mut ext, &[g]);
        let come: Vec<(i64, (String, String))> = ext.iter().map(|(&x, &a)| (x, self.origin(isl, x, a))).collect();
        let parts: Vec<String> = builds.iter().map(|(x, m)| format!("{m} × {}", en.fname(*x))).collect();
        let more = if parts.len() > 1 { format!(" und für die Zutaten {}", parts[1..].join(", ")) } else { String::new() };
        let mut text = format!("Baue {}{more}.", parts[0]);
        if !come.is_empty() {
            text += &format!(" Auf dieser Insel nicht herstellbar, also einführen: {}", come.iter().map(|x| x.1.1.as_str()).collect::<Vec<_>>().join(" "));
        }
        for (x, l) in builds.keys().filter_map(|x| Some((*x, isl.lent.get(x)?))) {
            let best: Vec<&str> = origin::grows(en, self.islands, x).into_iter().filter(|o| en.share(x, o) == 1.0).map(|o| o.name.as_str()).collect();
            text += &format!(" {} bringt hier nur {:.0} % Ertrag, weil „{}“ die fehlende Fruchtbarkeit ersetzt; mehr Betriebe sind eingerechnet.", en.fname(x), l.share * 100.0, l.by);
            if !best.is_empty() {
                text += &format!(" Vollen Ertrag gibt es auf {}.", names(best, "oder"));
            }
        }
        let slow: Vec<(i64, &Slow, f64)> = builds.keys().filter_map(|x| isl.slow.get(x).and_then(|s| Some((*x, s, s.left.filter(|&l| l != 0.0)?)))).collect();
        if let Some((_, s, left)) = slow.first() {
            let all: Vec<String> = slow.iter().map(|x| en.fname(x.0)).collect();
            text += &format!(" Wegen „{}“ {} {} noch etwa {:.0} min nur {:.0} %.", s.name, if slow.len() == 1 { "liefert" } else { "liefern" }, all.join(", "), left / 60.0, s.f * 100.0);
        }
        let wf = self.labour(&builds);
        let lack: Vec<String> = wf.iter().filter_map(|(k, a)| isl.workforce.get(k).map(|w| (w, a - hands(w)))).filter(|x| x.1 >= 0.5)
            .map(|(w, a)| format!("{a:.0} Arbeitskräfte der {}", w.name)).collect();
        if !lack.is_empty() {
            text += &format!(" {HANDS} {}.", lack.join(" und "));
        }
        let mut todo = format!("{} bauen", parts.join(" + "));
        if !come.is_empty() {
            todo += &format!(", {}", come.iter().map(|(x, c)| en.pname(*x) + &c.0).collect::<Vec<_>>().join(" und "));
        }
        Advice { text, todo, cost: en.upkeep(&builds) + ext.iter().map(|(&p, &a)| self.import_cost(isl, p, a)).sum::<f64>() }
    }

    /// The fertility is missing here: on which island to build instead?
    fn elsewhere(&self, isl: &Island, f: i64, g: i64, gap: f64, n: i64) -> Advice {
        let (en, others) = (self.en, self.others(isl));
        let fert = en.gd.fertilities.get(&en.gd.factories[&f].fertility).map_or("Fruchtbarkeit", |x| &x.name);
        let lack = format!("Dieser Insel fehlt „{fert}“.");
        if let Some(m) = self.cheapest(&others, g, gap) {
            let todo = format!("{} auf {}", self.list(&m.builds), m.isl.name);
            let hands: Vec<String> = m.hands.iter().map(|(w, m)| format!("{:.0} Arbeitskräfte der {w}", m.ceil())).collect();
            let hands = if hands.is_empty() { String::new() } else { format!(" {HANDS} {}.", hands.join(" und ")) };
            return Advice { text: format!("{lack} Baue {todo} und liefere per Schiff.{hands}"), todo, cost: en.upkeep(&m.builds) };
        }
        let (cost, who) = (en.upkeep(&Map::from([(f, n)])), en.fname(f));
        let ok = origin::grows(en, others.iter().copied(), f);
        if let Some(first) = ok.first() {
            let all: Vec<&str> = ok.iter().map(|o| o.name.as_str()).collect();
            return Advice { text: format!("{lack} Baue {n} × {who} auf {} und liefere per Schiff.", all.join(" oder ")), todo: format!("{n} × {who} auf {}", first.name), cost };
        }
        Advice { text: format!("{lack} {}", self.obstacle(&self.islands.iter().collect::<Vec<_>>(), g)), todo: self.settle(g).unwrap_or_else(|| format!("Insel mit „{fert}“ besiedeln")), cost }
    }

    /// Short form of the building suggestion for additional t/min.
    pub fn build_short(&self, isl: &Island, f: i64, g: i64, gap: f64) -> String {
        self.build_tip(isl, f, g, gap, isl.goods.get(&g)).todo
    }

    /// Upkeep for an imported ingredient: nothing if it is spare somewhere, otherwise the smallest expansion.
    fn import_cost(&self, isl: &Island, p: i64, amount: f64) -> f64 {
        let others = self.others(isl);
        if others.iter().any(|o| self.free.get(&(o.id, p)).copied().unwrap_or(0.0) >= amount) {
            return 0.0;
        }
        self.cheapest(&others, p, amount).map_or(0.0, |m| self.en.upkeep(&m.builds))
    }

    /// Factories of the chain that lack the fertility on this island.
    fn infertile(&self, isl: &Island, f: i64, path: &[i64]) -> Vec<i64> {
        let mut out = if self.en.has_fertility(f, isl) { vec![] } else { vec![f] };
        for &(p, _) in self.en.gd.factories[&f].input.iter().filter(|x| !path.contains(&x.0)) {
            if let Some(x) = self.en.pick_factory(p, &isl.region, Some(isl)).filter(|_| self.surplus(isl, p) == 0.0) {
                out.extend(self.infertile(isl, x, &[path, &[p]].concat()));
            }
        }
        out
    }

    // ---------- Population ----------
    fn workforce_tips(&self, isl: &Island, rec: &mut Vec<Rec>) {
        for w in isl.workforce.values().filter(|w| w.sat < 0.98 && w.supply != 0.0) {
            let missing = w.supply / w.sat.max(0.05) - w.supply;
            let p = &isl.facts.pop[&w.level];
            let per = p.residents / p.houses.max(1) as f64 * self.en.gd.levels[&w.level].wf_factor;
            if per > 0.0 {
                let houses = (missing / per).ceil();
                rec.push(Rec { label: format!("Arbeitskraft {}", w.name), value: format!("−{missing:.0}"), todo: format!("{houses} Wohnhäuser bauen"), score: 3000.0 + missing,
                    title: format!("Arbeitskraft der {} nur {:.0} %", w.name, w.sat * 100.0),
                    text: format!("Es fehlen etwa {missing:.0} Arbeitskräfte. Das sind rund {houses} weitere Wohnhäuser dieser Stufe, oder pausiere unwichtige Betriebe."),
                    ..self.rec(isl, if w.sat < 0.85 { 3 } else { 2 }, "workforce") });
            }
        }
    }

    /// Needs that are not met everywhere and have no suggestion yet.
    fn population(&self, isl: &Island, rec: &mut Vec<Rec>) {
        let (en, gd) = (self.en, &self.en.gd);
        let told = rec.iter().filter(|r| r.island_id == Some(isl.id) && ["shortage", "route", "import"].contains(&r.kind));
        let done: HashSet<i64> = told.flat_map(|r| if r.parts.is_empty() { r.good.into_iter().collect() } else { r.parts.clone() }).collect();
        for g in unique(isl.facts.needs.values().flat_map(|n| n.keys().copied())).into_iter().filter(|g| !done.contains(g)) {
            let Gain { pop, money, levels, rate } = self.gain(isl, g);
            if pop < 1.0 && money < 1.0 {
                continue;
            }
            let (mut cost, mut later) = (0.0, false);
            let (mut todo, mut how): (String, String);
            let none = levels.iter().all(|s| s.ends_with(" 0 %"));
            if !none {
                todo = if rate != 0.0 { "Verteilung prüfen" } else { "Reichweite ausbauen" }.into();
                how = if rate != 0.0 { "" } else { " Weitere Gebäude so setzen, dass alle Häuser in Reichweite liegen." }.into();
            } else if rate == 0.0 {
                todo = "bauen".into();
                how = " Noch kein Haus ist versorgt: Baue eins in Reichweite der Häuser.".into();
                // The need is a "good" of its own; its building has the same name and is in the same province
                let name = gd.products.get(&g).map(|p| &p.name);
                if let Some(s) = gd.services.values().find(|s| Some(&s.name) == name && s.region.split(';').any(|r| r == isl.region)) {
                    cost = s.money;
                    let short = self.cash.filter(|&c| s.price > c as f64);
                    if s.price != 0.0 {
                        how += &format!(" Der Bau kostet {:.0} Denare{}", s.price, short.map_or(".".into(), |c| format!(", du hast {c}.")));
                    }
                    later = short.is_some();
                }
            } else if let Some(f) = en.pick_factory(g, &isl.region, Some(isl)) {
                let used = isl.facts.needs.iter().filter_map(|(lv, n)| Some((n.get(&g).filter(|s| !s.off)?, isl.facts.pop.get(lv)?)));
                let amount = used.map(|(s, p)| s.houses as f64 * self.factor * gd.residences[&p.guid].need(g).map_or(0.0, |x| x.rate)).sum();
                let a = self.build_tip(isl, f, g, amount, None);
                (how, todo, cost) = (format!(" Diese Ware gibt es auf der Insel noch nicht. {}", a.text), a.todo, a.cost);
            } else {
                (todo, how) = ("einführen".into(), " Diese Ware gibt es auf der Insel noch nicht.".into());
            }
            let locked = if none && rate != 0.0 { self.locked(isl, g) } else { None };
            if let Some(l) = &locked {
                (todo, how) = (format!("erst ab {l}"), format!(" Die Produktion wird erst ab {l} freigeschaltet."));
            }
            let net = money - cost;
            let good = value(pop, net) >= 5.0 && (self.bearable(Some(net)) || Some(isl.id) == self.main);
            let sev = if good && locked.is_none() && !later && (pop >= 20.0 || net >= 20.0) { 2 } else { 1 };
            rec.push(Rec { good: Some(g), net: (cost != 0.0 || money >= 1.0).then_some(net), later: locked.is_some() || later, label: en.pname(g), todo,
                value: if pop >= 1.0 { format!("+{pop:.0} Einw.") } else { format!("+{money:.0} Denare") }, title: format!("Bedürfnis {} nicht überall erfüllt", en.pname(g)),
                text: format!("Versorgt: {}.{}{how}", levels.join(", "), self.gain_sum(pop, money, cost)), score: if locked.is_some() { 0.0 } else { value(pop, net) }, ..self.rec(isl, sev, "need") });
        }
    }

    fn upgrades(&self, isl: &Island, rec: &mut Vec<Rec>) {
        let gd = &self.en.gd;
        for (lv, u) in &isl.facts.upgrade {
            let (p, name) = (&isl.facts.pop[lv], &gd.levels[lv].name);
            let to: Vec<&str> = gd.residences[&p.guid].upgrades.iter().filter_map(|x| gd.residences.get(&x.to)).map(|r| gd.levels[&r.level].name.as_str()).collect();
            let to = to.join(" oder ");
            let base = |sev| Rec { label: name.clone(), ..self.rec(isl, sev, "upgrade") };
            if u.ready >= 1 {
                let (n, gain, aim) = self.rise(isl, *lv, u.ready);
                let title = |n| format!("{n} Häuser der {name} können aufsteigen");
                rec.push(if n != 0 && gain >= 1.0 {
                    Rec { net: Some(gain), value: format!("{n} Häuser"), todo: format!("{n} Häuser zu {aim} aufsteigen lassen"), title: title(n), score: gain,
                        text: format!("{} Häuser sind bereit, {n} davon verträgt die freie Arbeitskraft der {name}. Mit den Waren, die hier übrig sind, bringt das etwa +{gain:.0} Denare/min. Steige schrittweise auf und achte auf die Lager.", u.ready),
                        ..base(if gain >= 20.0 { 2 } else { 1 }) }
                } else {
                    let why = if n == 0 { format!("Arbeitskraft der {name} ist knapp, jeder Aufstieg kostet welche.") } else { "Die zusätzlichen Waren sind hier nicht übrig, mehr Geld käme erst mit ihnen.".into() };
                    Rec { value: format!("{} Häuser", u.ready), todo: format!("zu {to} aufsteigen lassen"), title: title(u.ready), score: 0.6,
                        text: format!("Alle Bedürfnisgruppen sind erfüllt, der Aufstieg zu {to} lohnt sich aber gerade nicht: {why}"), ..base(1) }
                });
            } else if !u.missing.is_empty() {
                let lack: Vec<(&str, String)> = u.missing.iter().filter(|x| *x.1 >= 0.05).map(|(c, v)| (category(c), num(*v))).collect();
                let points: Vec<String> = lack.iter().map(|(c, v)| format!("{v} {} {c}", if v == "1" { "Punkt" } else { "Punkte" })).collect();
                rec.push(Rec { todo: format!("Aufstieg blockiert: {}", lack.iter().map(|x| x.0).collect::<Vec<_>>().join(", ")), title: format!("Aufstieg der {name} blockiert"),
                    text: format!("Für {to} fehlen im Schnitt: {}.", points.join(", ")), score: 0.5, ..base(1) });
            }
        }
    }

    /// (houses, denarii/min, target level) for the best upgrade. Only counts what free workforce and spare goods allow right now.
    fn rise(&self, isl: &Island, lv: i64, ready: i64) -> (i64, f64, &'a str) {
        let gd = &self.en.gd;
        let (p, l) = (&isl.facts.pop[&lv], &gd.levels[&lv]);
        let per = p.residents / p.houses.max(1) as f64 * l.wf_factor;
        let n = isl.workforce.get(&l.workforce).filter(|_| per > 0.0).map_or(ready, |w| ready.min((hands(w) / per).floor() as i64));
        let (old, mut best) = (&gd.residences[&p.guid], (n, 0.0, ""));
        if n == 0 {
            return best;
        }
        let sat = |g| isl.facts.needs.values().filter_map(|x| x.get(&g)).filter(|s| !s.off).map(|s| s.sat).fold(0.0, f64::max);
        for new in old.upgrades.iter().filter_map(|u| gd.residences.get(&u.to)) {
            let now = |g| isl.facts.needs.get(&lv).and_then(|x| x.get(&g)).map_or(0.0, |s| s.sat);
            let mut gain = -old.needs.iter().filter(|x| new.need(x.product).is_none()).map(|x| x.money() * now(x.product)).sum::<f64>() * n as f64;
            let known = isl.facts.needs.get(&new.level);
            for x in new.needs.iter().filter(|x| !x.buff && old.need(x.product).is_none()) {
                if known.is_some_and(|k| k.get(&x.product).is_none_or(|s| s.off)) {
                    continue;
                }
                let share = if x.rate != 0.0 { (self.spare(isl, x.product) / (n as f64 * x.rate * self.factor)).min(1.0) } else { sat(x.product) };
                gain += n as f64 * x.money() * share;
            }
            if gain > best.1 {
                best = (n, gain, &gd.levels[&new.level].name);
            }
        }
        best
    }
}

/// (group, label) of a possible next step.
fn step_kind(r: &Rec) -> Option<(&'static str, &'static str)> {
    let todo = r.todo.as_str();
    Some(match r.kind {
        "shortage" if !r.wish => ("opt", "Vorsorgen"),
        "shortage" | "need" if todo.contains(" × ") => ("new", "Neue Produktion"),
        "shortage" => ("new", "Neue Versorgung"),
        "need" if todo == "einführen" => ("new", "Neue Versorgung"),
        "need" if todo == "bauen" => ("new", "Neues Gebäude"),
        "need" | "surplus" | "villa" => ("opt", "Optimierung"),
        "upgrade" if r.net.is_some_and(|n| n != 0.0) => ("opt", "Aufstieg"),
        "grow" => ("opt", "Wachstum"),
        _ => return None,
    })
}

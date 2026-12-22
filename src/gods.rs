//! Patron gods: what their blessings yield for an island and whether a change pays off.
use crate::{
    engine::EPS,
    gamedata::Map,
    model::{Island, Rec},
    calc::{Calc, percent, value},
    text::{order, thousands},
};
use serde::Serialize;

/// Devotion assumed for islands without a god.
const FIRST: i64 = 100;
/// A change only pays off if the new god yields at least this many times more ...
const BETTER: f64 = 1.5;
/// ... and at least this many denarii per minute more.
const LEAST: f64 = 5.0;

#[derive(Serialize, Clone, Debug)]
pub struct Religion {
    pub god: Option<i64>,
    pub devotion: i64,
    /// Devotion used for the calculation.
    pub at: i64,
    pub list: Vec<Blessing>,
    pub best: Option<i64>,
    pub next: Vec<Next>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Next {
    pub at: i64,
    pub text: String,
}

/// What a god yields for an island.
#[derive(Serialize, Clone, Debug)]
pub struct Blessing {
    pub god: i64,
    pub percent: f64,
    pub bld: Map<i64>,
    pub useful: Map<f64>,
    pub second: String,
    pub counted: bool,
    pub score: f64,
    pub locked: bool,
}

/// (value of the step reached, devotion of the next step)
fn step(steps: &[(i64, f64)], devotion: i64) -> (f64, Option<i64>) {
    let now = steps.iter().filter(|s| devotion >= s.0).map(|s| s.1).max_by(order).unwrap_or(0.0);
    (now, steps.iter().map(|s| s.0).find(|&at| at > devotion))
}

/// Effect of the second blessing.
struct Second {
    text: String,
    pop: f64,
    money: f64,
}

impl Calc<'_> {
    /// Factories of the island that are boosted.
    fn covered(&self, isl: &Island, god: i64) -> Map<i64> {
        let hit = &self.en.gd.gods[&god].targets;
        isl.goods.values().flat_map(|e| &e.bld).filter(|(b, n)| **n != 0 && hit.contains(b)).map(|(b, n)| (*b, *n)).collect()
    }

    /// Additional t/min per good through the production blessing.
    fn blessed(&self, bld: &Map<i64>, percent: f64) -> Map<f64> {
        let mut out = Map::new();
        for (&b, &n) in bld {
            for &(g, _) in &self.en.gd.factories[&b].out {
                *out.entry(g).or_default() += n as f64 * self.en.rate(b, g) * percent / 100.0;
            }
        }
        out
    }

    /// The part of it in t/min that is really missing: here, on routes if the storage is full, otherwise also on other islands. Own ingredients must suffice.
    fn useful(&self, isl: &Island, extra: &Map<f64>, base: &Map<f64>) -> Map<f64> {
        let mut out = Map::new();
        let get = |m: &Map<f64>, g| m.get(&g).copied().unwrap_or(0.0);
        let top = |g: i64| (isl.goods.get(&g).map_or(0.0, |e| e.pgen) - get(base, g)).max(0.0);
        for (&g, &more) in extra {
            let away = if isl.full(g) { self.reserved.get(&(isl.id, g)).copied().unwrap_or(0.0) } else {
                self.islands.iter().filter(|i| i.id != isl.id).filter_map(|i| i.goods.get(&g)).map(|e| (e.pcon - e.pgen).max(0.0)).sum()
            };
            let mut got = more.min(isl.goods.get(&g).map_or(0.0, |e| e.pcon) + away - top(g));
            for b in isl.makers(g) {
                let fac = &self.en.gd.factories[&b];
                let per = fac.makes(g).unwrap_or(1.0);
                for &(p, a) in &fac.input {
                    if let Some(q) = isl.goods.get(&p).filter(|q| !q.bld.is_empty()) {
                        got = got.min((top(p) + get(extra, p) - q.con).max(0.0) * per / a);
                    }
                }
            }
            if got > EPS {
                out.insert(g, got);
            }
        }
        out
    }

    /// Value of one ton: what houses lacking the good pay for it (residents and money), otherwise its trade price.
    fn ton(&self, g: i64) -> f64 {
        let gd = &self.en.gd;
        let mut best = gd.products.get(&g).map_or(0.0, |p| p.price as f64);
        for i in self.islands.iter().filter(|i| i.goods.get(&g).is_some_and(|e| e.pcon - e.pgen > EPS)) {
            for (lv, p) in &i.facts.pop {
                if i.facts.needs.get(lv).and_then(|n| n.get(&g)).is_none_or(|q| q.off) {
                    continue;
                }
                if let Some(n) = gd.residences[&p.guid].need(g).filter(|n| n.rate != 0.0) {
                    best = best.max(value(n.people(), n.money()) / (n.rate * self.factor));
                }
            }
        }
        best
    }

    /// Second blessing; None as long as it has no effect yet.
    fn second(&self, isl: &Island, god: i64, devotion: i64) -> Option<Second> {
        let (gd, s) = (&self.en.gd, &self.en.gd.gods[&god].second);
        let v = Some(step(&s.steps, devotion).0).filter(|&v| v != 0.0)?;
        Some(match s.kind.as_str() {
            "pop" => {
                let n: i64 = if s.homes { isl.facts.pop.values().map(|p| p.houses).sum() } else { isl.facts.buildings.iter().filter(|b| s.targets.contains(b.0)).map(|b| *b.1).sum() };
                let pop = v * s.per * n as f64;
                Second { text: format!("+{pop:.0} Einwohner"), pop, money: 0.0 }
            }
            "wf" => {
                let n = isl.workforce.values().map(|w| w.supply).sum::<f64>() * v * s.per / 100.0;
                Second { text: format!("+{n:.0} Arbeitskräfte"), pop: n, money: 0.0 }
            }
            "use" => {
                let mut worth = 0.0;
                for (lv, p) in &isl.facts.pop {
                    for x in gd.residences[&p.guid].needs.iter().filter(|x| x.rate != 0.0) {
                        let on = isl.facts.needs.get(lv).and_then(|n| n.get(&x.product)).is_some_and(|q| !q.off && q.sat > 0.5);
                        if let Some(g) = gd.products.get(&x.product).filter(|_| on) {
                            worth += p.houses as f64 * x.rate * self.factor * g.price as f64;
                        }
                    }
                }
                let cut = v * s.per.abs();
                Second { text: format!("{} % weniger Verbrauch der Häuser", percent(cut)), pop: 0.0, money: worth * cut / 100.0 }
            }
            _ => Second { text: s.text.clone(), pop: 0.0, money: 0.0 }, // effect without calculable benefit
        })
    }

    /// What a god yields for this island at this devotion.
    fn blessing(&self, isl: &Island, god: i64, devotion: i64, base: &Map<f64>) -> Blessing {
        let x = &self.en.gd.gods[&god];
        let (percent, bld) = (step(&x.prod, devotion).0, self.covered(isl, god));
        let useful = self.useful(isl, &self.blessed(&bld, percent), base);
        let second = self.second(isl, god, devotion);
        // do not count ingredients of a good twice that already counts itself
        let inside: Vec<i64> = useful.keys().flat_map(|&g| isl.makers(g)).flat_map(|b| self.en.gd.factories[&b].input.iter().map(|p| p.0)).collect();
        let mut worth: Vec<(i64, f64, f64)> = useful.iter().filter(|x| !inside.contains(x.0)).map(|(&g, &t)| (g, t, t * self.ton(g))).collect();
        worth.sort_by(|a, b| order(&b.2, &a.2));
        let (pop, extra) = second.as_ref().map_or((0.0, 0.0), |s| (s.pop, s.money));
        Blessing { god, percent, bld, score: value(pop, worth.iter().map(|w| w.2).sum::<f64>() + extra), useful: worth.into_iter().map(|w| (w.0, w.1)).collect(),
            second: second.map_or(String::new(), |s| s.text), counted: !x.second.kind.is_empty(), locked: false }
    }

    /// Compares all gods for an island and recommends worthwhile changes. Always calculated with the island's current devotion.
    pub fn religion(&self, isl: &Island, rec: &mut Vec<Rec>) -> Option<Religion> {
        let (gd, me) = (&self.en.gd, self.view?.me());
        let now = isl.facts.god.filter(|_| !isl.facts.pop.is_empty())?;
        let (god, dev) = (now.id.filter(|g| gd.gods.contains_key(g)), now.devotion);
        let at = if god.is_some() { dev.max(FIRST) } else { FIRST };
        // Calculated without the current blessing so that all gods are treated alike
        let base = god.map_or(Map::new(), |g| self.blessed(&self.covered(isl, g), step(&gd.gods[&g].prod, dev).0));
        let mut list: Vec<Blessing> = gd.gods.keys().map(|&g| Blessing { locked: me.locked.contains(&g) && Some(g) != god, ..self.blessing(isl, g, at, &base) }).collect();
        let key = |r: &Blessing| (-r.score, Some(r.god) != god, -r.bld.values().sum::<i64>());
        list.sort_by(|a, b| order(&key(a), &key(b)));
        let own = list.iter().find(|r| Some(r.god) == god);
        let old = own.map_or(0.0, |o| o.score);
        let best = list.iter().find(|r| !r.locked).filter(|b| Some(b.god) != god && b.score >= (BETTER * old).max(old + LEAST));
        let x = god.map(|g| &gd.gods[&g]);
        let next = x.into_iter().flat_map(|x| [(&x.prod, "Produktion"), (&x.second.steps, x.second.title.as_str())])
            .filter_map(|(s, t)| Some(Next { at: step(s, dev).1?, text: t.to_string() })).collect();
        if let Some(best) = best {
            let name = &gd.gods[&best.god].name;
            let goods: Vec<(i64, f64)> = best.useful.iter().filter(|x| *x.1 >= 0.1).map(|x| (*x.0, *x.1)).collect();
            let gain = [self.en.amounts(&goods), if best.counted { best.second.clone() } else { String::new() }];
            let mut text = format!("{name} bringt hier bei gleicher Verehrung: {}. ", gain.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("; "));
            if let (Some(own), Some(x)) = (own, x) {
                text += &match own.bld.values().sum::<i64>() {
                    0 => format!("{} fördert hier keinen Betrieb", x.name),
                    1 => format!("{} fördert 1 Betrieb", x.name),
                    n => format!("{} fördert {n} Betriebe", x.name),
                };
                if !own.second.is_empty() && own.counted {
                    text += &format!(" und bringt {}", own.second);
                }
                text += ". ";
                if !own.second.is_empty() && !own.counted {
                    text += &format!("Nicht eingerechnet ist „{}“: {}. ", x.second.title, own.second.trim_end_matches('.'));
                }
                if dev != 0 {
                    text += &format!("Ein Wechsel setzt die {} Verehrung der Insel auf 0; sie wächst mit dem Glauben der Insel neu. ", thousands(dev));
                }
            }
            text += "Auswählen lässt sich die Gottheit im Religionsmenü des Spiels.";
            rec.push(Rec { sev: 1, kind: "god", island: isl.name.clone(), island_id: Some(isl.id), good: Some(best.god), label: "Schutzgottheit".into(), value: name.clone(),
                title: format!("{name} als Schutzgottheit"), todo: x.map_or_else(|| format!("{name} wählen"), |x| format!("von {} zu {name} wechseln", x.name)), text,
                score: best.score - old, ..Default::default() });
        }
        let best = best.map(|b| b.god);
        Some(Religion { god, devotion: dev, at, best, next, list })
    }
}

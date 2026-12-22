//! Replaces everything personal in a savegame with invented names, for tests and screenshots.
//! Only part of builds with `--features mock`.
use crate::savegame::{Label, Save};

const ISLANDS: [&str; 4] = ["Aurelia", "Portus Novus", "Silvania", "Vinetum"];
const USER: &str = "Marcus Fictus";

/// Keeps the four largest islands of each player and renames islands, players and the game.
pub fn apply(save: &mut Save) {
    for (n, p) in save.players.values_mut().enumerate() {
        p.name = if n == 0 { USER.into() } else { format!("{USER} {}", n + 1) };
        let residents = |i: &crate::savegame::Island| i.facts.pop.values().map(|x| x.residents).sum::<f64>();
        p.islands.sort_by(|_, a, _, b| residents(b).total_cmp(&residents(a)));
        p.islands.truncate(ISLANDS.len());
        for (i, name) in p.islands.values_mut().zip(ISLANDS) {
            i.label = Label { name: name.into(), ..i.label.clone() };
        }
    }
    save.free.iter_mut().for_each(|f| f.label.name.clear());
    save.routes.values_mut().for_each(|r| *r = "Supply route".into());
    save.texts.clear();
    (save.profile, save.file) = ("Mock game".into(), "Mock.a8s".into());
}

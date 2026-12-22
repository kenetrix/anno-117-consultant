//! What the calculations return and the page displays.
use crate::{
    gamedata::Map,
    gods::Religion,
    pipe::Route,
    savegame::{Facts, Good, Key, Vacant},
};
use indexmap::IndexMap;
use serde::Serialize;

pub fn no<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Substituted fertility: yield and source.
#[derive(Serialize, Clone, Debug)]
pub struct Lent {
    pub share: f64,
    pub by: String,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Fx {
    pub id: i64,
    /// Seconds until the end.
    pub left: Option<f64>,
    pub bld: Vec<i64>,
    #[serde(skip_serializing_if = "no")]
    pub feast: bool,
    #[serde(skip_serializing_if = "no")]
    pub phase: bool,
    #[serde(skip_serializing_if = "no")]
    pub soon: bool,
    pub name: String,
    pub bad: bool,
    pub text: String,
    #[serde(skip_serializing_if = "no")]
    pub about: String,
}

/// Slowdown of a factory: now (f), permanent (perm), first and last end of temporary effects.
#[derive(Serialize, Clone, Debug)]
pub struct Slow {
    pub f: f64,
    pub perm: f64,
    pub left: Option<f64>,
    pub until: f64,
    pub name: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Flood {
    pub left: f64,
    pub id: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Workforce {
    pub name: String,
    pub supply: f64,
    pub demand: f64,
    pub level: i64,
    pub sat: f64,
}

/// Fertility of an island and the factories using it.
#[derive(Serialize, Clone, Debug)]
pub struct Soil {
    pub id: i64,
    pub share: f64,
    pub by: String,
    pub bld: Vec<i64>,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Island {
    pub id: Key,
    pub session: i64,
    pub region: String,
    pub session_name: String,
    pub live: bool,
    pub name: String,
    #[serde(flatten)]
    pub facts: Facts,
    pub goods: Map<Good>,
    pub lent: Map<Lent>,
    pub fx: Vec<Fx>,
    pub slow: Map<Slow>,
    /// Looks like a shortage but suffices.
    pub calm: Vec<i64>,
    pub flood_in: Option<Flood>,
    pub workforce: Map<Workforce>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub religion: Option<Religion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub soil: Option<Vec<Soil>>,
}

impl Island {
    /// Factories making a good here.
    pub fn makers(&self, g: i64) -> impl Iterator<Item = i64> {
        self.goods.get(&g).into_iter().flat_map(|e| e.bld.keys().copied())
    }

    pub fn stock(&self, g: i64) -> Option<i64> {
        self.facts.stock.get(&g).copied()
    }

    pub fn trend(&self, g: i64) -> f64 {
        self.facts.trend.get(&g).copied().unwrap_or(0.0)
    }

    pub fn full(&self, g: i64) -> bool {
        self.facts.full.contains(&g)
    }

    pub fn has(&self, fert: i64) -> bool {
        self.facts.fert.as_ref().is_some_and(|l| l.contains(&fert))
    }

    /// Specialists in the villa.
    pub fn used(&self) -> &[i64] {
        self.facts.villa.as_ref().map_or(&[], |v| &v.items)
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Helper {
    pub id: i64,
    #[serde(rename = "where")]
    pub at: String,
    pub place: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct RouteItem {
    pub good: i64,
    pub gap: f64,
    pub avail: f64,
}

/// A suggestion.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Rec {
    pub sev: i64,
    pub kind: &'static str,
    pub island: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub island_id: Option<Key>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub good: Option<i64>,
    pub label: String,
    pub value: String,
    #[serde(rename = "do")]
    pub todo: String,
    pub title: String,
    pub text: String,
    pub score: f64,
    /// Denarii per minute after deducting upkeep.
    pub net: Option<f64>,
    /// Only possible once something else has been reached.
    #[serde(skip_serializing_if = "no")]
    pub later: bool,
    /// Need that has never been supplied.
    #[serde(skip_serializing_if = "no")]
    pub wish: bool,
    #[serde(skip_serializing_if = "no")]
    pub issue: bool,
    #[serde(skip_serializing_if = "no")]
    pub side: bool,
    pub main: bool,
    #[serde(skip_serializing_if = "no")]
    pub step: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub helpers: Vec<Helper>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<Key>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<RouteItem>,
}

/// Where a specialist is available.
#[derive(Serialize, Clone, Debug)]
pub struct Spec {
    pub id: i64,
    #[serde(rename = "where")]
    pub at: &'static str,
    pub place: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub island: Option<Key>,
    pub hits: Vec<Hit>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Hit {
    pub island: String,
    pub n: i64,
}

/// Delivery a destination needs and a source can spare.
#[derive(Serialize, Clone, Debug)]
pub struct Supply {
    #[serde(skip)]
    pub src: Key,
    pub good: i64,
    pub gap: f64,
    pub avail: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stock: Option<i64>,
    pub pop: f64,
    pub money: f64,
    pub sev: i64,
    pub score: f64,
    /// now: ongoing demand, stock: construction materials
    pub kind: &'static str,
    pub swings: bool,
}

/// Good on an existing route.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Load {
    pub good: i64,
    pub amount: i64,
    pub slots: i64,
    pub sev: i64,
    /// Based on storage values from the savegame.
    pub old: bool,
    #[serde(skip_serializing_if = "no")]
    pub full: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<f64>,
    pub text: String,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Leg {
    pub from: Key,
    pub to: Key,
    pub goods: Vec<Load>,
    pub add: Vec<Supply>,
    #[serde(skip_serializing_if = "no")]
    pub extra: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Note {
    pub sev: i64,
    pub text: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Tip {
    pub good: Option<i64>,
    #[serde(skip_serializing_if = "no")]
    pub add: bool,
    pub text: String,
}

/// A trade route, existing or suggested.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Card {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<i64>,
    pub ships: i64,
    pub new: bool,
    #[serde(skip_serializing_if = "no")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<Key>,
    pub tips: Vec<Tip>,
    pub notes: Vec<Note>,
    pub legs: Vec<Leg>,
    pub main: bool,
    pub score: f64,
    pub sev: i64,
}

#[derive(Serialize)]
pub struct Demand {
    pub good: i64,
    pub rest: Vec<i64>,
}

/// Free island and which open wishes it fulfils.
#[derive(Serialize)]
pub struct FreeIsland {
    pub region: &'static str,
    pub wind: &'static str,
    pub name: String,
    pub fert: Vec<i64>,
    pub new: Vec<i64>,
    pub goods: Vec<Demand>,
    pub score: f64,
}

#[derive(Serialize)]
pub struct Missing {
    pub good: i64,
    pub region: &'static str,
    pub fert: Vec<i64>,
}

#[derive(Serialize)]
pub struct Land {
    pub free: Vec<FreeIsland>,
    pub missing: Vec<Missing>,
}

/// Free island as the player knows it: name only if they have discovered it.
pub struct Place<'a> {
    pub at: &'a Vacant,
    pub region: &'static str,
    pub wind: &'static str,
    pub name: String,
}

#[derive(Serialize)]
pub struct Human {
    pub id: i64,
    pub name: String,
    pub islands: usize,
}

#[derive(Serialize)]
pub struct SaveInfo {
    pub profile: String,
    pub file: String,
    pub time: f64,
    pub factor: f64,
    pub money: Option<i64>,
    pub money_per_min: Option<f64>,
    pub income: Option<f64>,
    pub player: i64,
    pub how: &'static str,
    pub humans: Vec<Human>,
}

#[derive(Serialize)]
pub struct PipeInfo {
    pub connected: bool,
    pub version: Option<i64>,
    pub error: String,
    pub headline: String,
    pub last: f64,
    pub game: &'static str,
}

#[derive(Serialize)]
pub struct State {
    pub now: f64,
    pub pipe: PipeInfo,
    pub save: Option<SaveInfo>,
    pub save_error: String,
    pub specialists: Vec<Spec>,
    pub mismatch: bool,
    pub land: Option<Land>,
    pub main: Option<Key>,
    pub islands: Vec<Island>,
    pub recommendations: Vec<Rec>,
    pub steps: IndexMap<String, Vec<Rec>>,
    pub trade: Vec<Card>,
    pub routes: Vec<Route>,
}

/// A good in the planner.
#[derive(Serialize, Default)]
pub struct Row {
    pub good: i64,
    pub demand: f64,
    pub factory: Option<i64>,
    /// Can be made in this province.
    pub local: bool,
    pub have: i64,
    #[serde(flatten)]
    pub build: Option<Build>,
}

#[derive(Serialize)]
pub struct Build {
    pub boost: f64,
    /// Output during the Nile flood in %.
    pub flood: Option<f64>,
    pub exact: f64,
    pub need: i64,
    /// Missing fertility, otherwise 0.
    pub fertility: i64,
    pub from: Vec<String>,
    pub lent: Option<Lent>,
}

#[derive(Serialize)]
pub struct Hands {
    pub name: String,
    pub supply: f64,
    pub demand: f64,
}

#[derive(Serialize)]
pub struct Plan {
    pub rows: Vec<Row>,
    pub residents: Map<f64>,
    pub upkeep: f64,
    pub workforce: Vec<Hands>,
}

//! Builds the database of recipes, needs and names from the installed game files.
use crate::{
    rda::{Archive, Res},
    text::{order, short, signed, strip_tags},
};
use indexmap::IndexMap;
use roxmltree::Node as Xml;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
    time::UNIX_EPOCH,
};

const SCHEMA: i64 = 14;
const MONEY: i64 = 1010017;
const CFG: &str = "data/base/config/export/assets.xml";
const TEXTS: &str = "data/base/config/gui/texts_german.xml";

pub type Map<V> = IndexMap<i64, V>;

#[derive(Serialize, Deserialize, Default)]
pub struct Data {
    pub schema: i64,
    pub products: Map<Product>,
    pub factories: Map<Factory>,
    pub levels: Map<Level>,
    pub residences: Map<Residence>,
    pub sessions: Map<String>,
    pub fertilities: Map<Named>,
    pub services: Map<Service>,
    pub names: Map<String>,
    pub specialists: Map<Specialist>,
    pub villas: Vec<i64>,
    pub traders: Map<String>,
    pub techs: Map<Tech>,
    pub effects: Map<Effect>,
    pub seasons: Vec<Season>,
    pub incidents: Map<String>,
    pub volcano: Map<Phase>,
    pub incident_icons: Map<Option<String>>,
    pub festivals: Map<Festival>,
    pub gods: Map<God>,
    pub stamp: (u64, u64),
}

#[derive(Serialize, Deserialize)]
pub struct Named {
    pub name: String,
    pub icon: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Product {
    pub name: String,
    pub icon: Option<String>,
    pub cat: String,
    pub region: String,
    pub price: i64,
    pub storage: String,
}

#[derive(Serialize, Deserialize)]
pub struct Service {
    pub name: String,
    pub icon: Option<String>,
    pub region: String,
    pub money: f64,
    pub price: f64,
}

#[derive(Serialize, Deserialize)]
pub struct Level {
    pub name: String,
    pub icon: Option<String>,
    pub workforce: i64,
    pub wf_factor: f64,
}

#[derive(Serialize, Deserialize)]
pub struct Need {
    pub need: i64,
    pub product: i64,
    pub rate: f64,
    pub attrs: IndexMap<String, f64>,
    pub cat: String,
    pub weight: f64,
    /// Only available through an effect.
    pub buff: bool,
}

impl Need {
    pub fn money(&self) -> f64 {
        self.attrs.get("Money").copied().unwrap_or(0.0)
    }

    pub fn people(&self) -> f64 {
        self.attrs.get("Population").copied().unwrap_or(0.0)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Upgrade {
    pub to: i64,
    pub cost: Map<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Residence {
    pub name: String,
    pub level: i64,
    pub needs: Vec<Need>,
    pub upgrades: Vec<Upgrade>,
    pub threshold: IndexMap<String, f64>,
    pub region: String,
}

impl Residence {
    pub fn need(&self, product: i64) -> Option<&Need> {
        self.needs.iter().find(|n| n.product == product)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Factory {
    pub name: String,
    pub internal: String,
    pub icon: Option<String>,
    #[serde(rename = "in")]
    pub input: Vec<(i64, f64)>,
    pub out: Vec<(i64, f64)>,
    pub cycle: f64,
    pub money: f64,
    pub workforce: Map<f64>,
    pub fertility: i64,
    pub region: String,
    pub tier: i64,
    pub template: String,
    pub cost: Map<i64>,
}

impl Factory {
    /// Amount per cycle if the factory makes this good.
    pub fn makes(&self, product: i64) -> Option<f64> {
        self.out.iter().find(|x| x.0 == product).map(|x| x.1)
    }

    pub fn in_region(&self, region: &str) -> bool {
        self.region.split(';').any(|r| r == region)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Specialist {
    pub name: String,
    pub icon: Option<String>,
    pub rarity: String,
    pub price: i64,
    pub targets: Vec<i64>,
    #[serde(rename = "for")]
    pub used_for: Vec<String>,
    pub prod: f64,
    pub wf: f64,
    pub fert: i64,
    pub share: f64,
    pub text: String,
}

/// Research that substitutes a fertility on all islands, usually at half yield.
#[derive(Serialize, Deserialize)]
pub struct Tech {
    pub fert: i64,
    pub share: f64,
    pub name: String,
    pub targets: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Effect {
    pub name: String,
    pub icon: Option<String>,
    pub src: String,
    /// Productivity in % of output, flat bonus, consumption in %, workforce in %.
    pub prod: f64,
    pub flat: f64,
    pub cons: f64,
    pub wf: f64,
    #[serde(rename = "for")]
    pub used_for: Vec<String>,
    pub targets: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Season {
    pub id: i64,
    pub duration: f64,
    pub effects: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Phase {
    pub name: String,
    pub icon: Option<String>,
    pub step: i64,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub struct Festival {
    pub name: String,
    pub icon: Option<String>,
    pub effects: Vec<i64>,
    pub money: f64,
    pub fuel: f64,
    pub trade: f64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Second {
    pub title: String,
    pub text: String,
    /// (devotion, value)
    pub steps: Vec<(i64, f64)>,
    pub kind: String,
    pub per: f64,
    pub homes: bool,
    pub targets: Vec<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct God {
    pub name: String,
    pub icon: Option<String>,
    pub targets: Vec<i64>,
    pub prod: Vec<(i64, f64)>,
    pub second: Second,
}

fn attribute(tag: &str) -> &str {
    match tag {
        "Population" => "Einwohner",
        "Money" => "Geld",
        "Happiness" => "Zufriedenheit",
        "Health" => "Gesundheit",
        "FireSafety" => "Brandschutz",
        "Belief" => "Glaube",
        "Knowledge" => "Wissen",
        "Prestige" => "Prestige",
        x => x,
    }
}

// ---------- XML access ----------
fn float_or(v: Option<&str>, d: f64) -> f64 {
    v.and_then(|s| s.trim().parse().ok()).unwrap_or(d)
}

fn float(v: Option<&str>) -> f64 {
    float_or(v, 0.0)
}

fn int(v: Option<&str>) -> i64 {
    float(v) as i64
}

fn kids<'a>(n: Xml<'a, 'a>) -> impl Iterator<Item = Xml<'a, 'a>> {
    n.children().filter(Xml::is_element)
}

fn at<'a>(n: Xml<'a, 'a>, path: &str) -> Option<Xml<'a, 'a>> {
    match path.split_once('/') {
        None => kids(n).find(|c| c.has_tag_name(path)),
        Some((first, rest)) => kids(n).filter(|c| c.has_tag_name(first)).find_map(|c| at(c, rest)),
    }
}

/// Text of an element; empty if it exists without text.
fn text<'a>(n: Xml<'a, 'a>, path: &str) -> Option<&'a str> {
    at(n, path).map(|e| e.text().unwrap_or(""))
}

fn filled<'a>(n: Xml<'a, 'a>, path: &str) -> Option<&'a str> {
    text(n, path).filter(|t| !t.is_empty())
}

fn all<'a>(n: Xml<'a, 'a>, path: &str) -> Vec<Xml<'a, 'a>> {
    match path.split_once('/') {
        None => kids(n).filter(|c| c.has_tag_name(path)).collect(),
        Some((first, rest)) => kids(n).filter(|c| c.has_tag_name(first)).flat_map(|c| all(c, rest)).collect(),
    }
}

/// Like `all`, but the first name may be at any depth.
fn deep<'a>(n: Xml<'a, 'a>, path: &str) -> Vec<Xml<'a, 'a>> {
    let (first, rest) = path.split_once('/').map_or((path, None), |(a, b)| (a, Some(b)));
    let hits = n.descendants().filter(|c| *c != n && c.has_tag_name(first));
    match rest {
        None => hits.collect(),
        Some(rest) => hits.flat_map(|c| all(c, rest)).collect(),
    }
}

fn numbers(l: Vec<Xml>) -> Vec<i64> {
    l.iter().map(|x| int(x.text())).collect()
}

struct World<'a> {
    raw: IndexMap<i64, Xml<'a, 'a>>,
    texts: HashMap<&'a str, &'a str>,
}

impl<'a> World<'a> {
    fn chain(&self, mut g: i64) -> Vec<Xml<'a, 'a>> {
        let (mut seen, mut out) = (Vec::new(), Vec::new());
        while let Some(&a) = self.raw.get(&g).filter(|_| !seen.contains(&g)) {
            seen.push(g);
            out.push(a);
            g = float_or(text(a, "BaseAssetGUID"), -1.0) as i64;
        }
        out
    }

    /// First hit along the inheritance chain.
    fn find(&self, g: i64, path: &str) -> Option<Xml<'a, 'a>> {
        let path = format!("Values/{path}");
        self.chain(g).into_iter().find_map(|a| at(a, &path).filter(|e| kids(*e).next().is_some() || !e.text().unwrap_or("").trim().is_empty()))
    }

    fn val(&self, g: i64, path: &str) -> Option<&'a str> {
        self.find(g, path)?.text().filter(|t| !t.is_empty()).map(str::trim)
    }

    fn list(&self, g: i64, path: &str) -> Vec<Xml<'a, 'a>> {
        self.find(g, path).map_or(Vec::new(), |e| kids(e).collect())
    }

    fn template(&self, g: i64) -> &'a str {
        self.chain(g).into_iter().find_map(|a| filled(a, "Template")).unwrap_or("")
    }

    fn icon(&self, g: i64) -> Option<String> {
        self.val(g, "Standard/IconFilename").map(String::from)
    }

    fn line(&self, id: Option<&str>) -> &'a str {
        self.texts.get(id.unwrap_or("")).copied().unwrap_or("")
    }

    fn name(&self, g: i64) -> String {
        match self.line(self.val(g, "Text/OasisId")) {
            "" => self.val(g, "Standard/Name").filter(|n| !n.is_empty()).map_or_else(|| g.to_string(), String::from),
            t => strip_tags(t),
        }
    }

    fn trimmed(&self, g: i64) -> String {
        self.name(g).trim().to_string()
    }

    /// (GUID, amount) from a list.
    fn items(&self, g: i64, path: &str, key: &str) -> Vec<(i64, Option<&'a str>)> {
        self.list(g, path).into_iter().map(|i| (int(text(i, key)), text(i, "Amount"))).collect()
    }

    fn money(&self, g: i64, path: &str, key: &str) -> f64 {
        self.items(g, path, key).into_iter().find(|x| x.0 == MONEY).map_or(0.0, |x| float(x.1))
    }

    fn guids(&self, g: i64, path: &str) -> Vec<i64> {
        self.list(g, path).into_iter().map(|i| int(text(i, "GUID"))).collect()
    }

    fn buffs(&self, g: i64) -> Vec<i64> {
        self.guids(g, "Effect/Buffs").into_iter().filter(|b| self.raw.contains_key(b)).collect()
    }

    /// Resolves collections into single objects.
    fn members(&self, g: i64, seen: &[i64], out: &mut BTreeSet<i64>) {
        match self.find(g, "AssetPool/AssetList") {
            None => {
                out.insert(g);
            }
            Some(e) => {
                let inner = [seen, &[g]].concat();
                for q in kids(e).map(|i| int(text(i, "Asset"))).filter(|q| !seen.contains(q)) {
                    self.members(q, &inner, out);
                }
            }
        }
    }

    /// All factories an effect applies to.
    fn targets(&self, pools: &[i64]) -> BTreeSet<i64> {
        let mut out = BTreeSet::new();
        for &p in pools {
            self.members(p, &[], &mut out);
        }
        out
    }

    fn ids(&self) -> impl Iterator<Item = i64> {
        self.raw.keys().copied()
    }
}

fn only(hit: BTreeSet<i64>, factories: &Map<Factory>) -> Vec<i64> {
    hit.into_iter().filter(|x| factories.contains_key(x)).collect()
}

// ---------- Building ----------
pub fn build(game: &Path) -> Res<Data> {
    let rda = Archive::open(&game.join("maindata").join("config.rda"))?;
    let read = |name| -> Res<String> { String::from_utf8(rda.read(name)?).map_err(|e| e.to_string()) };
    let (assets, lines) = (read(CFG)?, read(TEXTS)?);
    let parse = |s| roxmltree::Document::parse_with_options(s, roxmltree::ParsingOptions { allow_dtd: false, nodes_limit: u32::MAX });
    let assets = parse(assets.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let lines = parse(lines.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let root = assets.root_element();
    let mut w = World { raw: IndexMap::new(), texts: HashMap::new() };
    for t in lines.root_element().descendants().filter(|t| t.has_tag_name("Text")) {
        if let Some(id) = text(t, "LineId") {
            w.texts.insert(id, text(t, "Text").unwrap_or(""));
        }
    }
    for a in root.descendants().filter(|a| a.has_tag_name("Asset")) {
        if let Some(g) = filled(a, "Values/Standard/GUID").and_then(|g| g.trim().parse().ok()) {
            w.raw.insert(g, a);
        }
    }
    let fuel = deep(root, "Fuel/Products/Item").first().map(|i| (int(text(*i, "FuelProduct")), float(text(*i, "ProductionTime")) / 1000.0));
    let mut data = Data { schema: SCHEMA, ..Default::default() };
    data.names = w.texts.iter().filter(|(_, v)| !v.is_empty() && v.chars().count() < 32 && !v.contains(['{', '[']))
        .filter_map(|(k, v)| Some((k.parse().ok()?, v.to_string()))).collect();
    data.names.sort_unstable_keys();
    for g in w.ids() {
        basics(&w, g, fuel, &mut data);
    }
    specialists(&w, &mut data);
    techs(&w, &mut data);
    effects(&w, &mut data);
    gods(&w, &mut data);
    Ok(data)
}

fn basics(w: &World, g: i64, fuel: Option<(i64, f64)>, data: &mut Data) {
    let t = w.template(g);
    let own = |path| w.val(g, path).unwrap_or("").to_string();
    match t {
        "PopulationLevel" => {
            data.levels.insert(g, Level { name: w.name(g), icon: w.icon(g), workforce: int(w.val(g, "PopulationLevel/ConnectedWorkforce")),
                wf_factor: float(w.val(g, "PopulationLevel/PopulationToWorkforceFactor")) });
        }
        "ResidenceBuilding" => {
            data.residences.insert(g, residence(w, g));
        }
        "SessionModerate" | "SessionModerateRandom" | "SessionMeta" => {
            data.sessions.insert(g, w.name(g));
        }
        "Fertility" => {
            data.fertilities.insert(g, Named { name: w.name(g), icon: w.icon(g) });
        }
        "Product" => {
            data.products.insert(g, Product { name: w.name(g), icon: w.icon(g), cat: w.line(w.val(g, "Product/ProductCategory")).to_string(), region: own("Product/AssociatedRegion"),
                price: int(w.val(g, "Product/BasePrice")), storage: w.val(g, "Product/StorageLevel").unwrap_or("Area").to_string() });
        }
        _ if t.contains("Service") => {
            data.services.insert(g, Service { name: w.name(g), icon: w.icon(g), region: own("Building/AssociatedRegions"),
                money: w.money(g, "Maintenance/Maintenances", "Product"), price: w.money(g, "Cost/Costs", "Ingredient") });
        }
        _ => {}
    }
    if w.find(g, "FactoryBase/FactoryOutputs").is_none() {
        return;
    }
    let goods = |path| -> Vec<(i64, f64)> {
        w.items(g, path, "Product").into_iter().map(|(p, a)| (p, Some(float_or(a, 1.0)).filter(|&a| a != 0.0).unwrap_or(1.0))).collect()
    };
    let cycle = float_or(w.val(g, "FactoryBase/CycleTime"), 30.0);
    let mut input = goods("FactoryBase/FactoryInputs");
    if let Some((p, seconds)) = fuel.filter(|_| w.val(g, "FactoryBase/NeedsFuelInput") == Some("1")) {
        input.push((p, cycle / seconds));
    }
    let internal = own("Standard/Name");
    let mut region = own("Building/AssociatedRegions");
    if region.is_empty() {
        let known = [("Egypt", "Egyptian"), ("Greco", "Egyptian"), ("Celtic", "Celtic"), ("Roman", "Roman")];
        region = known.iter().find(|(k, _)| internal.contains(k)).map_or("", |x| x.1).into();
    }
    let mut workforce: Map<f64> = w.items(g, "Maintenance/Maintenances", "Product").into_iter().map(|(p, a)| (p, float(a))).collect();
    let money = workforce.shift_remove(&MONEY).unwrap_or(0.0);
    data.factories.insert(g, Factory { name: w.name(g), internal, icon: w.icon(g), input, out: goods("FactoryBase/FactoryOutputs"), cycle, money, workforce,
        fertility: int(w.val(g, "Factory7/NeededFertility")), region, tier: int(w.val(g, "AttributeProvider/Population")), template: t.to_string(),
        cost: w.items(g, "Cost/Costs", "Ingredient").into_iter().map(|(p, a)| (p, int(a))).filter(|x| x.1 != 0).collect() });
}

fn residence(w: &World, g: i64) -> Residence {
    let needs = w.list(g, "Residence7/NeedsList").into_iter().map(|i| {
        let n = int(text(i, "Need"));
        Need { need: n, product: int(w.val(n, "Need/NeedProduct")), rate: float(text(i, "NeedConsumptionRate")),
            attrs: w.list(n, "Need/NeedAttributes").into_iter().map(|x| (x.tag_name().name().to_string(), float(text(x, "Value")))).collect(),
            cat: w.val(n, "Need/NeedCategoryType").unwrap_or("Public").to_string(), weight: float(w.val(n, "Need/SupplyWeight")),
            buff: text(i, "IsOnlyAvailableThroughBuff") == Some("1") }
    }).collect();
    let upgrades = w.list(g, "Upgradable/PossibleUpgrades").into_iter().map(|i| Upgrade { to: int(text(i, "UpgradeGUID")),
        cost: all(i, "Cost/Item").into_iter().map(|c| (int(text(c, "Ingredient")), int(text(c, "Amount")))).collect() }).collect();
    Residence { name: w.name(g), level: int(w.val(g, "Residence7/PopulationLevel")), needs, upgrades,
        threshold: w.list(g, "Residence7/UpgradeThreshold").into_iter().map(|x| (x.tag_name().name().to_string(), float(text(x, "Value")))).collect(),
        region: w.val(g, "Building/AssociatedRegions").unwrap_or("").to_string() }
}

/// Patron gods: production blessing and second blessing with their steps.
fn gods(w: &World, data: &mut Data) {
    let plain = |id| strip_tags(w.line(id)).trim().to_string();
    for g in w.ids().filter(|&g| w.template(g) == "Patron") {
        let mut x = God { name: w.trimmed(g), icon: w.icon(g), targets: vec![], prod: vec![], second: Second::default() };
        for i in w.list(g, "Patron/LocalEffects") {
            let e = int(text(i, "GUID"));
            if !w.raw.contains_key(&e) {
                continue;
            }
            let (buffs, hit) = (w.buffs(e), w.targets(&w.guids(e, "Effect/Targets")));
            let mut steps: Vec<(i64, f64)> = all(i, "Milestones/Item").into_iter().map(|m| (int(text(m, "Devotion")), float(text(m, "BuffScaling")))).collect();
            steps.sort_by(order);
            let amount = |path| -> f64 { buffs.iter().map(|&b| float(w.val(b, path))).sum() };
            let prod = amount("FactoryUpgrade/ProductivityUpgrade/Value");
            if prod != 0.0 {
                x.targets = only(hit, &data.factories);
                x.prod = steps.into_iter().map(|(d, v)| (d, v * prod)).collect();
                continue;
            }
            let kinds = [("pop", "BuildingUpgrade/AdditionalAttributes/Population/AmountOrPercent/Value"), ("wf", "BuildingUpgrade/WorkforceModifierInPercent"),
                ("use", "ResidenceUpgrade/ConsumptionModifierInPercent")];
            let (kind, per) = kinds.into_iter().map(|(k, p)| (k, amount(p))).find(|x| x.1 != 0.0).unwrap_or(("", 0.0));
            x.second = Second { title: plain(text(i, "Title")), text: plain(text(i, "Description")), steps, kind: kind.into(), per,
                homes: hit.iter().any(|h| data.residences.contains_key(h)), targets: only(hit, &data.factories) };
        }
        data.gods.insert(g, x);
    }
}

/// Number and label of a change; nothing if it is 0.
fn upgrade<'a>(b: Xml<'a, 'a>, path: &str) -> Option<(f64, String)> {
    let e = at(b, path)?;
    let v = float(text(e, "Value").or(e.text()));
    let unit = if text(e, "Percental") == Some("1") { " %" } else { "" };
    Some((v, signed(v).replace('.', ",").replace('-', "−") + unit)).filter(|x| x.0 != 0.0)
}

/// Specialists that affect buildings in range through a villa.
fn specialists(w: &World, data: &mut Data) {
    fn members(w: &World, g: i64, seen: &[i64], out: &mut BTreeSet<i64>) {
        match w.raw.get(&g).and_then(|a| at(*a, "Values/AssetPool/AssetList")) {
            None => {
                out.insert(g);
            }
            Some(pool) => {
                let inner = [seen, &[g]].concat();
                for q in kids(pool).map(|i| int(text(i, "Asset"))).filter(|q| !seen.contains(q)) {
                    members(w, q, &inner, out);
                }
            }
        }
    }
    for (&g, &a) in &w.raw {
        let Some(v) = at(a, "Values") else { continue };
        if at(v, "Villa").is_some() {
            data.villas.push(g);
        }
        if at(v, "Trader").is_some() {
            data.traders.insert(g, w.name(g));
        }
        if !["Item", "ItemWithBoost"].contains(&w.template(g)) || w.val(g, "Effect/EffectScope") != Some("Radius") {
            continue;
        }
        let pools = w.guids(g, "Effect/Targets");
        let mut targets = BTreeSet::new();
        for &p in &pools {
            members(w, p, &[], &mut targets);
        }
        let mut s = Specialist { name: w.trimmed(g), icon: w.icon(g), rarity: w.val(g, "Item/Rarity").unwrap_or("Common").into(), price: int(w.val(g, "Item/TradePrice")),
            targets: targets.into_iter().collect(), used_for: pools.iter().map(|&p| w.name(p)).collect(), prod: 0.0, wf: 0.0, fert: 0, share: 1.0, text: String::new() };
        let mut says: Vec<String> = Vec::new();
        for b in w.buffs(g).into_iter().map(|b| w.raw[&b]).filter(|b| text(*b, "Template") == Some("BuildingBuff")) {
            let b = at(b, "Values").unwrap_or(b);
            if let Some((p, t)) = upgrade(b, "FactoryUpgrade/ProductivityUpgrade") {
                s.prod += p;
                says.push(format!("{} % Produktivität", t.trim_end_matches(" %")));
            }
            if let Some((p, t)) = upgrade(b, "MaintenanceUpgrade/WorkforceMaintenanceFactorUpgrade") {
                s.wf += p;
                says.push(format!("{t} benötigte Arbeitskraft"));
            }
            if let Some((_, t)) = upgrade(b, "MaintenanceUpgrade/MaintenanceFactorUpgrade") {
                says.push(format!("{t} Unterhalt"));
            }
            if let Some((_, t)) = upgrade(b, "BuildingUpgrade/WorkforceModifierInPercent") {
                says.push(format!("{t} % Arbeitskraft aus Wohnhäusern"));
            }
            if let Some(f) = at(b, "FactoryUpgrade") {
                let fert = int(text(f, "AddedFertility"));
                if fert != 0 {
                    s.fert = fert;
                    s.share = float_or(text(f, "FertilityPercent"), 100.0) / 100.0;
                    says.push(format!("Anbau auch ohne „{}“{}", w.name(fert), filled(f, "FertilityPercent").map_or(String::new(), |p| format!(" (mit {p} % Ertrag)"))));
                }
                for o in all(f, "AdditionalOutput/Item") {
                    let (n, every) = (float_or(text(o, "Amount"), 1.0), float_or(text(o, "AdditionalOutputCycle"), 1.0) as i64);
                    let same = text(o, "ForceProductSameAsFactoryOutput") == Some("1");
                    if same {
                        s.prod += 100.0 * n / every.max(1) as f64;
                    }
                    let what = if same { "die eigene Ware".into() } else { w.name(int(text(o, "Product"))) };
                    says.push(format!("alle {every} Durchläufe {} × {what} zusätzlich", short(n)));
                }
                for o in all(f, "ReplaceInputs/Item") {
                    says.push(format!("{} statt {} als Zutat", w.name(int(text(o, "NewInput"))), w.name(int(text(o, "OldInput")))));
                }
            }
            let [old, new] = ["OldWorkforce", "NewWorkforce"].map(|k| int(text(b, &format!("MaintenanceUpgrade/ReplaceWorkforce/{k}"))));
            if new != 0 {
                says.push(format!("{} statt {}", w.name(new), w.name(old)));
            }
            if let Some(r) = at(b, "ResidenceUpgrade/NeedProvidedNeedAttributes") {
                let what: Vec<String> = all(r, "ChangeNeedAttributesOf/Item").into_iter().map(|i| w.name(int(text(i, "ProvidedProduct")))).collect();
                let add: Vec<String> = at(r, "AdditionalNeedAttributes").into_iter().flat_map(kids).filter_map(|x| {
                    let v = filled(x, "AmountOrPercent/Value")?;
                    Some(format!("{} {}", signed(float(Some(v))), attribute(x.tag_name().name())))
                }).collect();
                if !add.is_empty() {
                    says.push(format!("{}: {} je versorgtem Haus", what.join(", "), add.join(", ")));
                }
            }
            for x in at(b, "BuildingUpgrade/AdditionalAttributes").into_iter().flat_map(kids) {
                if let Some(v) = filled(x, "AmountOrPercent/Value") {
                    let unit = if text(x, "AmountOrPercent/Percental") == Some("1") { " %" } else { "" };
                    says.push(format!("{}{unit} {}", signed(float(Some(v))), attribute(x.tag_name().name())));
                }
            }
            if filled(b, "BuildingUpgrade/AdditionalFunctionalEffect").is_some() {
                says.push("Zusatzeffekt (siehe Spiel)".into());
            }
        }
        if !says.is_empty() {
            let quoted = says.iter().any(|x| x.contains('“'));
            s.text = says.join(", ");
            if !quoted {
                s.text = commas(&s.text).replace('-', "−");
            }
            data.specialists.insert(g, s);
        }
    }
}

/// Decimal points between digits become commas.
fn commas(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    c.iter().enumerate().map(|(i, &x)| if x == '.' && i > 0 && c[i - 1].is_ascii_digit() && c.get(i + 1).is_some_and(char::is_ascii_digit) { ',' } else { x }).collect()
}

fn techs(w: &World, data: &mut Data) {
    let kinds = [("AreaBuff/AddedAreaFertility", "AreaBuff/AreaFertilityPercent"), ("FactoryUpgrade/AddedFertility", "FactoryUpgrade/FertilityPercent")];
    for g in w.ids() {
        if w.template(g) != "Effect" || !["AreasInMeta", "ObjectsInMeta"].contains(&w.val(g, "Effect/EffectScope").unwrap_or("")) {
            continue;
        }
        for b in w.buffs(g) {
            for (fert, share) in kinds {
                let fert = int(w.val(b, fert));
                if fert != 0 {
                    let targets = only(w.targets(&w.guids(g, "Effect/Targets")), &data.factories);
                    data.techs.insert(g, Tech { fert, share: float_or(w.val(b, share), 100.0) / 100.0, name: w.trimmed(g), targets });
                }
            }
        }
    }
}

/// Effects on whole islands, provinces or the empire, plus seasons, volcano phases, incidents and festivals.
fn effects(w: &World, data: &mut Data) {
    let change = |b: i64| -> [f64; 4] {
        let p = w.find(b, "FactoryUpgrade/ProductivityUpgrade");
        let v = p.map_or(0.0, |p| float(text(p, "Value")));
        let pct = p.is_some_and(|p| text(p, "Percental") == Some("1"));
        let extra: f64 = w.list(b, "FactoryUpgrade/AdditionalOutput").into_iter().filter(|o| text(*o, "ForceProductSameAsFactoryOutput") == Some("1"))
            .map(|o| 100.0 * float_or(text(o, "Amount"), 1.0) / (float_or(text(o, "AdditionalOutputCycle"), 1.0) as i64).max(1) as f64).sum();
        [if pct { v } else { 0.0 }, if pct { 0.0 } else { v } + extra, float(w.val(b, "ResidenceUpgrade/ConsumptionModifierInPercent")),
            float(w.val(b, "BuildingUpgrade/WorkforceModifierInPercent"))]
    };
    let info = |g: i64| w.line(w.val(g, "Standard/InfoDescription")).trim();
    let (mut source, mut phases): (HashMap<i64, &str>, Vec<(i64, Vec<i64>)>) = Default::default();
    let mut locked = HashSet::new();
    for (&g, &a) in &w.raw {
        let t = w.template(g);
        if t == "VolcanoEruptionManagerBalancing" {
            locked.extend(deep(a, "EffectConfigurations/Item").into_iter().filter(|i| at(*i, "RequiresUnlock").is_some()).flat_map(|i| numbers(all(i, "EffectGuid"))));
        } else if t == "Season" {
            let e = numbers(deep(a, "SeasonEffectAsset"));
            source.extend(e.iter().map(|&x| (x, "season")));
            data.seasons.push(Season { id: g, duration: float(w.val(g, "Season/SeasonDuration")) / 1000.0, effects: e });
        } else if t == "VolcanoPhase" {
            let e = numbers(deep(a, "Buffs/Item/Buff"));
            source.extend(e.iter().map(|&x| (x, "volcano")));
            phases.push((g, e));
        } else if t.ends_with("Incident") {
            data.incidents.insert(g, w.name(g));
            data.incident_icons.insert(g, w.icon(g));
        }
    }
    for g in w.ids() {
        if w.template(g) != "Effect" || !["ObjectsInArea", "ObjectsInSession", "ObjectsInMeta"].contains(&w.val(g, "Effect/EffectScope").unwrap_or("")) {
            continue;
        }
        let mut sums = [0.0; 4];
        for b in w.buffs(g) {
            for (s, x) in sums.iter_mut().zip(change(b)) {
                *s += x;
            }
        }
        if sums == [0.0; 4] {
            continue;
        }
        let pools = w.guids(g, "Effect/Targets");
        data.effects.insert(g, Effect { name: w.trimmed(g), icon: w.icon(g), src: source.get(&g).copied().unwrap_or("").into(), prod: sums[0], flat: sums[1], cons: sums[2], wf: sums[3],
            used_for: pools.iter().map(|&p| w.trimmed(p)).collect(), targets: only(w.targets(&pools), &data.factories) });
    }
    for (g, own) in phases {
        let step = w.val(g, "VolcanoPhase/GlobalIncidentType").and_then(|t| t.chars().last()).and_then(|c| c.to_digit(10)).unwrap_or(0) as i64;
        let title = w.trimmed(g);
        // effects without numbers (such as fire risk) only as text; whatever has to be researched first is left out
        let about = [info(g)].into_iter().chain(own.iter().filter(|e| w.raw.contains_key(*e) && !data.effects.contains_key(*e) && !locked.contains(*e)).map(|&e| info(e)));
        let text = about.filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        data.volcano.insert(g, Phase { name: if title.contains("ulkan") { title } else { format!("Vulkan: {title}") }, icon: w.icon(g), step, text });
    }
    // Festivals: only those that change money or production. Effects in range of single factories (Ceres, Sobek) yield next to nothing
    for (&g, &a) in w.raw.iter().filter(|x| w.template(*x.0) == "Festival") {
        let own = numbers(deep(a, "FestivalEffects/Item/Effect"));
        let buffs: Vec<i64> = own.iter().filter(|e| w.raw.contains_key(*e)).flat_map(|&e| w.buffs(e)).collect();
        let amount = |path: &str| -> f64 { buffs.iter().map(|b| float(text(w.raw[b], &format!("Values/{path}")))).sum() };
        let f = Festival { name: w.trimmed(g), icon: w.icon(g), effects: own.into_iter().filter(|e| data.effects.contains_key(e)).collect(),
            money: amount("BuildingUpgrade/AdditionalAttributes/Money/AmountOrPercent/Value"), fuel: amount("FactoryUpgrade/FuelDurationPercent"),
            trade: amount("AreaPassiveTradeUpgrade/PassiveTradeProfitModifier") };
        if !f.effects.is_empty() || f.money != 0.0 || f.fuel != 0.0 || f.trade != 0.0 {
            for e in &f.effects {
                data.effects[e].src = "feast".into();
            }
            data.festivals.insert(g, f);
        }
    }
}

/// Load from the cache, rebuild for a new game version.
pub fn load(game: &Path, cache: &Path) -> Res<Data> {
    let st = fs::metadata(game.join("maindata").join("config.rda")).map_err(|e| e.to_string())?;
    let stamp = (st.len(), st.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()));
    if let Some(d) = fs::read(cache).ok().and_then(|b| serde_json::from_slice::<Data>(&b).ok()).filter(|d| d.stamp == stamp && d.schema == SCHEMA) {
        return Ok(d);
    }
    let d = Data { stamp, ..build(game)? };
    if let Some(dir) = cache.parent() {
        let _ = fs::create_dir_all(dir);
    }
    fs::write(cache, serde_json::to_vec(&d).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(d)
}

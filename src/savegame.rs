//! Reads storage, residents, buildings and fertilities from a savegame (read-only).
use crate::{
    filedb::{self, Node, int, utf16},
    gamedata::{Data, Map},
    rda::{Archive, Res, inflate},
    text::order,
};
use indexmap::IndexMap;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

const FACTORS: [f64; 4] = [1.0, 1.25, 1.5, 1.75];

/// Province, island, area; written as "3245:17:1".
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Debug)]
pub struct Key(pub i64, pub i64, pub i64);

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.0, self.1, self.2)
    }
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Good {
    /// Production and consumption in t/min, now and at most.
    #[serde(rename = "gen")]
    pub output: f64,
    pub con: f64,
    pub pgen: f64,
    pub pcon: f64,
    pub n: i64,
    pub prod: f64,
    pub bld: Map<i64>,
    pub maint: f64,
    /// Bonus in percentage points that disappears again with the current festival.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feast: Option<f64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Pop {
    pub houses: i64,
    pub residents: f64,
    pub guid: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Supplied {
    pub houses: i64,
    pub sat: f64,
    /// Supply switched off by the player.
    pub off: bool,
}

#[derive(Serialize, Clone, Default, Debug)]
pub struct Rise {
    pub ready: i64,
    pub missing: IndexMap<String, f64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Villa {
    pub slots: i64,
    pub items: Vec<i64>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Incident {
    pub id: i64,
    pub houses: i64,
    pub bld: Map<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// Current festival: time left in ms and the denarii per minute it currently yields.
#[derive(Serialize, Clone, Debug)]
pub struct Feast {
    pub id: i64,
    pub left: i64,
    pub money: f64,
}

#[derive(Serialize, Clone, Copy, Debug)]
pub struct Faith {
    pub id: Option<i64>,
    pub devotion: i64,
}

/// What the savegame knows about an island.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Facts {
    pub stock: Map<i64>,
    pub trend: Map<f64>,
    pub full: Vec<i64>,
    pub pop: Map<Pop>,
    pub needs: Map<Map<Supplied>>,
    pub upgrade: Map<Rise>,
    pub wf_sat: Map<f64>,
    pub fert: Option<Vec<i64>>,
    pub buildings: Map<i64>,
    pub items: Vec<i64>,
    pub villa: Option<Villa>,
    pub balance: Option<f64>,
    /// (effect, end in game time)
    pub effects: Vec<(i64, Option<i64>)>,
    pub incidents: Vec<Incident>,
    pub feast: Option<Feast>,
    #[serde(skip)]
    pub god: Option<Faith>,
    pub place: Option<(f64, f64)>,
}

/// Name of an island: custom or one from the game's list.
#[derive(Clone, Default, Debug)]
pub struct Label {
    pub name: String,
    pub guid: Option<i64>,
    pub iter: i64,
    pub island: i64,
}

#[derive(Clone, Default)]
pub struct Island {
    pub label: Label,
    pub goods: Map<Good>,
    pub facts: Facts,
}

/// Island without an owner.
pub struct Vacant {
    pub session: i64,
    pub fert: Vec<i64>,
    pub place: Option<(f64, f64)>,
    pub label: Label,
    /// Participants who have discovered it.
    pub seen: Vec<i64>,
}

#[derive(Default)]
pub struct Player {
    pub money: Option<i64>,
    pub money_per_min: Option<f64>,
    pub income: Option<f64>,
    pub islands: IndexMap<Key, Island>,
    pub items: Vec<i64>,
    pub name: String,
    pub locked: Vec<i64>,
    pub techs: Vec<i64>,
}

/// Season or volcano phase of a province with its end in game time.
pub struct Spell {
    pub id: i64,
    pub end: Option<i64>,
}

pub struct Save {
    pub path: String,
    pub profile: String,
    pub file: String,
    pub time: f64,
    pub factor: f64,
    /// Custom names (islands, routes, ships). In multiplayer games renamed islands are only listed here, without an island number.
    pub texts: BTreeSet<String>,
    pub routes: Map<String>,
    pub players: Map<Player>,
    /// (province, trader, item)
    pub offers: Vec<(i64, Option<i64>, Option<i64>)>,
    pub free: Vec<Vacant>,
    /// Game time in ms.
    pub clock: i64,
    pub seasons: Map<Spell>,
    pub volcano: Map<Spell>,
    pub humans: Vec<i64>,
    pub owner: Option<i64>,
}

/// Savegame from the point of view of a participant. how: where the number comes from (live, chosen, account, remembered, only, guess).
#[derive(Clone)]
pub struct View {
    pub save: Arc<Save>,
    pub player: i64,
    pub how: &'static str,
}

impl View {
    pub fn me(&self) -> &Player {
        &self.save.players[&self.player]
    }
}

pub fn seconds(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn list<'n, 'a>(n: Option<&'n Node<'a>>, path: &[&str]) -> &'n [Node<'a>] {
    n.map_or(&[], |n| n.list(path))
}

fn words(b: &[u8], size: usize) -> impl Iterator<Item = i64> {
    b.chunks_exact(size).map(|c| c.iter().rev().fold(0, |a, &x| a << 8 | x as i64))
}

/// GUIDs of the items in a storage.
fn items(slots: Option<&Node>) -> Vec<i64> {
    slots.into_iter().flat_map(Node::walk).filter(|x| x.name == "None").filter_map(|x| x.int("GUID")).filter(|&g| g != 0).collect()
}

/// Which items traders currently offer.
fn offers(gsm: &Node, session: i64, out: &mut Vec<(i64, Option<i64>, Option<i64>)>) {
    for o in gsm.list(&["AreaManagers"]).iter().flat_map(|am| am.list(&["AreaObjectManager", "GameObject", "objects"])) {
        out.extend(o.list(&["Trader", "offeredItems"]).iter().filter(|x| !x.kids.is_empty()).map(|x| (session, o.int("guid"), x.int("AssetGUID"))));
    }
}

struct Active {
    id: i64,
    participant: Option<i64>,
    end: Option<i64>,
}

/// Active effects of a scope (empire, province, island). ends: end of the effects tied to a season or volcano phase.
fn effects(manager: Option<&Node>, gd: &Data, ends: &HashMap<&str, Option<i64>>) -> Vec<Active> {
    let mut out = Vec::new();
    for x in ["Effects", "TimedEffects"].iter().flat_map(|k| list(manager, &[k])) {
        if let Some((id, e)) = x.int("Guid").and_then(|g| Some((g, gd.effects.get(&g)?))) {
            let own = x.path(&["EndTimestamp", "value"]).filter(|t| !t.bytes().is_empty()).map(Node::value);
            out.push(Active { id, participant: x.int("TargetParticipant"), end: own.or_else(|| ends.get(e.src.as_str()).copied().flatten()) });
        }
    }
    out
}

/// Current festival of an island if it changes money or production.
fn festival(am: &Node, gd: &Data) -> Option<Feast> {
    let a = am.path(&["AreaFestivalManager", "ActiveFestivalGUID", "value"])?;
    let id = a.int("GUID")?;
    let f = gd.festivals.get(&id)?;
    let mut money = 0.0;
    if f.money != 0.0 {
        // Category 16: income from building attributes per building type. The festival gives each connected building the same amount
        for x in list(am.list(&["AreaMoneyManager", "MoneyByCategoryData"]).get(16), &["SourceData"]) {
            if x.get("NumOfSources").is_some() {
                money += (f.money * x.int("NumOfSources").unwrap_or(0) as f64).min(x.float("IncomePerMinuteNew").max(0.0));
            }
        }
    }
    Some(Feast { id, left: a.int("Duration").unwrap_or(0), money })
}

fn incidents(am: &Node, objs: &[Node], gd: &Data) -> Vec<Incident> {
    let act = am.list(&["AreaIncidentManager", "ActiveIncidents"]);
    if act.is_empty() {
        return Vec::new();
    }
    let ids: HashMap<_, _> = objs.iter().map(|x| (x.int("ID"), x.int("guid"))).collect();
    let mut out = Vec::new();
    for a in act {
        let guids: Vec<Option<i64>> = a.list(&["InfectedObjects"]).iter().filter(|x| !x.kids.is_empty()).map(|x| ids.get(&x.int("ObjectID")).copied().flatten()).collect();
        let mut bld = Map::new();
        for g in guids.iter().flatten().filter(|g| gd.factories.contains_key(*g)) {
            *bld.entry(*g).or_insert(0) += 1;
        }
        if !guids.is_empty() {
            let houses = guids.iter().flatten().filter(|g| gd.residences.contains_key(*g)).count() as i64;
            out.push(Incident { id: a.int("IncidentGUID").unwrap_or(0), houses, bld, name: String::new() });
        }
    }
    out
}

/// Position of an island on the minimap: (to the east, to the north), map center (0, 0), edge about 1; None if unknown.
///
/// The minimap shows the map rotated by 45 degrees: east is x - z, north x + z (verified against the game in Latium).
fn place(gsm: &Node, key: i64) -> Option<(f64, f64)> {
    let pos: Vec<&[u8]> = gsm.list(&["AreaManagers", &format!("AreaManager_{key}"), "AreaObjectManager", "GameObject", "objects"]).iter()
        .filter_map(|o| o.get("Position")).map(Node::bytes).filter(|b| b.len() == 12).collect();
    let area = gsm.path(&["MapTemplate", "PlayableArea"])?.bytes();
    if pos.is_empty() || area.len() != 16 {
        return None;
    }
    let [x0, z0, x1, z1] = [0, 4, 8, 12].map(|i| int(&area[i..i + 4]) as f64);
    let size = (x1 - x0).max(z1 - z0).max(1.0);
    let middle = |i: usize, a: f64, b: f64| {
        let mut l: Vec<f64> = pos.iter().map(|b| f32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as f64).collect();
        l.sort_by(order);
        (l[l.len() / 2] - (a + b) / 2.0) / size
    };
    let (x, z) = (middle(0, x0, x1), middle(8, z0, z1));
    Some((x - z, x + z))
}

/// Discovered island numbers per participant. The lists are in the order of DiscoveryParticipants; older savegames name them differently.
fn discovered(gsm: &Node) -> Vec<(i64, HashSet<i64>)> {
    let Some(m) = gsm.get("DiscoveryManager") else { return Vec::new() };
    let lists = m.get("DiscoveredIslands4").or_else(|| m.get("DiscoveredIslands"));
    words(m.get("DiscoveryParticipants").map_or(&[], |w| w.bytes()), 4).zip(list(lists, &[]).iter().map(|x| words(x.bytes(), 2).collect())).collect()
}

fn fertility(info: &Node) -> Vec<i64> {
    info.list(&["Fertility"]).iter().filter(|x| !x.bytes().is_empty()).map(Node::value).collect()
}

fn island(gsm: &Node, key: i64, info: &Node, gd: &Data, factor: f64) -> (Island, Vec<Active>) {
    let mut isl = Island { label: Label { island: key >> 6 & 0x7F, ..Default::default() }, ..Default::default() };
    match info.get("CityName").map(Node::bytes).filter(|b| !b.is_empty()) {
        Some(b) => isl.label.name = utf16(b),
        None => (isl.label.guid, isl.label.iter) = (info.int("CityNameGuid"), info.int("CityNameIterator").unwrap_or(0)),
    }
    let f = &mut isl.facts;
    (f.fert, f.place) = (Some(fertility(info)), place(gsm, key));
    for (g, t) in info.path(&["AreaEconomy", "StorageTrends"]).into_iter().flat_map(Node::pairs) {
        // ring buffer with one value per 10 seconds, oldest first
        let v: Vec<i64> = t.list(&["Points"]).iter().filter(|x| x.name == "None").map(Node::value).collect();
        let (Some(&last), guid) = (v.last(), g.value()) else { continue };
        f.stock.insert(guid, last);
        let back = &v[v.len().saturating_sub(31)..];
        f.trend.insert(guid, if back.len() > 1 { (last - back[0]) as f64 / (back.len() - 1) as f64 * 6.0 } else { 0.0 });
        if last >= 50 && v[v.len().saturating_sub(12)..].iter().min() >= v.iter().max().map(|m| m - 1).as_ref() {
            f.full.push(guid);
        }
    }
    let Some(am) = gsm.path(&["AreaManagers", &format!("AreaManager_{key}")]) else { return (isl, Vec::new()) };
    f.god = am.get("AreaReligionManager").map(|r| Faith { id: r.int("PatronGuid"), devotion: r.int("Devotion").unwrap_or(0) });
    f.balance = am.path(&["AreaMoneyManager", "TotalMoneyIncomePerMinute"]).map(Node::as_float);
    f.items = items(am.path(&["AreaItemManager", "AreaSlotContainer", "SlotList"]));
    for (g, w) in am.path(&["AreaWorkforceManager", "DeltaStorage"]).into_iter().flat_map(Node::pairs) {
        f.wf_sat.insert(g.value(), w.float("Saturation"));
    }
    let mut paused = HashSet::new();
    for (g, p) in am.path(&["AreaResidenceConsumptionManager", "ProductData"]).into_iter().flat_map(Node::pairs) {
        for (lv, flag) in p.get("PopulationPauseInfo").into_iter().flat_map(Node::pairs) {
            if flag.bytes().first().is_some_and(|&b| b != 0) {
                paused.insert((g.value(), lv.value()));
            }
        }
    }
    let objs = am.list(&["AreaObjectManager", "GameObject", "objects"]);
    let active = effects(am.get("AreaEffectManager"), gd, &HashMap::new());
    (f.incidents, f.feast) = (incidents(am, objs, gd), festival(am, gd));
    let goods = &mut isl.goods;
    for o in objs {
        let Some(guid) = o.int("guid") else { continue };
        *f.buildings.entry(guid).or_insert(0) += 1;
        if gd.villas.contains(&guid) {
            let b = o.path(&["ItemContainer", "SocketContainer"]);
            f.villa = Some(Villa { slots: b.and_then(|b| b.int("CurrentlyEnabledItemSocketCount")).unwrap_or(0),
                items: list(b, &["SocketItems"]).iter().filter_map(|x| x.int("GUID")).filter(|&g| g != 0).collect() });
        }
        if let Some(fac) = gd.factories.get(&guid) {
            let (p, per) = (o.get("Factory7").map_or(0.0, |x| x.float("CurrentProductivity")), 60.0 / fac.cycle);
            for &(x, a) in &fac.out {
                let e = goods.entry(x).or_default();
                e.output += a * per * p;
                e.pgen += a * per * p.max(1.0);
                e.n += 1;
                e.prod += p;
                *e.bld.entry(guid).or_insert(0) += 1;
                e.maint += fac.money;
            }
            for &(x, a) in &fac.input {
                let e = goods.entry(x).or_default();
                e.con += a * per * p;
                e.pcon += a * per * p.max(1.0);
            }
        } else if let Some(res) = gd.residences.get(&guid) {
            let pop = f.pop.entry(res.level).or_insert(Pop { houses: 0, residents: 0.0, guid });
            pop.houses += 1;
            let Some(r7) = o.get("Residence7") else { continue };
            pop.residents += r7.float("ResidentCount");
            let sat: HashMap<i64, f64> = r7.get("ConsumptionStates").into_iter().flat_map(Node::pairs).map(|(k, v)| (k.value(), v.float("AverageSaturation"))).collect();
            let mut points: HashMap<&str, f64> = HashMap::new();
            for n in &res.needs {
                let Some(&s) = sat.get(&n.product) else { continue }; // not unlocked yet
                let off = paused.contains(&(n.product, res.level));
                if s >= 0.99 {
                    *points.entry(&n.cat).or_default() += n.weight;
                }
                if n.rate != 0.0 && !off {
                    let e = goods.entry(n.product).or_default();
                    e.pcon += n.rate * factor;
                    e.con += n.rate * factor * s;
                }
                let slot = f.needs.entry(res.level).or_default().entry(n.product).or_insert(Supplied { houses: 0, sat: 0.0, off });
                slot.houses += 1;
                slot.sat += s;
            }
            if !res.upgrades.is_empty() {
                let up = f.upgrade.entry(res.level).or_default();
                let mut ready = 1;
                for (c, t) in &res.threshold {
                    let got = points.get(c.as_str()).copied().unwrap_or(0.0);
                    if got < *t {
                        ready = 0;
                        *up.missing.entry(c.clone()).or_default() += t - got;
                    }
                }
                up.ready += ready;
            }
        }
    }
    for e in goods.values_mut() {
        e.prod = if e.n != 0 { e.prod / e.n as f64 * 100.0 } else { 0.0 };
    }
    for s in f.needs.values_mut().flat_map(|d| d.values_mut()) {
        s.sat /= s.houses as f64;
    }
    for (lv, u) in &mut f.upgrade {
        u.missing.values_mut().for_each(|v| *v /= f.pop[lv].houses as f64);
    }
    (isl, active)
}

fn folder(p: &Path) -> String {
    p.file_name().map_or(String::new(), |n| n.to_string_lossy().into_owned())
}

pub fn read(path: &Path, gd: &Data) -> Res<Save> {
    // read in one go so that the game never has to wait for the file
    let rda = Archive::from_bytes(fs::read(path).map_err(|e| e.to_string())?)?;
    let (header, data) = (inflate(&rda.read("header.a7s")?)?, inflate(&rda.read("data.a7s")?)?);
    drop(rda);
    let (header, data) = (filedb::parse(&header)?, filedb::parse(&data)?);
    let meta = data.get("MetaGameManager").ok_or("Der Spielstand enthält keine Partie")?;
    let level = header.walk().find(|n| n.name == "SetupNeedConsumption" && !n.kids.is_empty()).and_then(|n| n.get("value")?.int("id")).unwrap_or(0);
    let profile = path.parent().unwrap_or(path);
    let texts: Vec<(u64, String)> = meta.path(&["MetaUserGeneratedTextManager", "UserGeneratedTexts"]).into_iter().flat_map(Node::pairs)
        .filter_map(|(k, v)| Some((k.value() as u64, v.get("DisplayText")?.bytes()))).filter(|x| !x.1.is_empty()).map(|(k, b)| (k, utf16(b))).collect();
    let mut out = Save {
        path: path.to_string_lossy().into_owned(), profile: folder(profile), file: folder(path),
        time: seconds(fs::metadata(path).and_then(|m| m.modified()).map_err(|e| e.to_string())?),
        factor: usize::try_from(level).ok().and_then(|l| FACTORS.get(l)).copied().unwrap_or(1.0),
        texts: texts.iter().map(|x| x.1.clone()).collect(),
        routes: meta.list(&["SessionTradeRouteManager", "RouteMap"]).iter()
            .filter_map(|x| Some((x.int("ID")?, x.get("Name")?.bytes()))).filter(|x| !x.1.is_empty()).map(|(i, b)| (i, utf16(b))).collect(),
        players: Map::new(), offers: vec![], free: vec![], clock: meta.int("GameTotal").unwrap_or(0), seasons: Map::new(), volcano: Map::new(), humans: vec![], owner: None,
    };
    let custom: HashMap<u64, String> = texts.into_iter().collect();
    let world = effects(meta.get("MetaEffectManager"), gd, &HashMap::new());
    for p in meta.list(&["EconomyManager"]).iter().filter(|p| p.name == "Pair") {
        if let Some(who) = p.int("ParticipantGUID") {
            // money is the last entry in the global storage
            let money = p.path(&["MetaEconomy", "StrgLrg"]).map(Node::bytes).filter(|b| b.len() >= 8).map(|b| int(&b[b.len() - 4..]));
            out.players.insert(who, Player { money, ..Default::default() });
        }
    }
    for (k, c) in meta.path(&["MetaMoneyManager", "MoneyDataPerParticipant"]).into_iter().flat_map(Node::pairs) {
        if let Some(me) = out.players.get_mut(&k.value()) {
            me.money_per_min = Some(c.float("TotalAmountOfMoneyPerMinuteNew"));
            me.income = Some(c.float("TotalMoneyIncomePerMinute"));
        }
    }
    for (k, d) in meta.path(&["ParticipantUnlockManager", "UnlockData", "Data"]).into_iter().flat_map(Node::pairs) {
        if let Some(me) = out.players.get_mut(&k.value()) {
            // what is listed is still locked
            me.locked = d.get("LockState").into_iter().flat_map(Node::pairs).map(|(x, _)| x.value()).filter(|g| gd.gods.contains_key(g)).collect();
        }
    }
    for o in meta.list(&["MetaGameObjectManager", "MetaObjectMap"]) {
        if let Some(me) = o.int("ParticipantGUID").and_then(|p| out.players.get_mut(&p)) {
            me.items.extend(items(o.path(&["MetaItemTransfer", "GlobalItemContainer", "SlotList"])));
            if me.name.is_empty() {
                me.name = o.path(&["MetaParticipant", "CustomCompanyName"]).and_then(|n| n.walk().map(Node::bytes).find(|b| b.len() > 1)).map_or(String::new(), utf16);
            }
        }
    }
    (out.humans, out.owner) = humans(&header, &out.players, &folder(profile.parent().unwrap_or(profile)));
    for x in meta.list(&["MetaEffectManager", "Effects"]) {
        if let (Some(me), Some(g)) = (x.int("TargetParticipant").and_then(|p| out.players.get_mut(&p)), x.int("Guid").filter(|g| gd.techs.contains_key(g))) {
            me.techs.push(g);
        }
    }
    for (guid, sess) in meta.get("GameSessions").into_iter().flat_map(Node::pairs) {
        if let Some(blob) = sess.walk().find(|n| n.name == "BinaryData" && !n.bytes().is_empty()) {
            let tree = filedb::parse(blob.bytes())?;
            session(tree.get("GameSessionManager").ok_or("Eine Provinz im Spielstand ist leer")?, guid.value(), gd, &custom, &world, &mut out);
        }
    }
    #[cfg(feature = "mock")]
    crate::mock::apply(&mut out);
    Ok(out)
}

/// A province with all its islands.
fn session(gsm: &Node, session: i64, gd: &Data, custom: &HashMap<u64, String>, world: &[Active], out: &mut Save) {
    offers(gsm, session, &mut out.offers);
    let mut ends = HashMap::new();
    if let Some(sm) = gsm.get("SeasonManager") {
        if let Some(now) = sm.path(&["CurrentSeason", "SeasonGUID"]).filter(|n| !n.bytes().is_empty()) {
            let end = sm.int("SeasonEndTime");
            ends.insert("season", end);
            out.seasons.insert(session, Spell { id: now.value(), end });
        }
    }
    if let Some(vm) = gsm.get("VolcanoEruptionManager") {
        if !vm.get("IsPausedViaQuests").is_some_and(|p| p.bytes().iter().any(|&b| b != 0)) {
            // despite its name, PhaseEndTime is the duration of the phase, PhaseTime the time elapsed in it
            let length = vm.int("PhaseEndTime").filter(|&l| l != 0);
            ends.insert("volcano", length.map(|l| out.clock + l - vm.int("PhaseTime").unwrap_or(0)));
        }
        if let Some(id) = vm.int("CurrentPhase").filter(|&p| p != 0) {
            out.volcano.insert(session, Spell { id, end: ends.get("volcano").copied().flatten() });
        }
    }
    let (known, local) = (discovered(gsm), effects(gsm.get("SessionEffectManager"), gd, &ends));
    for (k, info) in gsm.get("AreaInfo").into_iter().flat_map(Node::pairs).filter(|x| !x.1.kids.is_empty()) {
        let (key, who) = (k.value() & 0xFFFF, info.int("OwnerProfile"));
        let number = k.value() >> 6 & 0x7F;
        if let Some(me) = who.and_then(|w| out.players.get_mut(&w)) {
            let (mut isl, active) = island(gsm, key, info, gd, out.factor);
            if let Some(n) = custom.get(&name_key(key as u16)) {
                isl.label.name = n.clone();
            }
            isl.facts.effects = active.iter().chain(world).chain(&local).filter(|a| a.participant.is_none() || a.participant == who).map(|a| (a.id, a.end)).collect();
            me.islands.insert(Key(session, number, key >> 13), isl);
        } else if who.is_none() {
            let fert = fertility(info);
            if !fert.is_empty() {
                let label = Label { name: String::new(), guid: info.int("CityNameGuid"), iter: info.int("CityNameIterator").unwrap_or(0), island: number };
                out.free.push(Vacant { session, fert, place: place(gsm, key), label, seen: known.iter().filter(|x| x.1.contains(&number)).map(|x| x.0).collect() });
            }
        }
    }
}

/// (numbers of the players, own number or None). Each slot lists company name and Ubisoft accounts; the savegame folder is named after the own account.
fn humans(header: &Node, players: &Map<Player>, account: &str) -> (Vec<i64>, Option<i64>) {
    let (mut humans, mut mine) = (Vec::new(), BTreeSet::new());
    for s in header.list(&["CorporationProfile", "SetupSlots"]) {
        // only each player's own id: RawId also occurs for the inviting player
        let ids: Vec<&[u8]> = s.get("Peers").into_iter().flat_map(Node::walk).filter(|x| x.name == "FirstPartyIdString").map(Node::bytes).filter(|b| !b.is_empty()).collect();
        let name = s.get("CompanyName").map_or(&[][..], Node::bytes);
        if ids.is_empty() || name.is_empty() {
            continue;
        }
        // The slots are in a different order than the numbers: only the name connects both
        let name = String::from_utf8_lossy(name);
        for (&p, _) in players.iter().filter(|(_, x)| x.name == name) {
            if !humans.contains(&p) {
                humans.push(p);
            }
            if ids.iter().any(|i| i.eq_ignore_ascii_case(account.as_bytes())) {
                mine.insert(p);
            }
        }
    }
    (humans, mine.pop_first().filter(|_| mine.is_empty()))
}

/// Key under which the custom name of an island is stored in UserGeneratedTexts (key: number from AreaInfo).
///
/// Determined from real savegames: FNV-1a over the two bytes of the number, then the usual hash_combine twice;
/// 0xa8c7f832c651b37e is the constant part for island names.
fn name_key(key: u16) -> u64 {
    let h = key.to_le_bytes().iter().fold(0xCBF2_9CE4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3)).wrapping_add(0x9E37_79B9);
    h ^ 0xA8C7_F832_C651_B37Eu64.wrapping_add(h << 6).wrapping_add(h >> 2)
}

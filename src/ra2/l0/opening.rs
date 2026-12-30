//! Opening capability projection from current rules. Missing optional flags
//! use the INI default; unreadable or malformed evidence stays unknown.
use super::{
    build_candidates::{CoreGroup, CoreTypeFacts, FactoryKind, core_role},
    plan_policy::BuildPlanItem as Item,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Maker(i64),
    Yard,
    Truck,
    /// Enslaves= mobile refinery vehicle; payload is its DeploysInto building
    /// id (a ResourceDestination building that spawns enslaved workers).
    /// Kept distinct from Truck: native Harvest only services its slave
    /// manager, so it must Move/Deploy near ore rather than walk to a seam.
    SlaveMiner(i64),
    Building(Item),
    Other,
}

pub fn classify(
    name: &str,
    building: bool,
    power: i64,
    read: impl Fn(&str, &str) -> Option<String>,
    resolve_building: impl Fn(&str) -> Option<i64>,
) -> Option<Role> {
    let flag = |sec: &str, key: &str| match read(sec, key)?.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "" | "false" | "no" | "0" => Some(false),
        _ => None,
    };
    if !building {
        let target = read(name, "DeploysInto")?;
        let gatherer = flag(name, "Harvester")? || flag(name, "ResourceGatherer")?;
        let enslaves = read(name, "Enslaves")?;
        if target.is_empty() && gatherer && enslaves.is_empty() && !flag(name, "Naval")? {
            return Some(Role::Truck);
        }
        if !target.is_empty() && flag(&target, "ConstructionYard")? {
            return Some(Role::Maker(resolve_building(&target)?));
        }
        // Native mobile_slave_refinery: the deployed building must itself be
        // a ResourceDestination spawning enslaved workers. Never infer this
        // from a type name; any missing rule stays unknown -> Other.
        if !target.is_empty() && !enslaves.is_empty() && gatherer && !flag(name, "Naval")?
            && flag(&target, "ResourceDestination")?
            && !read(&target, "Enslaves")?.is_empty()
            && let Some(into) = resolve_building(&target)
        {
            return Some(Role::SlaveMiner(into));
        }
        return Some(Role::Other);
    }
    if flag(name, "ConstructionYard")? {
        return Some(Role::Yard);
    }
    if read(name, "BuildCat")?.eq_ignore_ascii_case("combat") {
        return Some(Role::Building(Item::Defense));
    }
    if flag(name, "IsBaseDefense")? {
        return Some(Role::Other);
    }
    // An airfield can also provide radar (e.g. the American airfield).
    // Preserve the producing role; the host projects radar independently.
    let factory_name = read(name, "Factory")?.to_ascii_lowercase();
    if factory_name == "aircrafttype" { return Some(Role::Building(Item::Aircraft)); }
    if flag(name, "Radar")?
        || read("AI", "BuildRadar")?
            .split(',')
            .any(|x| x.trim().eq_ignore_ascii_case(name))
    {
        return Some(Role::Building(Item::Radar));
    }
    if read("AI", "BuildTech")?
        .split(',')
        .any(|x| x.trim().eq_ignore_ascii_case(name))
    {
        return Some(Role::Building(Item::Tech));
    }
    if flag(name, "Naval")? && factory_name == "unittype" {
        return Some(Role::Building(Item::Shipyard));
    }
    for (key,item) in [("UnitRepair",Item::Repair),("OrePurifier",Item::Purifier),
        ("CloningFacility",Item::CloningVats),("SpySat",Item::SpySatellite)] {
        if flag(name,key)? { return Some(Role::Building(item)); }
    }
    if flag(name,"FactoryPlant")? { return Some(Role::Building(Item::IndustrialPlant)); }
    let powered=read(name,"PowersUnit")?;
    if !powered.is_empty()&&flag(&powered,"PoweredUnit")? {
        return Some(Role::Building(Item::RobotControl));
    }
    let factory = match factory_name.as_str() {
        "infantrytype" => FactoryKind::Infantry,
        "unittype" => FactoryKind::Vehicle,
        "" => FactoryKind::None,
        _ => FactoryKind::Other,
    };
    let naval = flag(name, "Naval")?;
    if naval {
        return Some(Role::Other);
    }
    let facts = CoreTypeFacts {
        is_building: true,
        positive_power: power > 0 && factory == FactoryKind::None,
        resource_destination: flag(name, "Refinery")? || flag(name, "ResourceDestination")?,
        factory,
        naval,
        configured_shipyard: read("AI", "BuildNavalYard")?
            .split(',')
            .any(|x| x.trim().eq_ignore_ascii_case(name)),
    };
    let result = [
        (CoreGroup::Proc, Item::Refinery),
        (CoreGroup::Barracks, Item::Barracks),
        (CoreGroup::Factory, Item::Weapons),
        (CoreGroup::Power, Item::Power),
    ]
    .into_iter()
    .find(|(g, _)| core_role(facts, *g));
    Some(result.map_or(Role::Other, |(_, item)| Role::Building(item)))
}

#[cfg(test)]
mod slave_role_tests {
    use super::*;
    fn building(name: &str) -> Option<i64> {
        (name == "YAREFN").then_some(90)
    }
    #[test]
    fn enslaves_mobile_refinery_is_its_own_role_not_a_truck() {
        let read = |s: &str, k: &str| match (s, k) {
            ("SMIN", "DeploysInto") => Some("YAREFN".to_owned()),
            ("SMIN", "ResourceGatherer") | ("SMIN", "Harvester") => Some("yes".to_owned()),
            ("SMIN", "Enslaves") => Some("Slave".to_owned()),
            ("SMIN", "Naval") => Some(String::new()),
            ("YAREFN", "ResourceDestination") => Some("yes".to_owned()),
            ("YAREFN", "Enslaves") => Some("Slave".to_owned()),
            _ => Some(String::new()),
        };
        assert_eq!(classify("SMIN", false, 0, read, building), Some(Role::SlaveMiner(90)));
    }
    #[test]
    fn normal_miner_remains_truck_and_unknown_rules_do_not_become_slave() {
        let read = |s: &str, k: &str| match (s, k) {
            ("CMIN", "DeploysInto") | ("CMIN", "Enslaves") | ("CMIN", "Naval") => Some(String::new()),
            ("CMIN", "ResourceGatherer") => Some("yes".to_owned()),
            _ => Some(String::new()),
        };
        assert_eq!(classify("CMIN", false, 0, read, building), Some(Role::Truck));
        // Missing ResourceDestination on the deploy target excludes false positives.
        let partial = |s: &str, k: &str| match (s, k) {
            ("SMIN", "DeploysInto") => Some("YAREFN".to_owned()),
            ("SMIN", "ResourceGatherer") => Some("yes".to_owned()),
            ("SMIN", "Enslaves") => Some("Slave".to_owned()),
            ("SMIN", "Naval") => Some(String::new()),
            _ => Some(String::new()),
        };
        assert_eq!(classify("SMIN", false, 0, partial, building), Some(Role::Other));
    }
}

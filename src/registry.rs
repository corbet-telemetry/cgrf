//! Input: `registry.json` (`corbet.obs.registry/1`).

use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Debug, Deserialize)]
pub struct Registry {
    pub schema: String,
    pub sites: Vec<Site>,
    #[serde(default)]
    pub clusters: Vec<Cluster>,
    pub devices: Vec<Device>,
}

#[derive(Debug, Deserialize)]
pub struct Site {
    pub c: String,
    pub code: String,
    pub label: String,
}

#[derive(Debug, Deserialize)]
pub struct Cluster {
    pub name: String,
    pub site: String,
    pub members: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Topology {
    pub group: String,
    pub row: u32,
    pub col: u32,
}

#[derive(Debug, Default, Deserialize)]
pub struct Heartbeat {
    pub matchers: String,
    pub deadline_s: u64,
}

fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Heartbeat>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Heartbeat),
        Many(Vec<Heartbeat>),
    }
    Ok(match Option::<OneOrMany>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::One(h)) => vec![h],
        Some(OneOrMany::Many(l)) => l,
    })
}

#[derive(Debug, Default, Deserialize)]
pub struct Readings {
    pub node: Option<String>,
    pub probe: Option<String>,
    /// one heartbeat object, or a list of them (a device with several senders)
    #[serde(default, deserialize_with = "one_or_many")]
    pub heartbeat: Vec<Heartbeat>,
    pub kernel: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Device {
    pub name: String,
    pub site: String,
    pub class: String,
    pub parent: Option<String>,
    pub cluster: Option<String>,
    pub public: bool,
    pub personal: bool,
    pub collected: bool,
    pub planned: bool,
    pub pair: Option<String>,
    pub topology: Topology,
    #[serde(default)]
    pub readings: Readings,
}

impl Device {
    /// Greyed: shown, but without regular data.
    pub fn greyed(&self) -> bool {
        self.personal || !self.collected
    }
}

impl Registry {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let r: Registry = serde_json::from_slice(bytes).map_err(|e| format!("registry: {e}"))?;
        r.validate()?;
        Ok(r)
    }

    pub fn site(&self, c: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.c == c)
    }

    pub fn device(&self, name: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.name == name)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema != "corbet.obs.registry/1" {
            return Err(format!("unsupported registry schema {:?}", self.schema));
        }
        let mut names = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for d in &self.devices {
            if !names.insert(d.name.as_str()) {
                return Err(format!("duplicate device {}", d.name));
            }
            if !ids.insert(crate::tile_id(&d.name)) {
                return Err(format!("device {} collides after id sanitising", d.name));
            }
            if self.site(&d.site).is_none() {
                return Err(format!("device {}: unknown site {}", d.name, d.site));
            }
        }
        for d in &self.devices {
            for r in [&d.parent, &d.pair].into_iter().flatten() {
                if self.device(r).is_none() {
                    return Err(format!("device {}: unknown reference {r}", d.name));
                }
            }
        }
        for c in &self.clusters {
            for m in &c.members {
                if self.device(m).is_none() {
                    return Err(format!("cluster {}: unknown member {m}", c.name));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_is_one_object_or_a_list() {
        let one: Readings = serde_json::from_str(r#"{"heartbeat":{"matchers":"a=\"b\"","deadline_s":5}}"#).unwrap();
        assert_eq!(one.heartbeat.len(), 1);
        let many: Readings = serde_json::from_str(
            r#"{"heartbeat":[{"matchers":"a=\"b\"","deadline_s":5},{"matchers":"c=\"d\"","deadline_s":6}]}"#,
        )
        .unwrap();
        assert_eq!(many.heartbeat.len(), 2);
        let none: Readings = serde_json::from_str("{}").unwrap();
        assert!(none.heartbeat.is_empty());
    }
}

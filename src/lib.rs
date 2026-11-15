//! cgrf: generates status dashboards (a strict Grafana JSON subset) from the observability registry.
//!
//! Contract: `todo/active/observability/contracts/CONTRACTS.md` sections 1, 3 and 3a.

#![forbid(unsafe_code)]

pub mod registry;

use registry::{Device, Readings, Registry};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const DASHBOARD_SCHEMA: &str = "corbet.obs.dashboard/1";
pub const MANIFEST_SCHEMA: &str = "corbet.obs.manifest/1";

/// Output files, path relative to the output directory -> content.
pub type Output = BTreeMap<String, String>;

/// Lowercase hex SHA-256 of the exact registry bytes (contract section 1).
pub fn generation(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Tile id for a device on site and overview screens: `[a-z0-9_]+`.
pub fn tile_id(name: &str) -> String {
    name.chars()
        .map(|c| {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_alphanumeric() { c } else { '_' }
        })
        .collect()
}

const GREEN: &str = "green";
const YELLOW: &str = "yellow";
const RED: &str = "red";

type Steps = &'static [(&'static str, Option<f64>)];

struct TileDef {
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    decimals: u32,
    steps: Steps,
    alerts: &'static [&'static str],
}

const TILES: [TileDef; 7] = [
    TileDef {
        id: "alive",
        title: "Heartbeat",
        unit: "none",
        decimals: 0,
        steps: &[(RED, None), (GREEN, Some(1.0))],
        alerts: &["DeviceDown", "DeviceHeartbeatLate"],
    },
    TileDef {
        id: "cpu",
        title: "CPU",
        unit: "percent",
        decimals: 1,
        steps: &[(GREEN, None), (YELLOW, Some(20.0)), (RED, Some(50.0))],
        alerts: &["DeviceCpuSaturated"],
    },
    TileDef {
        id: "ram",
        title: "Memory",
        unit: "percent",
        decimals: 1,
        steps: &[(GREEN, None), (YELLOW, Some(80.0)), (RED, Some(92.0))],
        alerts: &["DeviceMemoryLow"],
    },
    TileDef {
        id: "disk",
        title: "Disk",
        unit: "percent",
        decimals: 1,
        steps: &[(GREEN, None), (YELLOW, Some(80.0)), (RED, Some(90.0))],
        alerts: &["DeviceDiskFull"],
    },
    TileDef {
        id: "io",
        title: "I/O",
        unit: "percent",
        decimals: 1,
        steps: &[(GREEN, None), (YELLOW, Some(20.0)), (RED, Some(50.0))],
        alerts: &["DeviceIoSaturated"],
    },
    TileDef {
        id: "net",
        title: "Network",
        unit: "ops",
        decimals: 2,
        steps: &[(GREEN, None), (YELLOW, Some(0.1)), (RED, Some(1.0))],
        alerts: &["DeviceNetErrors"],
    },
    TileDef {
        id: "kernel",
        title: "Kernel/hardware",
        unit: "none",
        decimals: 0,
        steps: &[(GREEN, None), (RED, Some(1.0))],
        alerts: &["DeviceKernelErrors"],
    },
];

const ALL_ALERTS: [&str; 8] = [
    "DeviceCpuSaturated",
    "DeviceDiskFull",
    "DeviceDown",
    "DeviceHeartbeatLate",
    "DeviceIoSaturated",
    "DeviceKernelErrors",
    "DeviceMemoryLow",
    "DeviceNetErrors",
];

const REAL_FS: &str = "fstype!~\"tmpfs|overlay|squashfs|ramfs|devtmpfs\"";
const ISSUES_STEPS: Steps = &[(GREEN, None), (RED, Some(1.0))];

fn sel(metric: &str, m: &str, extra: &str) -> String {
    if extra.is_empty() {
        format!("{metric}{{{m}}}")
    } else {
        format!("{metric}{{{m},{extra}}}")
    }
}

/// The PromQL expression of a device tile over the raw series, or `None` when the readings cannot feed it.
pub fn tile_expr(tile: &str, r: &Readings) -> Option<String> {
    if tile == "alive" {
        let mut parts = Vec::new();
        if let Some(m) = &r.node {
            parts.push(format!("min({})", sel("up", m, "")));
        }
        if let Some(m) = &r.probe {
            parts.push(format!("min({})", sel("probe_success", m, "")));
        }
        // the heartbeat series is a last-success timestamp: its VALUE is the age reference (timestamp() would be the scrape time)
        for h in &r.heartbeat {
            parts.push(format!(
                "(time() - max({{{}}}) < bool {})",
                h.matchers, h.deadline_s
            ));
        }
        return if parts.is_empty() {
            None
        } else {
            Some(parts.join(" * "))
        };
    }
    if tile == "kernel" {
        let m = r.kernel.as_deref()?;
        return Some(format!("sum(increase({{{m}}}[1h]))"));
    }
    let m = r.node.as_deref()?;
    Some(match tile {
        "cpu" => format!(
            "100 * max(rate({}[5m])) or 100 * (1 - avg(rate({}[5m])))",
            sel("node_pressure_cpu_waiting_seconds_total", m, ""),
            sel("node_cpu_seconds_total", m, "mode=\"idle\"")
        ),
        "ram" => format!(
            "100 * (1 - sum({}) / sum({}))",
            sel("node_memory_MemAvailable_bytes", m, ""),
            sel("node_memory_MemTotal_bytes", m, "")
        ),
        "disk" => format!(
            "max(100 * (1 - {} / {}))",
            sel("node_filesystem_avail_bytes", m, REAL_FS),
            sel("node_filesystem_size_bytes", m, REAL_FS)
        ),
        "io" => format!(
            "100 * max(rate({}[5m]))",
            sel("node_pressure_io_waiting_seconds_total", m, "")
        ),
        "net" => format!(
            "sum(rate({}[5m])) + sum(rate({}[5m]))",
            sel("node_network_receive_errs_total", m, ""),
            sel("node_network_transmit_errs_total", m, "")
        ),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Door {
    Internal,
    Public,
}

impl Door {
    fn name(self) -> &'static str {
        if self == Door::Internal {
            "internal"
        } else {
            "public"
        }
    }
    fn sees(self, d: &Device) -> bool {
        self == Door::Internal || d.public
    }
}

fn re_escape(name: &str) -> String {
    name.replace('.', "\\\\.")
}

/// Count of firing alerts over the given devices; empty vector counts as 0.
fn firing_expr(names: &[&str]) -> String {
    let alt: Vec<String> = names.iter().map(|n| re_escape(n)).collect();
    format!(
        "count(ALERTS{{alertstate=\"firing\",host_name=~\"{}\"}}) or vector(0)",
        alt.join("|")
    )
}

struct Tile<'a> {
    id: &'a str,
    title: &'a str,
    expr: Option<String>,
    unit: &'a str,
    decimals: u32,
    steps: Steps,
    alerts: Vec<&'a str>,
    pages: bool,
    link: Option<&'a str>,
    scope: Value,
}

fn panel(door: Door, n: usize, screen: &str, cols: usize, w: usize, h: usize, t: &Tile) -> Value {
    let steps: Vec<Value> = t
        .steps
        .iter()
        .map(|(c, v)| json!({ "color": c, "value": v }))
        .collect();
    let mut corbet = json!({
        "tile": t.id,
        "pages": t.pages,
        "alerts": t.alerts,
        "record": { "metric": "corbet:tile:value", "labels": { "screen": screen, "tile": t.id } },
    });
    let mut p = json!({
        "id": n + 1,
        "type": "stat",
        "title": t.title,
        "gridPos": { "x": (n % cols) * w, "y": (n / cols) * h, "w": w, "h": h },
        "fieldConfig": { "defaults": {
            "unit": t.unit,
            "decimals": t.decimals,
            "thresholds": { "mode": "absolute", "steps": steps },
        } },
    });
    if let Some(e) = &t.expr {
        // Public panels never carry raw expressions (contract 3b).
        let e = if door == Door::Public {
            format!("corbet:tile:value{{screen=\"{screen}\",tile=\"{}\"}}", t.id)
        } else {
            e.clone()
        };
        p["targets"] = json!([{ "expr": e, "refId": "A" }]);
    }
    corbet["scope"] = t.scope.clone();
    if let Some(l) = t.link {
        corbet["link"] = json!(l);
        p["links"] = json!([{ "title": l, "url": format!("/d/{l}") }]);
    }
    p["corbet"] = corbet;
    p
}

#[allow(clippy::too_many_arguments)]
fn dashboard(
    gen_id: &str,
    door: Door,
    screen: &str,
    kind: &str,
    title: &str,
    tags: Vec<String>,
    greyed: bool,
    panels: Vec<Value>,
    links: &[String],
) -> Value {
    let links: Vec<Value> = links
        .iter()
        .map(|l| json!({ "title": l, "type": "link", "url": format!("/d/{l}") }))
        .collect();
    json!({
        "uid": screen,
        "title": title,
        "tags": tags,
        "schemaVersion": 39,
        "panels": panels,
        "links": links,
        "corbet": { "schema": DASHBOARD_SCHEMA, "generation": gen_id, "screen": screen, "door": door.name(), "kind": kind, "greyed": greyed },
    })
}

fn device_screen(gen_id: &str, door: Door, d: &Device, reg: &Registry) -> Value {
    let site = reg.site(&d.site).map_or("", |s| s.code.as_str());
    let mut panels = Vec::new();
    for def in &TILES {
        // Only tiles the readings can feed. A greyed device keeps all tiles without queries.
        let expr = tile_expr(def.id, &d.readings);
        if d.collected && expr.is_none() {
            continue;
        }
        let expr = if d.collected { expr } else { None };
        let n = panels.len();
        let alerts = if d.collected {
            def.alerts.to_vec()
        } else {
            Vec::new()
        };
        let pages = !alerts.is_empty();
        panels.push(panel(
            door,
            n,
            &d.name,
            3,
            8,
            5,
            &Tile {
                id: def.id,
                title: def.title,
                expr,
                unit: def.unit,
                decimals: def.decimals,
                steps: def.steps,
                alerts,
                pages,
                link: None,
                scope: json!({ "host_name": d.name }),
            },
        ));
    }
    let links = vec![
        format!("site.{site}"),
        "topology".to_string(),
        "overview".to_string(),
    ];
    let mut tags = vec!["corbet".to_string(), "device".to_string(), d.class.clone()];
    tags.sort();
    dashboard(
        gen_id,
        door,
        &d.name,
        "device",
        &d.name,
        tags,
        d.greyed(),
        panels,
        &links,
    )
}

fn visible<'a>(reg: &'a Registry, door: Door, site: Option<&str>) -> Vec<&'a Device> {
    reg.devices
        .iter()
        .filter(|d| door.sees(d) && site.is_none_or(|s| d.site == s))
        .collect()
}

fn aggregate_tile<'a>(
    id: &'a str,
    title: &'a str,
    devs: &[&Device],
    link: &'a str,
    scope: Value,
) -> Tile<'a> {
    let live: Vec<&str> = devs
        .iter()
        .filter(|d| d.collected)
        .map(|d| d.name.as_str())
        .collect();
    let (expr, alerts) = if live.is_empty() {
        (None, Vec::new())
    } else {
        (Some(firing_expr(&live)), ALL_ALERTS.to_vec())
    };
    Tile {
        id,
        title,
        expr,
        unit: "none",
        decimals: 0,
        steps: ISSUES_STEPS,
        alerts,
        pages: false,
        link: Some(link),
        scope,
    }
}

fn site_screen(gen_id: &str, door: Door, reg: &Registry, c: &str) -> Value {
    let site = reg.site(c).expect("validated site");
    let screen = format!("site.{}", site.code);
    let devs = visible(reg, door, Some(c));
    let ids: Vec<String> = devs.iter().map(|d| tile_id(&d.name)).collect();
    let panels = devs
        .iter()
        .zip(&ids)
        .enumerate()
        .map(|(n, (d, id))| {
            panel(
                door,
                n,
                &screen,
                4,
                6,
                4,
                &aggregate_tile(id, &d.name, &[d], &d.name, json!({ "host_name": d.name })),
            )
        })
        .collect();
    let greyed = devs.iter().all(|d| !d.collected);
    let links = vec!["overview".to_string(), "topology".to_string()];
    dashboard(
        gen_id,
        door,
        &screen,
        "site",
        &site.label,
        vec!["corbet".into(), "site".into()],
        greyed,
        panels,
        &links,
    )
}

fn overview_screen(gen_id: &str, door: Door, reg: &Registry, sites: &[&str]) -> Value {
    let mut panels = Vec::new();
    for (n, c) in sites.iter().enumerate() {
        let site = reg.site(c).expect("validated site");
        let devs = visible(reg, door, Some(c));
        let id = tile_id(&site.code);
        let screen = format!("site.{}", site.code);
        // Public tiles are scoped to the public devices only, so internal-only devices never colour them.
        let scope = if door == Door::Public {
            let names: Vec<&str> = devs.iter().map(|d| d.name.as_str()).collect();
            json!({ "site": c, "host_name": names })
        } else {
            json!({ "site": c })
        };
        panels.push(panel(
            door,
            n,
            "overview",
            4,
            6,
            4,
            &aggregate_tile(&id, &site.label, &devs, &screen, scope),
        ));
    }
    let greyed = visible(reg, door, None).iter().all(|d| !d.collected);
    dashboard(
        gen_id,
        door,
        "overview",
        "overview",
        "Overview",
        vec!["corbet".into(), "overview".into()],
        greyed,
        panels,
        &["topology".to_string()],
    )
}

const GROUP_ORDER: [&str; 5] = ["helsinki", "frankfurt", "home", "outposts", "vultr"];

fn group_rank(g: &str) -> usize {
    GROUP_ORDER
        .iter()
        .position(|x| *x == g)
        .unwrap_or(GROUP_ORDER.len())
}

fn topology_screen(gen_id: &str, door: Door, reg: &Registry) -> Value {
    let mut devs = visible(reg, door, None);
    devs.sort_by_key(|d| {
        (
            group_rank(&d.topology.group),
            d.topology.group.clone(),
            d.topology.row,
            d.topology.col,
            d.name.clone(),
        )
    });
    let shown = |n: &str| devs.iter().any(|d| d.name == n);
    let nodes: Vec<Value> = devs
        .iter()
        .map(|d| json!({ "device": d.name, "group": d.topology.group, "row": d.topology.row, "col": d.topology.col, "planned": d.planned, "greyed": d.greyed() }))
        .collect();
    let mut edges = Vec::new();
    for d in &devs {
        if let Some(p) = d.pair.as_deref().filter(|p| shown(p)) {
            edges.push(json!({ "from": d.name, "to": p, "kind": "pair" }));
        }
        if let Some(p) = d.parent.as_deref().filter(|p| shown(p)) {
            edges.push(json!({ "from": d.name, "to": p, "kind": "parent" }));
        }
    }
    edges.sort_by_key(Value::to_string);
    let mut brackets = Vec::new();
    for c in &reg.clusters {
        let members: Vec<&String> = c.members.iter().filter(|m| shown(m)).collect();
        if !members.is_empty() {
            brackets.push(json!({ "name": c.name, "members": members }));
        }
    }
    if devs.iter().any(|d| d.class == "obs") {
        let members: Vec<&str> = devs
            .iter()
            .filter(|d| d.collected)
            .map(|d| d.name.as_str())
            .collect();
        brackets.push(json!({ "name": "vultr", "members": members }));
    }
    brackets.sort_by_key(Value::to_string);
    let elements: Vec<Value> = devs
        .iter()
        .map(|d| json!({
            "name": d.name, "type": "rectangle",
            "config": { "text": { "fixed": d.name }, "backgroundColor": { "fixed": if d.greyed() { "#8a8a8a" } else { "#2e7d32" } } },
            "constraint": { "horizontal": "left", "vertical": "top" },
            "placement": { "left": d.topology.col * 110, "top": d.topology.row * 90, "width": 100, "height": 60 },
        }))
        .collect();
    let live: Vec<&str> = devs
        .iter()
        .filter(|d| d.collected)
        .map(|d| d.name.as_str())
        .collect();
    let (expr, alerts) = if live.is_empty() {
        (None, Vec::new())
    } else {
        (Some(firing_expr(&live)), ALL_ALERTS.to_vec())
    };
    let mut corbet = json!({
        "tile": "topology",
        "pages": false,
        "alerts": alerts,
        "record": { "metric": "corbet:tile:value", "labels": { "screen": "topology", "tile": "topology" } },
        "topology": { "nodes": nodes, "edges": edges, "brackets": brackets },
    });
    corbet["link"] = json!("overview");
    corbet["scope"] = json!({});
    let mut p = json!({
        "id": 1, "type": "canvas", "title": "Devices",
        "gridPos": { "x": 0, "y": 0, "w": 24, "h": 18 },
        "fieldConfig": { "defaults": { "unit": "none", "decimals": 0, "thresholds": { "mode": "absolute", "steps": [{ "color": GREEN, "value": null }, { "color": RED, "value": 1 }] } } },
        "options": { "inlineEditing": false, "root": { "type": "frame", "name": "root", "elements": elements } },
        "links": [{ "title": "overview", "url": "/d/overview" }],
    });
    if let Some(e) = expr {
        let e = if door == Door::Public {
            "corbet:tile:value{screen=\"topology\",tile=\"topology\"}".to_string()
        } else {
            e
        };
        p["targets"] = json!([{ "expr": e, "refId": "A" }]);
    }
    p["corbet"] = corbet;
    dashboard(
        gen_id,
        door,
        "topology",
        "topology",
        "Topology",
        vec!["corbet".into(), "topology".into()],
        false,
        vec![p],
        &["overview".to_string()],
    )
}

fn render(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(v).expect("serialisable");
    s.push('\n');
    s
}

/// Generates every output file from the exact registry bytes.
pub fn generate(registry_bytes: &[u8]) -> Result<Output, String> {
    let reg = Registry::parse(registry_bytes)?;
    let gen_id = generation(registry_bytes);
    let mut out = Output::new();
    let mut screens = Vec::new();
    for door in [Door::Internal, Door::Public] {
        let mut add = |name: &str, kind: &str, v: &Value| {
            let file = format!("{}/{name}.json", door.name());
            out.insert(format!("dashboards/{file}"), render(v));
            screens.push(json!({ "name": name, "door": door.name(), "kind": kind, "file": file }));
        };
        for d in visible(&reg, door, None) {
            add(&d.name, "device", &device_screen(&gen_id, door, d, &reg));
        }
        let mut sites: Vec<&str> = reg
            .sites
            .iter()
            .filter(|s| !visible(&reg, door, Some(&s.c)).is_empty())
            .map(|s| s.c.as_str())
            .collect();
        sites.sort_by_key(|c| reg.site(c).map(|s| s.code.clone()));
        for c in &sites {
            add(
                &format!("site.{}", reg.site(c).expect("site").code),
                "site",
                &site_screen(&gen_id, door, &reg, c),
            );
        }
        add(
            "overview",
            "overview",
            &overview_screen(&gen_id, door, &reg, &sites),
        );
        add(
            "topology",
            "topology",
            &topology_screen(&gen_id, door, &reg),
        );
    }
    screens.sort_by_key(|s| {
        (
            s["name"].as_str().unwrap_or("").to_string(),
            s["door"].as_str().unwrap_or("").to_string(),
        )
    });
    let manifest = json!({ "schema": MANIFEST_SCHEMA, "generation": gen_id, "screens": screens });
    out.insert("dashboards/manifest.json".into(), render(&manifest));
    Ok(out)
}

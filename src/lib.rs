//! cgrf: generates status dashboards (a strict Grafana JSON subset) from the observability registry.
//!
//! Contract: `todo/active/observability/contracts/CONTRACTS.md` sections 1, 3 and 3a.

#![forbid(unsafe_code)]

pub mod registry;

use registry::{Device, Readings, Registry, Thresholds};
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

type Steps = Vec<(&'static str, Option<f64>)>;

struct TileDef {
    id: &'static str,
    title: &'static str,
    unit: &'static str,
    decimals: u32,
    steps: Steps,
}

/// A level as cprm prints it: eight decimals at most (cprm `alerts::num`; 0.01 * 0.8 * 100 is 0.8, not 0.8000000000000002).
fn r8(x: f64) -> f64 {
    (x * 1e8).round() / 1e8
}

/// green below the attention level, yellow from it, red from the alert's bound: the colours say what the rules say. The level is
/// rounded on the rule's own scale first (a ratio for the network), then shown in the tile's unit (`scale`: 100 for a ratio shown
/// in percent), so the step is exactly the rule's printed level.
fn upper_steps(bound: f64, share: f64, scale: f64) -> Steps {
    vec![
        (GREEN, None),
        (YELLOW, Some(r8(scale * r8(bound * share)))),
        (RED, Some(r8(scale * bound))),
    ]
}

/// The device tiles, coloured from the registry's `thresholds` (cprm's alert bounds): red where the alert fires, yellow where cprm's
/// attention rule fires (`attention_share` of the bound; for free space the bound divided by it). Free space is shown as used space.
fn tile_defs(t: &Thresholds) -> Vec<TileDef> {
    let a = t.attention_share;
    // cprm prints the free-space level `disk_free_pct / attention_share` at eight decimals; the tile shows its complement
    let used_red = r8(100.0 - t.disk_free_pct);
    let used_yellow = r8(100.0 - r8(t.disk_free_pct / a));
    vec![
        TileDef {
            id: "alive",
            title: "Heartbeat",
            unit: "none",
            decimals: 0,
            steps: vec![(RED, None), (GREEN, Some(1.0))],
        },
        TileDef {
            id: "jobs",
            title: "Jobs",
            unit: "none",
            decimals: 0,
            steps: vec![(GREEN, None), (RED, Some(1.0))],
        },
        TileDef {
            id: "cpu",
            title: "CPU",
            unit: "percent",
            decimals: 1,
            steps: upper_steps(t.cpu_busy_pct, a, 1.0),
        },
        TileDef {
            id: "ram",
            title: "Memory",
            unit: "percent",
            decimals: 1,
            steps: upper_steps(t.memory_used_pct, a, 1.0),
        },
        TileDef {
            id: "disk",
            title: "Disk",
            unit: "percent",
            decimals: 1,
            steps: vec![
                (GREEN, None),
                (YELLOW, Some(used_yellow)),
                (RED, Some(used_red)),
            ],
        },
        TileDef {
            id: "io",
            title: "I/O",
            unit: "percent",
            decimals: 1,
            steps: upper_steps(t.io_pressure_pct, a, 1.0),
        },
        TileDef {
            id: "net",
            title: "Network",
            unit: "percent",
            decimals: 2,
            steps: upper_steps(t.net_error_ratio, a, 100.0),
        },
        TileDef {
            id: "kernel",
            title: "Kernel/hardware",
            unit: "none",
            decimals: 0,
            steps: vec![(GREEN, None), (RED, Some(1.0))],
        },
    ]
}

/// Real filesystems: cprm's filter (the virtual ones are excluded).
const REAL_FS: &str = r#"fstype!~"tmpfs|overlay|squashfs|ramfs|nsfs|proc|devtmpfs|fuse\\..*""#;
const ISSUES_STEPS: [(&str, Option<f64>); 2] = [(GREEN, None), (RED, Some(1.0))];
/// Any alert carrying the tile's scope labels, except the attention rules (an aggregate tile stands for "does a device have an issue";
/// the ported rules count once they carry `host_name`).
const ANY_ALERT: &str = "*";

fn sel(metric: &str, m: &str, extra: &str) -> String {
    if extra.is_empty() {
        format!("{metric}{{{m}}}")
    } else {
        format!("{metric}{{{m},{extra}}}")
    }
}

/// Does the device have a reading of its own liveness (a node exporter's `up` or a probe)? Without one, its heartbeats stand for it.
fn has_liveness(r: &Readings) -> bool {
    r.node.is_some() || r.probe.is_some()
}

/// cprm's busy share (`alerts::cpu_busy`, kept identical): 1 - idle / number of CPUs, where the number of CPUs is the larger of the count of
/// `idle` series and the summed rate of every mode. Right for one series per CPU, for an allow-list that keeps only idle and iowait, and for
/// counters summed over the CPUs at the edge (srv), where `1 - avg(rate(idle))` read 32 CPUs as one.
pub fn cpu_busy(m: &str) -> String {
    let idle =
        format!("sum without (cpu, mode) (rate(node_cpu_seconds_total{{{m},mode=\"idle\"}}[2m]))");
    let series = format!("count without (cpu, mode) (node_cpu_seconds_total{{{m},mode=\"idle\"}})");
    let rate = format!("sum without (cpu, mode) (rate(node_cpu_seconds_total{{{m}}}[2m]))");
    format!("(1 - {idle} / (({series} >= {rate}) or {rate})) * 100")
}

/// The PromQL expression of a device tile over the raw series, or `None` when the readings cannot feed it. Each one is the maximum of the
/// reading the bound alert compares (cprm `alerts.rs`), so the tile shows the number the alert sees.
pub fn tile_expr(tile: &str, r: &Readings) -> Option<String> {
    // a heartbeat series is a last-success timestamp: its VALUE is the age reference (timestamp() would be the scrape time)
    let late = |op: &str| -> Vec<String> {
        r.heartbeat
            .iter()
            .map(|h| {
                format!(
                    "(time() - max({{{}}}) {op} bool {})",
                    h.matchers, h.deadline_s
                )
            })
            .collect()
    };
    if tile == "alive" {
        let mut parts = Vec::new();
        if let Some(m) = &r.node {
            parts.push(format!("min({})", sel("up", m, "")));
        }
        if let Some(m) = &r.probe {
            parts.push(format!("min({})", sel("probe_success", m, "")));
        }
        // Heartbeats are the liveness only of a device that has none of its own (archlxc today). On srv they are backups and scrubs: a late
        // znapzend painted srv "dead" (00:27-02:40 on 2026-11-16); they have the `jobs` tile.
        if !has_liveness(r) {
            parts.extend(late("<"));
        }
        return if parts.is_empty() {
            None
        } else {
            Some(parts.join(" * "))
        };
    }
    if tile == "jobs" {
        // the number of late heartbeats; any heartbeat without a reading leaves the tile without a value (never green without data)
        return (has_liveness(r) && !r.heartbeat.is_empty()).then(|| late(">").join(" + "));
    }
    if tile == "kernel" {
        let m = r.kernel.as_deref()?;
        return Some(format!("sum(increase({{{m}}}[1h]))"));
    }
    let m = r.node.as_deref()?;
    let free = format!(
        "{} / {} * 100",
        sel("node_filesystem_avail_bytes", m, REAL_FS),
        sel("node_filesystem_size_bytes", m, REAL_FS)
    );
    let ratio = |dir: &str| {
        format!(
            "rate({}[2m]) / rate({}[2m])",
            sel(&format!("node_network_{dir}_errs_total"), m, ""),
            sel(&format!("node_network_{dir}_packets_total"), m, "")
        )
    };
    Some(match tile {
        "cpu" => format!("max({})", cpu_busy(m)),
        "ram" => format!(
            "max(100 - ({} / {} * 100))",
            sel("node_memory_MemAvailable_bytes", m, ""),
            sel("node_memory_MemTotal_bytes", m, "")
        ),
        // used space of the fullest writable filesystem: read-only ones are skipped where `node_filesystem_readonly` exists, as in DeviceDiskFull
        "disk" => format!(
            "max((100 - {free}) unless ({} == 1))",
            sel("node_filesystem_readonly", m, REAL_FS)
        ),
        "io" => format!(
            "max(rate({}[5m]) * 100)",
            sel("node_pressure_io_waiting_seconds_total", m, "")
        ),
        // errors per packet of the worst interface and direction, percent (DeviceNetErrors compares each direction on its own); the
        // `direction` label keeps receive and transmit apart through `or`
        "net" => format!(
            "100 * max(label_replace({}, \"direction\", \"receive\", \"\", \"\") or label_replace({}, \"direction\", \"transmit\", \"\", \"\"))",
            ratio("receive"),
            ratio("transmit")
        ),
        _ => return None,
    })
}

/// The alerts whose firing makes a device tile an issue: only those cprm generates for the device's readings.
fn tile_alerts(tile: &str, r: &Readings) -> Vec<&'static str> {
    match tile {
        "alive" => {
            let mut v = Vec::new();
            if has_liveness(r) {
                v.push("DeviceDown");
            } else if !r.heartbeat.is_empty() {
                v.push("DeviceHeartbeatLate");
            }
            v
        }
        "jobs" => vec!["DeviceHeartbeatLate"],
        "cpu" => vec!["DeviceCpuSaturated"],
        "ram" => vec!["DeviceMemoryLow"],
        "disk" => vec!["DeviceDiskFull"],
        "io" => vec!["DeviceIoSaturated"],
        "net" => vec!["DeviceNetErrors"],
        "kernel" => vec!["DeviceKernelErrors"],
        _ => Vec::new(),
    }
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

/// Count of the alerts that colour (charter D86): firing criticals plus the long-lasting warnings, which the box
/// records as `corbet:warning_lasting` (same labels as `ALERTS`). Empty vector counts as 0, each part on its own. Attention rules (`kind="attention"`, the 80 percent early
/// warning that only steers the foveal collection) are not issues; every other alert with the device's `host_name` is, the ported rules too.
fn firing_expr(names: &[&str]) -> String {
    let alt: Vec<String> = names.iter().map(|n| re_escape(n)).collect();
    format!(
        "(count(ALERTS{{alertstate=\"firing\",severity=\"critical\",kind!=\"attention\",host_name=~\"{0}\"}}) or vector(0)) + (count(corbet:warning_lasting{{host_name=~\"{0}\"}}) or vector(0))",
        alt.join("|")
    )
}

struct Tile<'a> {
    id: &'a str,
    title: &'a str,
    expr: Option<String>,
    unit: &'a str,
    decimals: u32,
    steps: &'a [(&'static str, Option<f64>)],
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
    for def in &tile_defs(&reg.thresholds) {
        // Only tiles the readings can feed. A greyed device keeps all tiles but `jobs` (a reading, not a part of every device) without queries.
        let expr = tile_expr(def.id, &d.readings);
        if (d.collected || def.id == "jobs") && expr.is_none() {
            continue;
        }
        let expr = if d.collected { expr } else { None };
        let n = panels.len();
        let alerts = if d.collected {
            tile_alerts(def.id, &d.readings)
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
                steps: &def.steps,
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

fn aggregate_tile<'a>(id: &'a str, title: &'a str, devs: &[&Device], link: &'a str) -> Tile<'a> {
    let live: Vec<&str> = devs
        .iter()
        .filter(|d| d.collected)
        .map(|d| d.name.as_str())
        .collect();
    let (expr, alerts) = if live.is_empty() {
        (None, Vec::new())
    } else {
        (Some(firing_expr(&live)), vec![ANY_ALERT])
    };
    Tile {
        id,
        title,
        expr,
        unit: "issues",
        decimals: 0,
        steps: &ISSUES_STEPS,
        alerts,
        pages: false,
        link: Some(link),
        // exactly the devices the count covers (D86: cmqt colours the tile by the worst severity among their alerts)
        scope: json!({ "host_name": live }),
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
                &aggregate_tile(id, &d.name, &[d], &d.name),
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
        // Scoped by `host_name` to the devices the door shows: public tiles to the public devices only, so internal-only devices never
        // colour them. Not by `site`: the alerts carry the site CODE (`hel.pmd`), the registry key here is `c` (`0x22`), so a site scope
        // matched no alert at all and the overview never showed an issue; and the ported rules carry `host_name`, not `site`.
        panels.push(panel(
            door,
            n,
            "overview",
            4,
            6,
            4,
            &aggregate_tile(&id, &site.label, &devs, &screen),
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
        (Some(firing_expr(&live)), vec![ANY_ALERT])
    };
    let mut corbet = json!({
        "tile": "topology",
        "pages": false,
        "alerts": alerts,
        "record": { "metric": "corbet:tile:value", "labels": { "screen": "topology", "tile": "topology" } },
        "topology": { "nodes": nodes, "edges": edges, "brackets": brackets },
    });
    corbet["link"] = json!("overview");
    // Scoped like the count: the host names of the door's live devices (public door: public devices only). An empty scope with `*` would
    // match every alert of the fleet, internal-only devices included, and keep the public topology at "issue" for good.
    corbet["scope"] = json!({ "host_name": live });
    let mut p = json!({
        "id": 1, "type": "canvas", "title": "Devices",
        "gridPos": { "x": 0, "y": 0, "w": 24, "h": 18 },
        "fieldConfig": { "defaults": { "unit": "issues", "decimals": 0, "thresholds": { "mode": "absolute", "steps": [{ "color": GREEN, "value": null }, { "color": RED, "value": 1 }] } } },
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

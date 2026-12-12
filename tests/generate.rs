use serde_json::Value;
use std::{collections::BTreeSet, fs, path::Path};

const REG: &[u8] = include_bytes!("registry.example.json");

fn files() -> cgrf::Output {
    cgrf::generate(REG).expect("generate")
}

#[test]
fn golden() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let out = files();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        for (p, c) in &out {
            let f = dir.join(p);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, c).unwrap();
        }
    }
    for (p, c) in &out {
        let want = fs::read_to_string(dir.join(p))
            .unwrap_or_else(|_| panic!("missing golden {p}; run with UPDATE_GOLDEN=1"));
        assert_eq!(&want, c, "golden mismatch: {p}");
    }
    let mut n = 0;
    walk(&dir, &mut n);
    assert_eq!(n, out.len(), "stale golden files");
}

fn walk(d: &Path, n: &mut usize) {
    for e in fs::read_dir(d).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() { walk(&p, n) } else { *n += 1 }
    }
}

#[test]
fn deterministic() {
    assert_eq!(files(), files());
}

#[test]
fn public_has_no_leaks() {
    let reg: Value = serde_json::from_slice(REG).unwrap();
    let devs = reg["devices"].as_array().unwrap();
    let hidden: Vec<&str> = devs
        .iter()
        .filter(|d| d["public"] == false)
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert!(!hidden.is_empty());
    let mut matchers = BTreeSet::new();
    for d in devs {
        for (k, v) in d["readings"].as_object().unwrap() {
            if k == "heartbeat" {
                matchers.insert(v["matchers"].as_str().unwrap().to_string());
            } else {
                matchers.insert(v.as_str().unwrap().to_string());
            }
        }
    }
    let mut checked = 0;
    for (path, content) in files() {
        if !path.starts_with("dashboards/public/") {
            continue;
        }
        checked += 1;
        for h in &hidden {
            assert!(!content.contains(h), "{path} leaks non-public device {h}");
        }
        for m in &matchers {
            assert!(!content.contains(m.as_str()), "{path} leaks matcher {m}");
            let json_escaped = serde_json::to_string(m).unwrap();
            assert!(
                !content.contains(&json_escaped[1..json_escaped.len() - 1]),
                "{path} leaks matcher {m}"
            );
        }
        // Links point only to public screens.
        let v: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(v["corbet"]["door"], "public");
    }
    assert!(checked > 5);
}

#[test]
fn public_links_resolve_to_public_screens() {
    let out = files();
    let public: BTreeSet<String> = out
        .keys()
        .filter_map(|p| {
            p.strip_prefix("dashboards/public/")?
                .strip_suffix(".json")
                .map(String::from)
        })
        .collect();
    for (path, content) in &out {
        if !path.starts_with("dashboards/public/") {
            continue;
        }
        let mut targets = Vec::new();
        collect_links(&serde_json::from_str(content).unwrap(), &mut targets);
        for t in targets {
            assert!(public.contains(&t), "{path} links to non-public screen {t}");
        }
    }
}

fn collect_links(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(u) = m
                .get("url")
                .and_then(Value::as_str)
                .and_then(|u| u.strip_prefix("/d/"))
            {
                out.push(u.to_string());
            }
            if let Some(l) = m.get("link").and_then(Value::as_str) {
                out.push(l.to_string());
            }
            m.values().for_each(|x| collect_links(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| collect_links(x, out)),
        _ => {}
    }
}

/// Hand-checked Grafana import fields (no JSON schema available offline).
#[test]
fn grafana_shape() {
    let out = files();
    let manifest: Value = serde_json::from_str(&out["dashboards/manifest.json"]).unwrap();
    for s in manifest["screens"].as_array().unwrap() {
        let v: Value =
            serde_json::from_str(&out[&format!("dashboards/{}", s["file"].as_str().unwrap())])
                .unwrap();
        assert_eq!(v["schemaVersion"], 39);
        assert_eq!(v["uid"], s["name"]);
        assert!(v["uid"].as_str().unwrap().len() <= 40);
        let mut ids = BTreeSet::new();
        let mut tiles = BTreeSet::new();
        for p in v["panels"].as_array().unwrap() {
            assert!(ids.insert(p["id"].as_u64().unwrap()));
            assert!(matches!(
                p["type"].as_str().unwrap(),
                "stat" | "canvas" | "text"
            ));
            let g = &p["gridPos"];
            let (x, w, h) = (
                g["x"].as_u64().unwrap(),
                g["w"].as_u64().unwrap(),
                g["h"].as_u64().unwrap(),
            );
            assert!(
                w >= 1 && h >= 1 && x + w <= 24,
                "bad gridPos in {}",
                s["file"]
            );
            let steps = p["fieldConfig"]["defaults"]["thresholds"]["steps"]
                .as_array()
                .unwrap();
            assert!(steps[0]["value"].is_null());
            assert_eq!(
                p["fieldConfig"]["defaults"]["thresholds"]["mode"],
                "absolute"
            );
            let tile = p["corbet"]["tile"].as_str().unwrap();
            assert!(
                tile.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            );
            assert!(tiles.insert(tile.to_string()), "duplicate tile {tile}");
            let rec = &p["corbet"]["record"];
            assert_eq!(rec["metric"], "corbet:tile:value");
            assert_eq!(rec["labels"]["tile"], tile);
            assert_eq!(rec["labels"]["screen"], s["name"]);
            if let Some(t) = p.get("targets") {
                assert!(t[0]["expr"].as_str().is_some_and(|e| !e.is_empty()));
            }
        }
    }
}

#[test]
fn greyed_devices_have_no_queries() {
    let out = files();
    let v: Value = serde_json::from_str(&out["dashboards/internal/elitebook.json"]).unwrap();
    assert_eq!(v["corbet"]["greyed"], true);
    assert!(
        v["panels"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("targets").is_none())
    );
}

#[test]
fn cld_gets_only_alive() {
    let out = files();
    let v: Value = serde_json::from_str(&out["dashboards/internal/cld-0.json"]).unwrap();
    let tiles: Vec<_> = v["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["corbet"]["tile"].as_str().unwrap())
        .collect();
    assert_eq!(tiles, ["alive"]);
}

#[test]
fn scopes_and_public_exprs() {
    let out = files();
    for (path, content) in &out {
        if !path.starts_with("dashboards/internal/") && !path.starts_with("dashboards/public/") {
            continue;
        }
        let v: Value = serde_json::from_str(content).unwrap();
        for p in v["panels"].as_array().unwrap() {
            assert!(p["corbet"]["scope"].is_object(), "{path}: no scope");
            if path.contains("/public/")
                && let Some(t) = p.get("targets")
            {
                {
                    assert!(
                        t[0]["expr"]
                            .as_str()
                            .unwrap()
                            .starts_with("corbet:tile:value{"),
                        "{path}"
                    );
                }
            }
        }
    }
    assert!(
        !out["dashboards/internal/srv.json"].contains("\"kernel\""),
        "no kernel tile without readings.kernel"
    );
}

#[test]
fn overview_scopes() {
    let out = files();
    // both doors scope a site tile by the host names of the devices the door shows, never by `site` (alerts carry the site code, not `c`)
    let internal: Value = serde_json::from_str(&out["dashboards/internal/overview.json"]).unwrap();
    let public: Value = serde_json::from_str(&out["dashboards/public/overview.json"]).unwrap();
    for (v, home) in [(&internal, vec!["srv", "archlxc"]), (&public, vec!["srv"])] {
        for p in v["panels"].as_array().unwrap() {
            let sc = p["corbet"]["scope"].as_object().unwrap();
            assert_eq!(sc.keys().collect::<Vec<_>>(), ["host_name"], "{p}");
        }
        let t = v["panels"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["corbet"]["tile"] == "home")
            .unwrap();
        // the scope is the collected devices the count covers; archlxc is internal-only.
        assert_eq!(t["corbet"]["scope"]["host_name"], serde_json::json!(home));
    }
}

fn panel<'a>(v: &'a Value, tile: &str) -> &'a Value {
    v["panels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["corbet"]["tile"] == tile)
        .unwrap_or_else(|| panic!("no tile {tile}"))
}

fn screen(out: &cgrf::Output, path: &str) -> Value {
    serde_json::from_str(&out[&format!("dashboards/{path}.json")]).unwrap()
}

fn steps(p: &Value) -> Vec<(String, Option<f64>)> {
    p["fieldConfig"]["defaults"]["thresholds"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["color"].as_str().unwrap().to_string(),
                s["value"].as_f64(),
            )
        })
        .collect()
}

/// Finding 14: tiles turn red where cprm's bound alert fires and yellow where its attention rule fires, from the registry's `thresholds`.
#[test]
fn tile_colours_follow_the_alert_bounds() {
    let srv = screen(&files(), "internal/srv");
    let s = |c: &str, v: Option<f64>| (c.to_string(), v);
    assert_eq!(
        steps(panel(&srv, "cpu")),
        [
            s("green", None),
            s("yellow", Some(72.0)),
            s("red", Some(90.0))
        ]
    );
    assert_eq!(
        steps(panel(&srv, "ram")),
        [
            s("green", None),
            s("yellow", Some(72.0)),
            s("red", Some(90.0))
        ]
    );
    // used space: the alert is free < 5 percent, attention free < 6.25
    assert_eq!(
        steps(panel(&srv, "disk")),
        [
            s("green", None),
            s("yellow", Some(93.75)),
            s("red", Some(95.0))
        ]
    );
    assert_eq!(
        steps(panel(&srv, "io")),
        [
            s("green", None),
            s("yellow", Some(32.0)),
            s("red", Some(40.0))
        ]
    );
    // network: errors per packet in percent, the unit of the 1 percent alert (it was errors per second against 0.1 / 1)
    let net = panel(&srv, "net");
    assert_eq!(
        steps(net),
        [
            s("green", None),
            s("yellow", Some(0.8)),
            s("red", Some(1.0))
        ]
    );
    assert_eq!(net["fieldConfig"]["defaults"]["unit"], "percent");
    // another table, other colours: one source
    let other = String::from_utf8(REG.to_vec())
        .unwrap()
        .replace("\"cpu_busy_pct\": 90", "\"cpu_busy_pct\": 80")
        .replace("\"attention_share\": 0.8", "\"attention_share\": 0.5");
    let out = cgrf::generate(other.as_bytes()).unwrap();
    let srv = screen(&out, "internal/srv");
    assert_eq!(
        steps(panel(&srv, "cpu")),
        [
            s("green", None),
            s("yellow", Some(40.0)),
            s("red", Some(80.0))
        ]
    );
    assert_eq!(steps(panel(&srv, "disk"))[1], s("yellow", Some(90.0)));
    let bad = String::from_utf8(REG.to_vec())
        .unwrap()
        .replace("\"io_pressure_pct\"", "\"io_pressure\"");
    assert!(cgrf::generate(bad.as_bytes()).is_err());
}

/// Finding 14: the CPU tile is the busy share DeviceCpuSaturated compares (1 - idle / number of CPUs), not PSI and not `1 - avg(idle)`,
/// which read the counters srv sums over its 32 CPUs as one CPU.
#[test]
fn cpu_tile_is_the_alerts_busy_share() {
    let srv = screen(&files(), "internal/srv");
    let e = panel(&srv, "cpu")["targets"][0]["expr"].as_str().unwrap();
    let m = r#"job="node-exporter",cluster="srv""#;
    assert_eq!(
        e,
        format!(
            "max((1 - sum without (cpu, mode) (rate(node_cpu_seconds_total{{{m},mode=\"idle\"}}[2m])) / ((count without (cpu, mode) (node_cpu_seconds_total{{{m},mode=\"idle\"}}) >= sum without (cpu, mode) (rate(node_cpu_seconds_total{{{m}}}[2m]))) or sum without (cpu, mode) (rate(node_cpu_seconds_total{{{m}}}[2m])))) * 100)"
        )
    );
    assert!(!e.contains("pressure") && !e.contains("avg("), "{e}");
}

/// Finding 14 and the cosmetics: srv's heartbeats are jobs (backups, scrubs), not its liveness; a device without a reading of its own
/// liveness (archlxc) is alive by its heartbeat and lists no DeviceDown.
#[test]
fn heartbeats_are_liveness_only_without_a_liveness_reading() {
    let out = files();
    let srv = screen(&out, "internal/srv");
    let alive = panel(&srv, "alive");
    assert_eq!(
        alive["targets"][0]["expr"],
        "min(up{job=\"node-exporter\",cluster=\"srv\"})"
    );
    assert_eq!(alive["corbet"]["alerts"], serde_json::json!(["DeviceDown"]));
    let jobs = panel(&srv, "jobs");
    assert_eq!(
        jobs["targets"][0]["expr"],
        "(time() - max({job=\"watch-alive\"}) > bool 1800)"
    );
    assert_eq!(
        jobs["corbet"]["alerts"],
        serde_json::json!(["DeviceHeartbeatLate"])
    );
    let arch = screen(&out, "internal/archlxc");
    let tiles: Vec<_> = arch["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["corbet"]["tile"].as_str().unwrap())
        .collect();
    assert_eq!(tiles, ["alive"]);
    let alive = panel(&arch, "alive");
    assert!(
        alive["targets"][0]["expr"].as_str().unwrap().starts_with(
            "(time() - max({__name__=\"nixdeploy_receiver_recorded_timestamp_seconds\""
        )
    );
    assert_eq!(
        alive["corbet"]["alerts"],
        serde_json::json!(["DeviceHeartbeatLate"])
    );
    // cld devices: probe only, alive lists DeviceDown and nothing else; greyed devices list nothing
    assert_eq!(
        panel(&screen(&out, "internal/cld-0"), "alive")["corbet"]["alerts"],
        serde_json::json!(["DeviceDown"])
    );
    assert_eq!(
        panel(&screen(&out, "internal/elitebook"), "alive")["corbet"]["alerts"],
        serde_json::json!([])
    );
}

/// Finding 7 and the cosmetics: aggregate tiles count every firing alert of their devices except the attention rules, and list "*"
/// (any alert with the scope labels: the ported rules once they carry `host_name`) instead of a fixed list naming alerts no device has.
#[test]
fn aggregate_tiles_count_issues_not_attention() {
    let out = files();
    for (path, tile) in [
        ("internal/site.hel.pmd", "cld_0"),
        ("internal/overview", "hel_pmd"),
        ("internal/topology", "topology"),
    ] {
        let p = panel(&screen(&out, path), tile).clone();
        let e = p["targets"][0]["expr"].as_str().unwrap();
        assert!(e.starts_with("(count(ALERTS{alertstate=\"firing\",severity=\"critical\",kind!=\"attention\",host_name=~\"") && e.contains(") or vector(0)) + (count(corbet:warning_lasting{host_name=~\""), "{path}: {e}");
        assert_eq!(p["corbet"]["alerts"], serde_json::json!(["*"]), "{path}");
    }
    // no device of the example has `readings.kernel`: no screen may list DeviceKernelErrors (it listed it on every aggregate tile)
    for (path, content) in &out {
        assert!(
            !content.contains("DeviceKernelErrors"),
            "{path} lists DeviceKernelErrors"
        );
    }
}

/// Review 2026-11-16, finding 5: the topology panel is scoped like its count, by the host names of the door's live devices; `*` with
/// an empty scope matched every alert of the fleet and held the public topology at "issue".
#[test]
fn topology_scope_is_the_doors_live_devices() {
    let out = files();
    for (door, want, not) in [
        ("internal", vec!["archlxc", "srv"], "elitebook"),
        ("public", vec!["srv"], "archlxc"),
    ] {
        let v = screen(&out, &format!("{door}/topology"));
        let p = panel(&v, "topology");
        let names: Vec<&str> = p["corbet"]["scope"]["host_name"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        for w in &want {
            assert!(names.contains(w), "{door}: {w} missing from {names:?}");
        }
        assert!(!names.contains(&not), "{door}: {not} in {names:?}");
        assert_eq!(p["corbet"]["alerts"], serde_json::json!(["*"]));
        if door == "internal" {
            // the same list the count reads
            let e = p["targets"][0]["expr"].as_str().unwrap();
            assert!(
                e.contains(&format!(
                    "host_name=~\"{}\"",
                    names
                        .iter()
                        .map(|n| n.replace('.', "\\\\."))
                        .collect::<Vec<_>>()
                        .join("|")
                )),
                "{e}"
            );
        }
    }
}

/// Review 2026-11-16, finding 9: cprm's threshold checks, the same.
#[test]
fn thresholds_must_be_printable_and_inside_their_ranges() {
    let reg = String::from_utf8(REG.to_vec()).unwrap();
    let with = |k: &str, from: &str, to: &str| {
        reg.replace(&format!("\"{k}\": {from}"), &format!("\"{k}\": {to}"))
    };
    for (k, from, to) in [
        ("cpu_busy_pct", "90", "100"),
        ("memory_used_pct", "90", "0"),
        ("disk_free_pct", "5", "100"),
        ("io_pressure_pct", "40", "-1"),
        ("net_error_ratio", "0.01", "1"),
        ("attention_share", "0.8", "1"),
        ("disk_free_pct", "5", "0.00001"),
        ("cpu_busy_pct", "90", "89.123456"),
        ("attention_share", "0.8", "0.04"),
    ] {
        let r = with(k, from, to);
        assert_ne!(r, reg, "{k}");
        assert!(cgrf::generate(r.as_bytes()).is_err(), "{k} = {to} accepted");
    }
    for (k, from, to) in [
        ("cpu_busy_pct", "90", "89.1234"),
        ("attention_share", "0.8", "0.85"),
        ("net_error_ratio", "0.01", "0.0005"),
    ] {
        assert!(
            cgrf::generate(with(k, from, to).as_bytes()).is_ok(),
            "{k} = {to} refused"
        );
    }
}

/// Re-check 2026-11-16: the steps are cprm's printed levels at eight decimals. net_error_ratio 0.001 with attention_share 0.75: the
/// rule prints "> 0.00075", the tile turns yellow at 0.075 percent; free space 5 / 0.75 prints 6.66666667, the tile 93.33333333 used.
#[test]
fn steps_are_the_rules_levels_at_eight_decimals() {
    let reg = String::from_utf8(REG.to_vec())
        .unwrap()
        .replace("\"net_error_ratio\": 0.01", "\"net_error_ratio\": 0.001")
        .replace("\"attention_share\": 0.8", "\"attention_share\": 0.75");
    let out = cgrf::generate(reg.as_bytes()).unwrap();
    let srv = screen(&out, "internal/srv");
    let s = |c: &str, v: Option<f64>| (c.to_string(), v);
    assert_eq!(
        steps(panel(&srv, "net")),
        [
            s("green", None),
            s("yellow", Some(0.075)),
            s("red", Some(0.1))
        ]
    );
    assert_eq!(
        steps(panel(&srv, "disk")),
        [
            s("green", None),
            s("yellow", Some(93.33333333)),
            s("red", Some(95.0))
        ]
    );
    assert_eq!(steps(panel(&srv, "cpu"))[1], s("yellow", Some(67.5)));
}

#[test]
fn issue_count_tiles_use_the_issues_unit() {
    let out = files();
    let mut seen = 0;
    for (path, content) in &out {
        if !path.ends_with("overview.json")
            && !path.contains("site.")
            && !path.ends_with("topology.json")
        {
            continue;
        }
        let v: Value = serde_json::from_str(content).unwrap();
        for p in v["panels"].as_array().into_iter().flatten() {
            if p["corbet"]["alerts"] == serde_json::json!(["*"]) {
                assert_eq!(p["fieldConfig"]["defaults"]["unit"], "issues", "{path}");
                seen += 1;
            }
        }
    }
    assert!(seen > 0, "no issue-count tile found");
}

/// D86: every aggregate issue-count tile (internal doors, where the expression is visible) lists "*" and scopes to exactly the devices
/// its count covers, so cmqt colours it by the worst severity instead of a count threshold.
#[test]
fn every_aggregate_count_carries_star_and_its_devices_scope() {
    let out = files();
    let mut seen = 0;
    for (path, content) in &out {
        if !path.starts_with("dashboards/internal/") {
            continue;
        }
        let v: Value = serde_json::from_str(content).unwrap();
        for p in v["panels"].as_array().unwrap() {
            let Some(e) = p["targets"][0]["expr"].as_str() else {
                continue;
            };
            if !e.contains("warning_lasting") {
                continue;
            }
            seen += 1;
            assert_eq!(p["corbet"]["alerts"], serde_json::json!(["*"]), "{path}");
            let names: Vec<String> = p["corbet"]["scope"]["host_name"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().replace('.', "\\\\."))
                .collect();
            assert!(!names.is_empty(), "{path}: empty scope");
            assert!(
                e.contains(&format!("host_name=~\"{}\"", names.join("|"))),
                "{path}: scope differs from count {e}"
            );
        }
    }
    assert!(seen >= 3, "only {seen} aggregate tiles found");
}

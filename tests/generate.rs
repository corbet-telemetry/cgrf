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
    let internal: Value = serde_json::from_str(&out["dashboards/internal/overview.json"]).unwrap();
    for p in internal["panels"].as_array().unwrap() {
        let sc = p["corbet"]["scope"].as_object().unwrap();
        assert_eq!(sc.len(), 1);
        assert!(sc.contains_key("site"));
    }
    let public: Value = serde_json::from_str(&out["dashboards/public/overview.json"]).unwrap();
    let home = public["panels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["corbet"]["scope"]["site"] == "0x2A")
        .unwrap();
    // archlxc and the office VMs are internal-only.
    assert_eq!(
        home["corbet"]["scope"]["host_name"],
        serde_json::json!(["srv", "elitebook"])
    );
}

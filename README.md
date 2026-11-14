# cgrf

Generates the status dashboards of the observability stack from `registry.json`, in a strict subset of the Grafana
dashboard JSON format. The contract is `CONTRACTS.md` sections 1, 3 and 3a (observability task).

```
cgrf --registry registry.json --out <dir>
```

Writes `<dir>/dashboards/internal/<screen>.json`, `<dir>/dashboards/public/<screen>.json` and
`<dir>/dashboards/manifest.json`. Output is deterministic (sorted keys, stable order); the generation id is the SHA-256
of the exact registry bytes.

## Screens

| Screen | Content |
|---|---|
| `<device>` | tiles of 3a that the device's `readings` can feed; `collected:false` gives all seven tiles greyed, without queries |
| `site.<code>` | one tile per device of the site: count of firing alerts of that device (green 0, red 1+) |
| `overview` | one tile per site: count of firing alerts over the site's collected devices |
| `topology` | one `canvas` panel; `corbet.topology` holds nodes, edges (`pair`, `parent`) and brackets (clusters, `vultr`) |

Public door: only `public:true` devices; sites without a public device are dropped; edges, brackets and links only
between public screens. Public tiles carry no readings matcher: their query is the recorded series
`corbet:tile:value{screen=...,tile=...}`. Public aggregate tiles use `ALERTS` over public device names only.
Greyed = `personal` or not `collected`.

## Tile expressions (M = the device's matchers; thresholds colour only, an issue is a firing alert)

| Tile | Expression | Unit | Thresholds (yellow / red) |
|---|---|---|---|
| `alive` | product of: `min(up{M_node})`, `min(probe_success{M_probe})`, `(time() - max(timestamp({M_hb})) < bool deadline_s)` for each reading present | 0/1 | red below 1 |
| `cpu` | `100 * max(rate(node_pressure_cpu_waiting_seconds_total{M}[5m])) or 100 * (1 - avg(rate(node_cpu_seconds_total{M,mode="idle"}[5m])))` (PSI first, busy share as fallback) | percent | 20 / 50 |
| `ram` | `100 * (1 - sum(node_memory_MemAvailable_bytes{M}) / sum(node_memory_MemTotal_bytes{M}))` | percent | 80 / 92 |
| `disk` | `max(100 * (1 - node_filesystem_avail_bytes{M,fstype!~real} / node_filesystem_size_bytes{M,fstype!~real}))`, real = not tmpfs/overlay/squashfs/ramfs/devtmpfs | percent | 80 / 90 |
| `io` | `100 * max(rate(node_pressure_io_waiting_seconds_total{M}[5m]))` | percent | 20 / 50 |
| `net` | `sum(rate(node_network_receive_errs_total{M}[5m])) + sum(rate(node_network_transmit_errs_total{M}[5m]))` | errors/s | 0.1 / 1 |
| `kernel` | only with `readings.kernel` (K): `sum(increase({K}[1h]))` | count | red at 1 |
| aggregate | `count(ALERTS{alertstate="firing",host_name=~"a\|b"}) or vector(0)` | count | red at 1 |

Only `alive` is fed by `probe` or `heartbeat`; `kernel` needs `readings.kernel`; the rest need `node`. Public panels query `corbet:tile:value` for every tile (contract 3b). Every panel has `corbet.scope` (`host_name` on device and site tiles, `site` on internal overview tiles, `site` plus the site's public `host_name` list on public ones, `{}` on the topology canvas: CONTRACT QUESTION, it spans all devices).
(`corbet:tile:value`, labels `screen`, `tile`) and the alert names of 3a (empty on greyed tiles, aggregates list all eight).

## Tests

`cargo test`: golden files (`tests/golden`, regenerate with `UPDATE_GOLDEN=1`), determinism, public leak test (no
non-public device name, no readings matcher in any public file, links only to public screens) and a structural Grafana
check (schemaVersion 39, 24-column gridPos, unique panel ids, thresholds start with `value: null`). No Grafana JSON
schema was available offline, so import compatibility is hand-checked fields only, not validated against the schema.

## CONTRACT QUESTIONs

3. (settled) `kernel` exists only with `readings.kernel`: `sum(increase({K}[1h]))`; no fallback.
4. The `vultr` bracket lists all collected devices (the box observes every device); `mesh` and outpost links of the mockup are not edges (edges are device to device).
5. Public tiles query `corbet:tile:value` (contract 3 says "PromQL over the raw series"), because matchers must not reach the public files.
6. Manifest `file` is relative to `dashboards/` (`internal/srv.json`).
7. Aggregate tiles (site, overview, topology) list all eight alert names with `pages:false`.

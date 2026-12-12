# cgrf

<!-- ccid:security:begin (rendered by ccid render; do not edit by hand) -->
**Security and dependencies:** watched by Renovate (with OSV vulnerability alerts); an update is merged only when its tests pass. See the [security policy](SECURITY.md).
<!-- ccid:security:end -->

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
| `<device>` | tiles of 3a that the device's `readings` can feed; `collected:false` gives seven tiles greyed (all but `jobs`), without queries |
| `site.<code>` | one tile per device of the site: count of firing alerts (attention rules excluded) of that device (green 0, red 1+) |
| `overview` | one tile per site: count of firing alerts (attention rules excluded) over the site's collected devices |
| `topology` | one `canvas` panel; `corbet.topology` holds nodes, edges (`pair`, `parent`) and brackets (clusters, `vultr`) |

Public door: only `public:true` devices; sites without a public device are dropped; edges, brackets and links only
between public screens. Public tiles carry no readings matcher: their query is the recorded series
`corbet:tile:value{screen=...,tile=...}`. Public aggregate tiles use `ALERTS` over public device names only.
Greyed = `personal` or not `collected`.

## Tile expressions (M = the device's matchers; thresholds colour only, an issue is a firing alert)

Every device tile shows the maximum of the reading its bound alert compares (cprm `alerts.rs`), and its colours come from the
registry's `thresholds`, the table cprm bounds its alerts with (cprm's checks, the same: percentages in (0, 100), the ratio and the
attention share in (0, 1), at most four decimals, `disk_free_pct / attention_share` below 100; a step is the rule's printed level,
eight decimals on the rule's own scale): red from the alert's bound, yellow from the attention level
(`attention_share` of the bound, for free space the bound divided by it). Today: 72 / 90 (cpu, ram), 93.75 / 95 used (disk: free
below 6.25 / 5), 32 / 40 (io), 0.8 / 1 percent (net).

| Tile | Expression | Unit | Alerts |
|---|---|---|---|
| `alive` | product of `min(up{M_node})`, `min(probe_success{M_probe})`; a device with neither (archlxc today) is alive by its heartbeats: `(time() - max({M_hb}) < bool deadline_s)` each | 0/1, red below 1 | `DeviceDown` with node or probe, else `DeviceHeartbeatLate` |
| `jobs` | only with node or probe AND heartbeats (srv: backups, scrubs): the number of late ones, sum of `(time() - max({M_hb}) > bool deadline_s)` | count, red at 1 | `DeviceHeartbeatLate` |
| `cpu` | `max(` cprm's busy share `(1 - idle / number of CPUs) * 100)` over a 2m rate | percent | `DeviceCpuSaturated` |
| `ram` | `max(100 - (node_memory_MemAvailable_bytes{M} / node_memory_MemTotal_bytes{M} * 100))` | percent | `DeviceMemoryLow` |
| `disk` | `max((100 - avail / size * 100) unless (node_filesystem_readonly == 1))` over cprm's real filesystems | percent used | `DeviceDiskFull` |
| `io` | `max(rate(node_pressure_io_waiting_seconds_total{M}[5m]) * 100)` | percent | `DeviceIoSaturated` |
| `net` | `100 * max(` errors per packet of each interface and direction over 2m `)` (`label_replace` keeps receive and transmit apart) | percent | `DeviceNetErrors` |
| `kernel` | only with `readings.kernel` (K): `sum(increase({K}[1h]))` | count, red at 1 | `DeviceKernelErrors` |
| aggregate | `count(ALERTS{alertstate="firing",kind!="attention",host_name=~"a\|b"}) or vector(0)` | count, red at 1 | `*` |

Aggregate tiles (site, overview, topology) count and match every firing alert with their devices' `host_name`, the rules ported from
Vultr too once they carry `host_name`, except the attention rules (`kind="attention"`, the early warning that only steers the foveal
collection). Their `corbet.alerts` is `["*"]`: any alert name. Scopes are `host_name` only: the device on device and site tiles, the
door's devices of the site on overview tiles (public: the public ones only), the door's live devices on the topology canvas (the list its
count reads; an empty scope with `*` would match every alert of the fleet). A `site` scope never matched:
the alerts carry the site code, the registry's key is `c`.

Public panels query `corbet:tile:value` for every tile (contract 3b). Every panel carries its record (`corbet:tile:value`, labels
`screen`, `tile`) and its alert names (empty on greyed tiles).

## Tests

`cargo test`: golden files (`tests/golden`, regenerate with `UPDATE_GOLDEN=1`), determinism, public leak test (no
non-public device name, no readings matcher in any public file, links only to public screens) and a structural Grafana
check (schemaVersion 39, 24-column gridPos, unique panel ids, thresholds start with `value: null`). No Grafana JSON
schema was available offline, so import compatibility is hand-checked fields only, not validated against the schema.

## Releases

Each release is one static Linux binary, `cgrf-v<version>-x86_64-unknown-linux-musl`, with a `SHA256SUMS` file, on the forge's
release page. It needs no libraries at run time: download it, compare the checksum, and run it (`cgrf --version` names the
release). A release is built from the tagged commit by `.ci/release-build.sh`, only when one is dispatched.

## CONTRACT QUESTIONs

3. (settled) `kernel` exists only with `readings.kernel`: `sum(increase({K}[1h]))`; no fallback.
4. The `vultr` bracket lists all collected devices (the box observes every device); `mesh` and outpost links of the mockup are not edges (edges are device to device).
5. Public tiles query `corbet:tile:value` (contract 3 says "PromQL over the raw series"), because matchers must not reach the public files.
6. Manifest `file` is relative to `dashboards/` (`internal/srv.json`).
7. Aggregate tiles (site, overview, topology) list `*` (any alert but attention) with `pages:false`.

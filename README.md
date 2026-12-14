# syphon

[![CI](https://github.com/butlerx/syphon/actions/workflows/ci.yml/badge.svg)](https://github.com/butlerx/syphon/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/syphon?style=flat-square)](https://crates.io/crates/syphon)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache%202.0-yellow.svg)](./LICENSE)

> Versatile metrics processor, proxy and forwarder

syphon accepts graphite, Prometheus, OpenTelemetry, OpenMetrics and StatsD
metrics traffic and routes it on, translating between them. Every
uploader sees every metric and sends on the ones whose path matches its pattern,
so one stream can fan out to several backends.

| Receivers | Uploaders |
|---|---|
| Graphite plaintext over TCP and UDP | Graphite plaintext over TCP and UDP |
| Promiscuous UDP: copy traffic sent to a port another process owns (Linux) | [carbon-clickhouse](https://github.com/go-graphite/carbon-clickhouse) gRPC |
| OpenTelemetry OTLP over gRPC and HTTP | OpenTelemetry OTLP over gRPC |
| OpenMetrics or Prometheus text, pushed over HTTP | OpenMetrics or Prometheus text, pushed over HTTP (e.g. a Pushgateway) |
| Prometheus remote write | A `/metrics` endpoint for Prometheus to scrape |
| StatsD and DogStatsD over UDP, aggregated per interval | StatsD over UDP, with DogStatsD tags |
| A file, read once at start-up | Append to a file |

An uploader gives each send 10 seconds. A failed send is retried twice, after
200ms and then 400ms, before the batch is dropped. Meanwhile new metrics queue,
up to `[uploader] buffer` (100,000) per uploader; past that the oldest are
dropped.

It also reports its own metrics, through any uploader: see
[Internal metrics](#internal-metrics).

## Install

From crates.io:

```sh
cargo install syphon
```

Or download a binary for Linux or macOS from the
[releases page](https://github.com/butlerx/syphon/releases).

Or build the container image:

```sh
docker build -t syphon .
docker run -p 2003:2003 -p 2003:2003/udp syphon
```

## Usage

```console
$ syphon --help
Versatile metrics processor, proxy and forwarder

Usage: syphon [OPTIONS]

Options:
  -c, --config <CONFIG>  Config file to load [default: configs/config.toml]
  -p, --print            Print the default config and exit
  -v...                  More logging: -v for debug, -vv for trace. `RUST_LOG` overrides
  -q                     Only log errors
  -h, --help             Print help (see more with '--help')
  -V, --version          Print version
```

`syphon --print > config.toml` writes a starting config. On SIGTERM or Ctrl-C,
syphon stops receiving, sends what's queued, then exits.

## Configuration

Every section is optional. [`configs/config.toml`](configs/config.toml) shows the
defaults with comments.

```toml
[metric]
interval = "1m"

[tcp]
listen = "0.0.0.0:2003"

[udp]
listen = "0.0.0.0:2003"
mode   = "normal"           # "promiscuous": Linux only, needs CAP_NET_RAW

[prometheus]
enabled = true
listen  = "0.0.0.0:2006"    # remote_write url: http://<host>:2006/write

[[uploader.tcp]]
host    = "carbon.internal"
port    = 2003

[[uploader.grpc]]
host    = "clickhouse.internal"
port    = 2005
pattern = "^app\\."         # regex on the metric path
```

### Internal metrics

Every `[metric] interval`, and once more on shutdown, syphon reports its own
metrics. Names and attributes follow the OpenTelemetry semantic conventions;
every series has `host.name`, and uploader series have `otel.component.type`
(e.g. `tcp`) and `otel.component.name` (e.g. `tcp.0`). Counters count up from
start-up.

| Metric | Type | Notes |
|---|---|---|
| `syphon.receiver.data_point.received` | counter | `otel.component.type` is the receiver |
| `syphon.uploader.data_point.exported` | counter | `error.type` is `timeout` or `send` when every attempt failed |
| `syphon.uploader.data_point.dropped` | counter | `error.type` is `lagged` or `queue_full` |
| `syphon.uploader.retries` | counter | batches sent again after a failure |
| `syphon.uploader.queue.size` | gauge | metrics waiting to be sent |
| `syphon.uploader.queue.capacity` | gauge | the uploader's `buffer` |
| `syphon.uploader.send.duration` | histogram | seconds per batch, retries included: `_bucket` with `le`, `_sum`, `_count` |

By default they go through `[uploader]`'s uploaders like any other metric. To
send them elsewhere, in any format, give `[metric]` its own uploaders, with the
same tables as `[uploader]`:

```toml
[[metric.uploader.exporter]]
listen = "0.0.0.0:9090"     # syphon_uploader_data_point_exported{...} on /metrics
```

Each has a description. Prometheus and OpenMetrics output write the dots as
underscores and add `_total` to counters, with `# HELP` and `# TYPE` lines.

### Environment variables

`SYPHON_` variables override single values from the config file. Join the key
path with `__`, and write dashes as underscores:

```sh
SYPHON_UDP__LISTEN=0.0.0.0:2003
SYPHON_SHUTDOWN_TIMEOUT=10s
SYPHON_OTLP__GRPC_LISTEN=0.0.0.0:4317
```

An unknown `SYPHON_` key or an invalid value stops syphon at start-up.
Uploaders are lists, so they can only be set in the file.

### Prometheus

Point Prometheus's `remote_write` at the receiver. `__name__` becomes the
graphite path and the other labels become tags, percent-encoded so they can't
break graphite syntax:

```yaml
remote_write:
  - url: http://syphon:2006/write
```

### Naming across formats

Graphite paths and tags are the common form. Histograms and summaries from
OTLP, OpenMetrics and Prometheus use Prometheus suffixes (`_bucket` with an `le`
tag, `_sum`, `_count`, a `quantile` tag), so a series looks the same whichever
way it arrived. Tag values are percent-encoded where they'd break graphite's
`;` and `=` syntax. Going out to OpenMetrics, characters a metric name can't
hold become `_`: `app.requests` is served as `app_requests`.

### Types and descriptions

Where a source says what a metric is, syphon keeps it:

| Source | Type | Description |
|---|---|---|
| OpenMetrics or Prometheus text | `# TYPE` | `# HELP` |
| OTLP | gauge; counter for a monotonic cumulative sum; histogram; summary | `description` |
| StatsD | gauge: every value restarts each interval | none |
| Internal metrics | counter, gauge or histogram | yes |
| Graphite, Prometheus remote write | unknown | none |

OpenMetrics and Prometheus output write `# HELP` and `# TYPE` per family (none
for unknown), and counters end in `_total`. OTLP output sends counters as
cumulative monotonic sums, and regroups histogram and summary series into real
data points when all of a point's series are in the same batch; otherwise, and
for unknown types, it sends gauges. Graphite, carbon gRPC and StatsD output
carry no types.

### OpenTelemetry

Point an SDK or collector's OTLP exporter at the receiver
(`grpc://syphon:4317` or `http://syphon:4318`). Resource and data point
attributes become tags. The OTLP uploader sends every metric as a gauge from a
`service.name=syphon` resource.

### StatsD

Each interval, counters report their sum (scaled by the sample rate), gauges
their last value (and keep it), sets their distinct count, and timers,
histograms and distributions `.count`, `.sum`, `.mean`, `.lower`, `.upper`,
`.median` and `.p<N>` for each configured percentile. DogStatsD `#tags`
become tags.

### Promiscuous UDP

With `mode = "promiscuous"` syphon doesn't bind the port. It reads a raw socket
and copies every UDP packet addressed to it, so it can sit beside a carbon relay
that already owns port 2003. It needs Linux and `CAP_NET_RAW`:

```sh
sudo setcap cap_net_raw+ep "$(command -v syphon)"
```

## Development

Tools are pinned with [mise](https://mise.jdx.dev):

```sh
mise install
mise run hooks   # install the git hooks, once per clone
mise run check   # format, lint, test, audit
```

## Licence

Copyright © 2020 [Cian Butler](https://github.com/butlerx). [Apache 2.0](./LICENSE).

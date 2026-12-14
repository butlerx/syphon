# syphon

[![CI](https://github.com/butlerx/syphon/actions/workflows/ci.yml/badge.svg)](https://github.com/butlerx/syphon/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/syphon?style=flat-square)](https://crates.io/crates/syphon)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache%202.0-yellow.svg)](./LICENSE)

> Versatile metrics processor, proxy and forwarder

syphon accepts graphite, Prometheus, OpenTelemetry, OpenMetrics and StatsD
metrics and routes them on, translating between formats. Use it to relay
graphite to several backends, bridge Prometheus remote write or OTLP into
graphite, or turn StatsD into a Prometheus scrape endpoint. It reports its own
throughput, retries and drops as [internal metrics](#internal-metrics).

## Quick start

```sh
cargo install syphon
syphon --print > config.toml
syphon --config config.toml
```

With the default config, syphon listens for graphite plaintext on
`127.0.0.1:2003` (TCP and UDP) and appends every metric to
`metrics_received.txt`. Send it one:

```sh
echo "app.requests 42 $(date +%s)" | nc -w1 127.0.0.1 2003
cat metrics_received.txt
```

Then turn on the receivers you need and swap the file uploader for real
destinations. See [Recipes](#recipes).

## What it speaks

Each receiver and uploader is a section in the config file. Receivers are off
unless noted; every uploader table can be repeated.

| Receiver                                                                       | Section         | Default listen                     |
| ------------------------------------------------------------------------------ | --------------- | ---------------------------------- |
| Graphite plaintext, TCP; or promiscuous copy of another process's port (Linux) | `[tcp]`         | `127.0.0.1:2003` (on)              |
| Graphite plaintext, UDP; or promiscuous copy of another process's port (Linux) | `[udp]`         | `127.0.0.1:2003` (on)              |
| Prometheus remote write                                                        | `[prometheus]`  | `127.0.0.1:2006`, path `/write`    |
| OpenTelemetry OTLP, gRPC and HTTP                                              | `[otlp]`        | `127.0.0.1:4317`, `127.0.0.1:4318` |
| OpenMetrics or Prometheus text, POST or PUT                                    | `[openmetrics]` | `127.0.0.1:2007`                   |
| StatsD and DogStatsD, UDP, aggregated per interval                             | `[statsd]`      | `127.0.0.1:8125`                   |
| A file of graphite lines, read once at start-up                                | `[file]`        | —                                  |

| Uploader                                                                   | Section                    |
| -------------------------------------------------------------------------- | -------------------------- |
| Graphite plaintext, TCP                                                    | `[[uploader.tcp]]`         |
| Graphite plaintext, UDP                                                    | `[[uploader.udp]]`         |
| [carbon-clickhouse](https://github.com/go-graphite/carbon-clickhouse) gRPC | `[[uploader.grpc]]`        |
| OpenTelemetry OTLP, gRPC                                                   | `[[uploader.otlp]]`        |
| OpenMetrics or Prometheus text, pushed (e.g. a Pushgateway)                | `[[uploader.openmetrics]]` |
| A `/metrics` endpoint for Prometheus to scrape                             | `[[uploader.exporter]]`    |
| StatsD over UDP, with DogStatsD tags                                       | `[[uploader.statsd]]`      |
| Append graphite lines to a file                                            | `[[uploader.file]]`        |

Every uploader sees every metric and sends the ones whose path matches its
`pattern` regex (default: everything), so one stream can fan out to several
backends.

## Install

From crates.io:

```sh
cargo install syphon
```

Or download a binary for Linux (x86_64, aarch64) or macOS (Intel, Apple silicon)
from the [releases page](https://github.com/butlerx/syphon/releases).

Or build the container image. It uses the default config, listening on every
interface:

```sh
docker build -t syphon .
docker run -p 2003:2003 -p 2003:2003/udp syphon
```

To use your own config, mount it over `/etc/syphon/config.toml`.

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

On SIGTERM or Ctrl-C, syphon stops receiving, sends what's queued, then exits.
It waits at most `shutdown-timeout` (25s).

## Recipes

Each recipe is a complete config. A receiver section left out keeps its default;
the only uploaders are the ones the file lists. `syphon --print` shows all of
them with comments, and [`configs/config.toml`](configs/config.toml) is the same
file.

### Relay graphite to several backends

```toml
[tcp]
listen = "0.0.0.0:2003"

[udp]
listen = "0.0.0.0:2003"

[[uploader.tcp]]
enabled = true
host    = "carbon-a.internal"
port    = 2003

[[uploader.grpc]]
enabled = true
host    = "clickhouse.internal"
port    = 2005
pattern = "^app\\."         # only app.* goes to ClickHouse
```

### Prometheus remote write into graphite

```toml
[prometheus]
enabled = true
listen  = "0.0.0.0:2006"

[[uploader.tcp]]
enabled = true
host    = "carbon.internal"
port    = 2003
```

In Prometheus:

```yaml
remote_write:
  - url: http://syphon:2006/write
```

`__name__` becomes the graphite path and the other labels become tags.

### StatsD and OTLP in, Prometheus scrape out

```toml
[statsd]
enabled = true
listen  = "0.0.0.0:8125"

[otlp]
enabled     = true
grpc-listen = "0.0.0.0:4317"
http-listen = "0.0.0.0:4318"

[[uploader.exporter]]
enabled = true
listen  = "0.0.0.0:9464"     # scrape http://syphon:9464/metrics
```

Point an SDK or collector's OTLP exporter at `grpc://syphon:4317` or
`http://syphon:4318`.

### Snoop on a carbon relay's port

```toml
[tcp]
listen = "0.0.0.0:2003"
mode   = "promiscuous"

[udp]
listen = "0.0.0.0:2003"
mode   = "promiscuous"
```

syphon doesn't bind the port. It reads a raw socket and copies every packet
addressed to it, so it can sit beside a carbon relay that already owns
port 2003. For TCP it puts each connection's segments back in order and cuts
them into lines. Only another process can accept the connections, so with
nothing listening on the port there's nothing to copy. The copy is best effort:
if the kernel drops a segment before syphon reads it, the line it broke is lost
and syphon picks up at the next newline, as it does for a connection it joins
mid-stream. It needs Linux and `CAP_NET_RAW`:

```sh
sudo setcap cap_net_raw+ep "$(command -v syphon)"
```

## Configuration

### Delivery

An uploader gives each send 10 seconds. A failed send is retried twice, after
200ms and then 400ms, before the batch is dropped. Meanwhile new metrics queue,
up to `[uploader] buffer` (100,000) per uploader.

Once an uploader's queue is half full, receivers wait for it, as long as its
sends are succeeding: a large file or a burst of pushes is slowed to the
destination's pace, not dropped. HTTP pushes get their response later, TCP
senders see the connection slow down, and UDP datagrams wait in the kernel's
receive buffer (syphon asks for 8 MiB, capped by `net.core.rmem_max`). An
uploader whose last send failed, or whose send has run longer than a second,
isn't waited for. Its queue fills and then drops the oldest. Drops and failures
show up in the [internal metrics](#internal-metrics).

The TCP receiver closes connections idle for 10 minutes, and takes at most
10,000 at once.

### Environment variables

`SYPHON_` variables override single values from the config file. Join the key
path with `__`, and write dashes as underscores:

```sh
SYPHON_UDP__LISTEN=0.0.0.0:2003
SYPHON_SHUTDOWN_TIMEOUT=10s
SYPHON_OTLP__GRPC_LISTEN=0.0.0.0:4317
```

An unknown `SYPHON_` key or an invalid value stops syphon at start-up. Uploaders
are lists, so they can only be set in the file.

### Internal metrics

Every `[metric] interval`, and once more on shutdown, syphon reports its own
metrics. Names and attributes follow the OpenTelemetry semantic conventions;
every series has `host.name`, and uploader series have `otel.component.type`
(e.g. `tcp`) and `otel.component.name` (e.g. `tcp.0`). Counters count up from
start-up.

| Metric                                | Type      | Notes                                                                      |
| ------------------------------------- | --------- | -------------------------------------------------------------------------- |
| `syphon.receiver.data_point.received` | counter   | `otel.component.type` is the receiver                                      |
| `syphon.uploader.data_point.exported` | counter   | `error.type` is `timeout` or `send` when every attempt failed              |
| `syphon.uploader.data_point.dropped`  | counter   | `error.type` is `lagged` or `queue_full`                                   |
| `syphon.uploader.retries`             | counter   | batches sent again after a failure                                         |
| `syphon.uploader.queue.size`          | gauge     | metrics waiting to be sent                                                 |
| `syphon.uploader.queue.capacity`      | gauge     | the uploader's `buffer`                                                    |
| `syphon.uploader.send.duration`       | histogram | seconds per batch, retries included: `_bucket` with `le`, `_sum`, `_count` |

By default they go through `[uploader]`'s uploaders like any other metric. To
send them elsewhere, in any format, give `[metric]` its own uploaders, with the
same tables as `[uploader]`:

```toml
[[metric.uploader.exporter]]
listen = "0.0.0.0:9090"     # syphon_uploader_data_point_exported{...} on /metrics
```

Each has a description and a unit: `s` for the duration, annotations such as
`{data_point}` for counts. Prometheus and OpenMetrics output write the dots as
underscores, end the duration with `_seconds` and counters with `_total`, and
add `# HELP` and `# TYPE` lines: `syphon_uploader_send_duration_seconds_bucket`,
`syphon_uploader_retries_total`.

## How formats map

### Naming across formats

Graphite paths and tags are the common form. Histograms and summaries from OTLP,
OpenMetrics and Prometheus use Prometheus suffixes (`_bucket` with an `le` tag,
`_sum`, `_count`, a `quantile` tag), so a series looks the same whichever way it
arrived. Tags are kept as they arrived and passed on unchanged to OTLP,
OpenMetrics and Prometheus. Only graphite output percent-encodes, and only what
its syntax forbids: whitespace and `;` anywhere, `!` `^` `=` in a tag name, and
a leading `~` in a tag value. `route=/a` stays `route=/a`. Going out to
OpenMetrics, characters a metric name can't hold become `_`: `app.requests` is
served as `app_requests`.

### Types, descriptions and units

Where a source says what a metric is, syphon keeps it:

| Source                            | Type                                                              | Description   | Unit     |
| --------------------------------- | ----------------------------------------------------------------- | ------------- | -------- |
| OpenMetrics text                  | `# TYPE`                                                          | `# HELP`      | `# UNIT` |
| Prometheus text                   | `# TYPE`                                                          | `# HELP`      | none     |
| OTLP                              | gauge; counter for a monotonic cumulative sum; histogram; summary | `description` | `unit`   |
| StatsD                            | gauge: every value restarts each interval                         | none          | none     |
| Internal metrics                  | counter, gauge or histogram                                       | yes           | yes      |
| Graphite, Prometheus remote write | unknown                                                           | none          | none     |

OpenMetrics and Prometheus output write `# HELP` and `# TYPE` per family (none
for unknown), and counters end in `_total`. A family's name ends with its unit
as a word, as the OpenTelemetry Prometheus exporter does: `http.server.duration`
in `s` is `http_server_duration_seconds`, `By/s` is `bytes_per_second`, and
annotations such as `{request}` are dropped. OpenMetrics output also writes
`# UNIT` for counters, gauges and unknown types. Histograms and summaries carry
the unit only in their names, because openmetrics-parser, which syphon's own
receiver uses, rejects `# UNIT` on them. OTLP output sends the unit as a UCUM
code, so `seconds` from OpenMetrics becomes `s`. OTLP output sends counters as
cumulative monotonic sums, and regroups histogram and summary series into real
data points when all of a point's series are in the same batch; otherwise, and
for unknown types, it sends gauges. Graphite, carbon gRPC and StatsD output
carry no types.

### OpenTelemetry

Resource and data point attributes become tags. The OTLP uploader sends from a
`service.name=syphon` resource.

### StatsD

Each interval, counters report their sum (scaled by the sample rate), gauges
their last value (and keep it, until not set for 5 minutes), sets their distinct
count, and timers,
histograms and distributions `.count`, `.sum`, `.mean`, `.lower`, `.upper`,
`.median` and `.p<N>` for each configured percentile. DogStatsD `#tags` become
tags.

## Development

Tools are pinned with [mise](https://mise.jdx.dev):

```sh
mise install
mise run hooks   # install the git hooks, once per clone
mise run check   # format, lint, test, audit
```

## Licence

Copyright © 2020 [Cian Butler](https://github.com/butlerx).
[Apache 2.0](./LICENSE).

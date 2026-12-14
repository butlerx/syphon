# syphon

[![CI](https://github.com/butlerx/syphon/actions/workflows/ci.yml/badge.svg)](https://github.com/butlerx/syphon/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/syphon?style=flat-square)](https://crates.io/crates/syphon)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache%202.0-yellow.svg)](./LICENSE)

> Versatile metrics processor, proxy and forwarder

syphon accepts graphite and prometheus metrics traffic and routes it on. Every
uploader sees every metric and sends on the ones whose path matches its pattern,
so one stream can fan out to several backends.

| Receivers | Uploaders |
|---|---|
| Graphite plaintext over TCP | Graphite plaintext over TCP |
| Graphite plaintext over UDP | Graphite plaintext over UDP |
| Promiscuous UDP: copy traffic sent to a port another process owns (Linux) | [carbon-clickhouse](https://github.com/go-graphite/carbon-clickhouse) gRPC |
| Prometheus remote write | Append to a file |
| A file, read once at start-up | |

It also reports its own counters (metrics received, sent, dropped and failed, per
receiver and uploader) as graphite metrics.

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
endpoint = "local"          # or "tcp://host:port" / "udp://host:port"
interval = "1m"
prefix   = "syphon.{host}"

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

### Prometheus

Point Prometheus's `remote_write` at the receiver. `__name__` becomes the
graphite path and the other labels become tags, percent-encoded so they can't
break graphite syntax:

```yaml
remote_write:
  - url: http://syphon:2006/write
```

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

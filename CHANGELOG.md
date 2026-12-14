# Changelog

## [0.2.0](https://github.com/butlerx/syphon/compare/v0.1.0...v0.2.0) (2026-12-14)


### ⚠ BREAKING CHANGES

* a slow but working destination now slows receivers instead of dropping metrics.
* OpenMetrics and Prometheus names of metrics with units gain a unit suffix: syphon_uploader_send_duration is now syphon_uploader_send_duration_seconds.
* graphite output no longer percent-encodes characters such as `/`, `:` or `+`: route=%2Fa is now route=/a.
* counters served as OpenMetrics or Prometheus text now end in _total, e.g. an OTLP sum http.requests becomes http_requests_total, and families gain # TYPE lines.
* [metric] endpoint and prefix are removed; use [[metric.uploader.tcp]] or [[metric.uploader.udp]] for a carbon endpoint. Internal metrics follow the OpenTelemetry semantic conventions: syphon.receiver.data_point.received, syphon.uploader.data_point.exported, syphon.uploader.data_point.dropped, syphon.uploader.retries, syphon.uploader.queue.size, syphon.uploader.queue.capacity and syphon.uploader.send.duration, tagged otel.component.type, otel.component.name and host.name. Counters are now cumulative from start-up instead of counting since the last report, so graph them with a rate or derivative. See [Internal metrics](https://github.com/butlerx/syphon#internal-metrics).
* Error::ParseConfig's source is now a config::ConfigError, not a toml::de::Error.
* config keys are kebab-case. In [otlp], grpc_listen and http_listen are now grpc-listen and http-listen.
* invalid config keys are now rejected, uploader ports must be 0-65535, and the file receiver reads its file once instead of spinning at EOF.

### Features

* carry metric types and descriptions through to typed outputs ([33d30f3](https://github.com/butlerx/syphon/commit/33d30f3baf0bcd6163497030e5a84cc147f4a5c9))
* carry units from OpenMetrics, OTLP and internal metrics ([a9b6994](https://github.com/butlerx/syphon/commit/a9b6994cc9805fa01667a7bdb839edb2ca74036e))
* harden HTTP receivers with tower-http layers ([2ebd2c3](https://github.com/butlerx/syphon/commit/2ebd2c37cfc3be46debc05bdb96738feaed8d8a2))
* OpenTelemetry, OpenMetrics and StatsD receivers and uploaders ([0ca726c](https://github.com/butlerx/syphon/commit/0ca726c606f2fc6c79a7e9460b560f3323df0bb4))
* override config values with SYPHON_ environment variables ([c66ae74](https://github.com/butlerx/syphon/commit/c66ae743db3a97079951d58ed587524c3e800fc6))
* promiscuous TCP listening ([cee2ede](https://github.com/butlerx/syphon/commit/cee2ede970d5fa57d10952768a8a89cc4ac311f9)), closes [#5](https://github.com/butlerx/syphon/issues/5)
* report internal metrics through the metrics crate, to any uploader ([4b80be3](https://github.com/butlerx/syphon/commit/4b80be3dc8bafd24fda8c73b91f351b81efdaec8))
* retry and time out uploads with tower layers ([053008e](https://github.com/butlerx/syphon/commit/053008eb4edb5c06011600b80adae45ce3610828))
* rewrite on tokio 1 with prometheus, promiscuous UDP and internal metrics ([aedd61c](https://github.com/butlerx/syphon/commit/aedd61cdca1f684f392dc23ed813cf5053f71209))


### Bug Fixes

* end the promiscuous receiver's warn arm with a semicolon ([ea47fdf](https://github.com/butlerx/syphon/commit/ea47fdf7b54a3539425addee6c17c447209f8fe6))
* keep reading metrics while an upload retries ([ad95602](https://github.com/butlerx/syphon/commit/ad95602cce91fe9af368d5f5a49dab7f43beffd4))
* keep tags raw; escape only graphite output, only what it forbids ([8c4da20](https://github.com/butlerx/syphon/commit/8c4da208d179473322b5caa730ff6746b8bc09ae))
* pace receivers to healthy uploaders; bound memory and CPU hot paths ([0c0ae52](https://github.com/butlerx/syphon/commit/0c0ae528458e7d30edc6855a38bb032b12695f90))


### Code Improvements

* call graphite::line directly, not Metric's Display ([2a07f18](https://github.com/butlerx/syphon/commit/2a07f18dc7f47dec584e6fdc2f1d94dc5659339f))
* derive config defaults with educe; one module per section ([14ff37b](https://github.com/butlerx/syphon/commit/14ff37b64d225c8a3b91e7b02416973f716b2f0e))
* follow the Rust and axum style guides ([d1406b5](https://github.com/butlerx/syphon/commit/d1406b5c2a63cf6c68856ac7f625a4bae81840e5))
* give Metric its own Display, graphite free functions ([866727d](https://github.com/butlerx/syphon/commit/866727dcbb26df6b039d7047bae80e1dbd09dc21))
* move every format's syntax into format/ ([f07af6d](https://github.com/butlerx/syphon/commit/f07af6dd5d899ba17a53f984b31314b20c53b56b))
* move wire formats into a format module ([b24bb00](https://github.com/butlerx/syphon/commit/b24bb0022148fb7d532086942da73ed91d9017d1))
* parse config durations with jiff ([43b9f2b](https://github.com/butlerx/syphon/commit/43b9f2b886897b4b5bf9d91571a83c6374c188c8))
* split config into submodules ([80fa5f7](https://github.com/butlerx/syphon/commit/80fa5f73e9ab464d90aa54beca65e4083a6e5603))

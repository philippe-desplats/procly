# What `up` reports after the health check of a running Service changed

`up` of a Service that already runs reports the port that Service was probed on when it started, not the port its declaration read now would probe (#269). When the health check of a running Service is changed in `procly.toml`, 2 details of that report still come from the declaration read now, and Procly leaves them so.

## The 2 cases

A Service with the Ports `web` and `admin`, started with `health = { port = 'web' }`, then declared with `health = { port = 'admin' }` while it runs:

```toml
[services.api]
run = 'node server.js'
ports = { web = 3000, admin = 3001 }
health = { port = 'admin' }   # was 'web' when the Service started
```

- `up --json api` reports the right `port`, the Lease of `web`, with `"url": null`. URLs are built from the declaration read now (`lease_urls` in `crates/procly/src/daemon/up.rs`), where a Port whose name is not a scheme (`amqp`, `http`, `https`, `redis`, `smtp`) only gets a URL when it is the Port the health check probes, and `web` no longer is. A Port named after a scheme, such as `http`, keeps its URL.
- A Service reused through a running Group reports the port its declaration read now would probe. The Group keeps no record of the port each covered Service was probed on.

## Why this is out of scope

Both cases need the health check of a Service to change while it runs, and stopping then starting the Service ends both: the next `up` reports the port and the URL of the declaration it starts from. Fixing them would mean keeping, for every running Service and every Service a Group covers, the health check it was started with, and building the report from that record rather than from `procly.toml`. That is a second source of truth for a declaration that the user just changed, to serve a moment the user can end with one restart.

The report stays honest in the meantime: the `port` of a Service that runs is the one it was probed on, and a missing URL is reported as `null`, never as a URL for a port that may not speak HTTP.

## Prior requests

- #272: "up of a running Service can still report a URL or a covered port from the declaration read now"

# NELRoot Cloudflare Provider

This is the first Cloudflare adapter for NELRoot. It is intentionally a
**provider discovery/control-plane endpoint**, not a Linux execution service.

## Free-plan-first setup

The Worker uses only the Workers runtime and has no R2, Containers, D1, KV,
Durable Objects, paid bindings, or secrets.

Requirements:

- A Cloudflare account with Workers access.
- Node.js and Wrangler installed locally.

Run locally:

```sh
npx wrangler dev
```

Deploy:

```sh
npx wrangler deploy
```

Deployment is optional. Running `wrangler deploy` publishes the Worker to the
Cloudflare account selected by Wrangler and is a separate user action.

## API

- `GET /` — service identity and endpoint list.
- `GET /health` — health status.
- `GET /v1/capabilities` — machine-readable capability declaration.

All other paths return 404; non-GET methods return 405.

## Deliberate execution boundary

The adapter reports portable WebAssembly core-module support only. It does not
claim WASI, Linux userspace, Linux kernel, persistent guest storage, or
container execution. Cloudflare Workers WebAssembly support is not a general
Linux VM. Do not send rootfs archives or arbitrary shell commands to this
Worker.

The next implementation milestone is a separately sandboxed, resource-limited
WASM task protocol. A Linux userspace backend remains unavailable until a
provider can supply the required Linux ABI, filesystem, process lifecycle,
network isolation, durable storage, authentication and quotas.

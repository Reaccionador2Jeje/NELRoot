# NELRoot Cloudflare Provider

Status: experimental foundation (API discovery only).

## Goals

- Make Cloudflare an interchangeable NELRoot provider adapter.
- Keep the first deployment compatible with a Workers-only setup.
- Avoid Cloudflare R2 and Cloudflare Containers.
- Report capabilities honestly instead of treating Workers as a Linux VM.
- Keep the native runtime and future physical-node providers independent.

## Architecture

```text
NELRoot CLI / integrations
          |
          v
Provider contract (src/core/providers.rs)
          |
          +---- Native / physical node providers (future)
          |
          +---- Cloudflare Workers adapter
                       |
                       +---- GET /health
                       +---- GET /v1/capabilities
```

The Worker currently performs provider discovery and health checks only. It is
not an execution backend.

## Capability matrix

| Capability | Workers adapter |
|---|---:|
| Control-plane HTTP endpoint | Yes |
| Portable WebAssembly core modules | Supported by runtime; not implemented as a task API here |
| WASI | No claim |
| Ordinary Linux userspace (Ubuntu/Debian/Alpine) | No |
| Guest Linux kernel | No |
| Persistent guest filesystem | No |
| R2 | Not used |
| Containers | Not used |
| D1 / KV / Durable Objects | Not required |

Workers can compile and instantiate WebAssembly modules, but that does not
provide the Linux system-call surface or a complete WASI environment needed to
boot a normal Linux distribution. NELRoot must not report a Linux environment
as available on this provider.

## API contract

### `GET /health`

Returns service status and API version.

### `GET /v1/capabilities`

Returns the provider's declared capabilities. Clients must use this response
rather than infer support from the provider name.

## Free-tier and cost boundary

The starter Worker has no paid product bindings and no external storage
dependency. Cloudflare plan limits and pricing can change; users must review
their dashboard before deployment. This project does not promise unlimited or
zero-cost execution capacity.

## Security boundary

No arbitrary command, uploaded rootfs, or guest session endpoint is exposed.
Before adding task execution, the protocol must define authenticated ownership,
strict CPU/memory/time limits, bounded input/output, cancellation, abuse
controls, and a sandbox appropriate to untrusted workloads.

## Next milestones

1. Add a client-side capability probe for the Worker API.
2. Define a small, deterministic WASM task ABI (not WASI).
3. Add a WASM task runner only after a safe module format and limits are tested.
4. Keep Linux userspace and full-kernel execution assigned to providers that
   genuinely support those interfaces.

# NELRoot Image Hub and Image Sources

NELRoot is moving toward a first-party image service: **NELRoot Image Hub**.
Its catalog format, image manifests, validation rules and client contract are
owned by AtDev. Docker Hub is not the canonical source and is not required by
the first-party Hub design.

## First-party Hub metadata, schema version 1

The Hub uses two JSON document types:

- **Catalog**: a versioned list of image releases, architectures, manifest URLs
  and SHA-256 digests of those manifests.
- **Image manifest**: describes one immutable image build and points to its
  compressed root filesystem archive, including its format, byte size and
  SHA-256 digest.

A catalog entry has this shape:

```json
{
  "schema_version": 1,
  "generated_at": "2026-11-20T12:00:00Z",
  "images": [
    {
      "id": "atdev/alpine-3.22",
      "name": "Alpine Linux",
      "version": "3.22.0",
      "distribution": "Alpine",
      "architecture": "x86_64",
      "description": "Minimal Linux root filesystem",
      "manifest_url": "https://hub.example.invalid/manifests/alpine-3.22-x86_64.json",
      "manifest_sha256": "<64 hexadecimal characters>",
      "tags": ["alpine", "minimal"]
    }
  ]
}
```

The corresponding manifest contains `schema_version` and an `image` object
with `id`, `name`, `version`, `distribution`, `release`,
`architecture`, `description`, `maintainer`, `license`, `tags`, and
`rootfs`. The rootfs object contains `format` (`tar.gz` in schema v1),
`size_bytes`, `sha256`, and an HTTPS `download_url`.

Schema v1 restricts identifiers and architectures, rejects duplicate
(image ID, architecture) pairs while allowing one logical distribution to publish
multiple architecture variants, requires HTTPS URLs without embedded credentials,
enforces SHA-256 syntax, and applies metadata size and collection limits. The archive digest is
verified before import by the existing image download pipeline.

## Current first-party CLI

Validate a manifest:

    nelroot image hub-manifest-validate ./manifest.json

Validate a catalog:

    nelroot image hub-catalog-validate ./catalog.json

Search a local catalog copy:

    nelroot image hub-catalog-search ./catalog.json alpine
    nelroot image hub-catalog-search ./catalog.json alpine --architecture x86_64

The CLI can also search and pull from a live first-party Hub:

    nelroot image hub-remote-search alpine --hub https://hub.example.org
    nelroot image hub-remote-search ubuntu --hub https://hub.example.org --architecture x86_64

    nelroot image hub-pull atdev/alpine-3.22 --hub https://hub.example.org
    nelroot image hub-pull atdev/ubuntu-24.04 --hub https://hub.example.org --architecture x86_64 --name ubuntu-dev

    nelroot image hub-update atdev/alpine-3.22 alpine-x86_64 --hub https://hub.example.org

A pull fetches the catalog, selects the exact image ID and architecture,
downloads the content-addressed manifest, verifies its catalog-published
SHA-256, checks that manifest metadata agrees with the catalog, then downloads
the rootfs over HTTPS. The archive is limited to 512 MiB and must match both
the manifest's exact byte size and SHA-256 before safe tar extraction and local
registration. Update is restricted to NELRoot-managed images; externally
registered directories are not replaced. Publish an image using a schema-v1 manifest and its matching local archive.
The publishing token is read from the environment and is never accepted as a
command-line argument:

    export NELROOT_HUB_PUBLISH_TOKEN='your-long-publishing-token'
    nelroot image hub-publish ./alpine-manifest.json ./alpine-rootfs.tar.gz --hub https://hub.example.org
    unset NELROOT_HUB_PUBLISH_TOKEN

Before uploading, the client validates the manifest, verifies the archive's
exact size and SHA-256, and enforces the 512 MiB artifact limit. The CLI publisher sends the verified archive to the Hub, which stores it as
an immutable object in Tigris. The same path is used by all official distro
publisher scripts; they no longer create a second copy in GitHub Releases.
The Hub stores the catalog and content-addressed manifests in the same Tigris
bucket. NELRoot still verifies the downloaded archive's exact size and
SHA-256 before import.

GitHub Release assets are not unlimited storage or a guaranteed permanent
free object-storage service. Each archive must remain within GitHub's per-asset
limits and GitHub may apply account or repository usage policies. The workflow
requires the repository's `GITHUB_TOKEN` with `contents: write` permission.
A published image ID cannot be reused for the same architecture. The same
logical image ID may be published once per supported architecture.

The CLI does not yet provide account management, scoped credentials or
credential rotation.


## Publishing the official Ubuntu Base rootfs

The repository includes a reproducible helper for publishing Ubuntu Base 24.04.5
directly into the first-party Hub. It downloads the official Ubuntu Base archive
and its published SHA-256 list from cdimage.ubuntu.com, verifies the archive,
generates a schema-v1 manifest, and uploads it through `nelroot image hub-publish`.
No Docker Hub account or Docker daemon is involved.

The script supports all six official Ubuntu Base architectures: amd64, arm64, armhf, ppc64el, riscv64 and s390x. It requires
`curl`, `sha256sum`, `python3`, a recent NELRoot CLI, and the Hub publishing
token supplied through the environment:

    export NELROOT_HUB_PUBLISH_TOKEN='your-long-publishing-token'
    ./scripts/publish-ubuntu-base.sh amd64
    ./scripts/publish-ubuntu-base.sh arm64
    unset NELROOT_HUB_PUBLISH_TOKEN

The default Hub URL is the production NELRoot Image Hub. Override it with
`NELROOT_HUB_URL` when publishing to a staging instance. The resulting image ID
is `atdev/ubuntu-24.04.5`; architecture is selected separately by the pull
command:

    nelroot image hub-remote-search ubuntu --hub https://nelroot-image-hub-production.up.railway.app
    nelroot image hub-pull atdev/ubuntu-24.04.5 --hub https://nelroot-image-hub-production.up.railway.app --architecture x86_64
    nelroot image hub-pull atdev/ubuntu-24.04.5 --hub https://nelroot-image-hub-production.up.railway.app --architecture aarch64

This is Ubuntu Base (a minimal root filesystem), not a bootable ISO or a
desktop installation. Publishing is a separate operator action; adding the
script does not automatically populate the live Hub catalog.

## Ed25519 manifest signatures

NELRoot supports detached Ed25519 signatures for validated schema-v1 manifests.
The signature covers the exact bytes of the manifest file and records its
SHA-256 digest plus the SHA-256 fingerprint (key ID) of the signing public key.
Verification requires a public-key file obtained through an independently
trusted channel; a signature document never establishes trust by itself.

Generate a key pair. Existing output files are never overwritten; on Unix the
private key is created with owner-only permissions:

    nelroot image hub-keygen ./nelroot-signing.key ./nelroot-signing.pub

Sign a validated manifest:

    nelroot image hub-sign ./manifest.json --key ./nelroot-signing.key --output ./manifest.sig.json

Verify it with the public key you have independently trusted:

    nelroot image hub-verify ./manifest.json ./manifest.sig.json --key ./nelroot-signing.pub

The private key is raw 32-byte data. Keep it out of Git repositories and do not
share it. The public key is a 64-character hexadecimal file. Do not trust a key
merely because it was downloaded from the same Hub as the image.

This milestone implements local detached signing and verification only. Remote
pull/update do not yet enforce signatures, and there is no automatic trust-on-
first-use or server-provided trust mechanism.

## Existing archive-index registry

The original generic HTTPS archive index remains supported for compatibility
and private mirrors. It describes prebuilt `.tar.gz` root filesystem archives
with mandatory SHA-256 checksums and can search, pull and update those entries.

## Optional external Docker Hub adapter

The current `hub-search`, `hub-tags` and `hub-inspect` commands are an
optional external discovery adapter. They query Docker Hub metadata and inspect
OCI/Docker manifests only. They do not define the NELRoot Hub format and do not
download image layers or reconstruct root filesystems.

## Security and compatibility boundary

Catalog and manifest metadata are bounded to 8 MiB per local file. Only HTTPS
URLs without embedded credentials are accepted. Schema v1 supports
architecture identifiers `x86_64`, `aarch64`, `arm`, `armv7`, `i686`,
`riscv64`, `ppc64le` and `s390x`. The first archive format is `tar.gz`.

Future schema versions may add integrated signature metadata, provenance,
multiple rootfs variants and delta updates. They must remain explicit and
versioned; clients must reject unknown schema versions rather than guessing.


## First-party Hub HTTP server (Tigris-backed)

The repository includes a separate `nelroot-hub` server binary. In production,
the Hub uses Tigris through its S3-compatible API. Catalogs, manifests and
rootfs artifacts are stored as objects in one dedicated bucket; the Hub remains
the authenticated publishing API and public read API.

Build and start it on a Linux server:

    cargo build --release --bin nelroot-hub

Required environment variables:

- `NELROOT_HUB_BIND`: listen address; defaults to `0.0.0.0:8787`.
- `NELROOT_HUB_PUBLIC_URL`: externally reachable HTTPS base URL, without a
  trailing slash.
- `NELROOT_HUB_PUBLISH_TOKEN`: publishing bearer token, at least 32 bytes.
- `NELROOT_HUB_STORAGE_BACKEND`: defaults to `tigris`; use `local` only for
  development and the integration smoke test.
- `NELROOT_HUB_TIGRIS_ENDPOINT`: Tigris S3 API endpoint, e.g.
  `https://s3.example.org`.
- `NELROOT_HUB_TIGRIS_BUCKET`: dedicated bucket for NELRoot Hub objects.
- `NELROOT_HUB_TIGRIS_REGION`: SigV4 signing region; defaults to `auto`.
- `NELROOT_HUB_TIGRIS_ACCESS_KEY_ID` and
  `NELROOT_HUB_TIGRIS_SECRET_ACCESS_KEY`: bucket-scoped Tigris S3 credentials.
- `NELROOT_HUB_TIGRIS_ALLOW_HTTP`: must be set to `true` only for local/private
  development endpoints. Production must use HTTPS.

Example production configuration (keep credentials in Railway Variables or
another secret manager; never commit them):

    export NELROOT_HUB_BIND=0.0.0.0:8787
    export NELROOT_HUB_PUBLIC_URL=https://nelroot-image-hub.example.org
    export NELROOT_HUB_STORAGE_BACKEND=tigris
    export NELROOT_HUB_TIGRIS_ENDPOINT=https://t3.storage.dev
    export NELROOT_HUB_TIGRIS_BUCKET=nelroot-images
    export NELROOT_HUB_TIGRIS_REGION=auto
    export NELROOT_HUB_TIGRIS_ACCESS_KEY_ID='...'
    export NELROOT_HUB_TIGRIS_SECRET_ACCESS_KEY='...'
    export NELROOT_HUB_PUBLISH_TOKEN='replace-with-a-long-random-secret'
    ./target/release/nelroot-hub

For local smoke tests only:

    export NELROOT_HUB_STORAGE_BACKEND=local
    export NELROOT_HUB_LOCAL_DIR="$(pwd)/.nelroot-hub-test-data"

API endpoints:

| Method | Endpoint | Access |
|---|---|---|
| GET | `/healthz` | Public |
| GET | `/v1/catalog` | Public |
| GET | `/v1/manifests/{manifest_sha256}` | Public |
| GET | `/v1/artifacts/{artifact_sha256}` | Public |
| POST | `/v1/artifacts/{sha256}` | Bearer token |
| POST | `/v1/manifests` | Bearer token |

Object layout in Tigris:

    catalog.json
    manifests/<manifest-sha256>.json
    artifacts/<artifact-sha256>.tar.gz

Publishing flow:

1. Build a gzip-compressed rootfs archive and calculate its SHA-256 digest.
2. Upload the archive to `POST /v1/artifacts/{sha256}` with the bearer token.
3. Publish the schema-v1 manifest to `POST /v1/manifests`.
4. The Hub verifies the object digest and exact size, stores the immutable
   manifest, and updates `catalog.json` in Tigris.

The publisher CLI performs these steps with one command:

    nelroot image hub-publish ./manifest.json ./rootfs.tar.gz --hub https://nelroot-image-hub.example.org

Artifacts are immutable and addressed by SHA-256. A previously stored digest
cannot be replaced with different bytes. Catalog writes are serialized within
one Hub process and each object write is atomic at the object-store level.

Operational notes:

- Tigris credentials should be scoped to the dedicated NELRoot bucket.
- Keep the bucket private; the Hub serves public downloads after verifying the
  requested content-addressed object.
- Enable appropriate bucket versioning/backup protections and periodically test recovery.
- The current upload endpoint buffers one artifact in memory and caps it at
  512 MiB. Streaming multipart uploads are a separate follow-up before raising
  this limit for very large root filesystems.
- The catalog lock is process-local. Run one Hub writer replica until a
  distributed catalog concurrency strategy is implemented.
- TLS, DNS, rate limiting, monitoring and secret rotation remain deployment
  responsibilities.

### Migrating the existing live catalog

Do not point the production Hub at a new empty Tigris bucket and immediately
switch traffic: existing manifests and rootfs archives must be copied first.
Deploy the Tigris-backed Hub to a separate staging URL, configure its bucket and
credentials, and verify `/healthz` and `/v1/catalog`.

Then run the migration from a Linux machine with a current NELRoot CLI:

    export NELROOT_HUB_SOURCE_URL=https://nelroot-image-hub-production.up.railway.app
    export NELROOT_HUB_TARGET_URL=https://nelroot-hub-staging.example.org
    export NELROOT_HUB_PUBLISH_TOKEN='target-hub-publishing-token'
    bash scripts/migrate-hub-to-tigris.sh
    unset NELROOT_HUB_PUBLISH_TOKEN

The script reads the source catalog, fetches every manifest and rootfs archive,
checks each archive's SHA-256 and exact size, and republishes it through the
target Hub so the artifact and metadata land in Tigris. It skips image and
architecture pairs already present in the target catalog, so a partially
completed migration can be resumed. It never deletes or modifies the source
Hub. Keep the old service available until the new catalog and sample pulls have
been verified; only then switch the production service or domain.

## Publishing Alpine Linux Mini Root Filesystem

The repository includes `scripts/publish-alpine-minirootfs.sh` for publishing
official Alpine Linux Mini Root Filesystem archives to the first-party Hub.
The default version is 3.24.4. The script downloads the architecture-specific
archive and its official SHA-256 sidecar from the Alpine CDN, verifies the
archive, generates a schema-v1 manifest, and publishes through the NELRoot Hub
API. It does not use Docker Hub.

Supported variants are `x86_64`, `aarch64`, `armv7` and `riscv64`.
The Hub must be configured with a publishing token, supplied only through the
environment:

    export NELROOT_HUB_PUBLISH_TOKEN='your-long-publishing-token'
    bash scripts/publish-alpine-minirootfs.sh x86_64
    bash scripts/publish-alpine-minirootfs.sh aarch64
    bash scripts/publish-alpine-minirootfs.sh armv7
    bash scripts/publish-alpine-minirootfs.sh riscv64
    unset NELROOT_HUB_PUBLISH_TOKEN

Set `ALPINE_VERSION` to select another stable version available on the official
Alpine CDN. Set `NELROOT_HUB_URL` to publish to a staging Hub. The image ID is
`atdev/alpine-VERSION`; architecture is selected separately when pulling:

    nelroot image hub-remote-search alpine --hub https://nelroot-image-hub-production.up.railway.app
    nelroot image hub-pull atdev/alpine-3.24.4 --hub https://nelroot-image-hub-production.up.railway.app --architecture x86_64

Publishing remains an explicit operator action. Adding this script does not
automatically upload or populate the live catalog.


## One-command publishing for all supported official images

Use `scripts/publish-all-images.sh` to populate the first-party Hub with every
official rootfs variant currently wired into the repository's publishers.
It currently includes:

| Distribution | Release | Hub architectures |
|---|---|---|
| Ubuntu Base | 24.04.5 | `x86_64`, `aarch64`, `arm`, `ppc64le`, `riscv64`, `s390x` |
| Alpine Mini Root Filesystem | 3.24.4 | `x86_64`, `aarch64`, `armv7`, `riscv64` |
| Arch Linux Bootstrap | rolling | `x86_64` |
| Void Linux ROOTFS (glibc) | 20250202 | `x86_64`, `aarch64`, `armv7` |
| Fedora Container Base | 45.1.4 | `x86_64`, `aarch64`, `ppc64le`, `s390x` |

The script runs sequentially, checks the live catalog before each publish, and
skips an image/architecture pair that is already present. If it cannot read the
catalog, it refuses to publish that item rather than risking duplicate entries.
It verifies each upstream archive using the checksum published by the
distribution and then delegates manifest validation and publishing to the
NELRoot CLI.

Preview the current batch:

    bash scripts/publish-all-images.sh --list

Publish the entire batch with one command:

    export NELROOT_HUB_PUBLISH_TOKEN='your-long-publishing-token'
    ./scripts/publish-all-images.sh
    unset NELROOT_HUB_PUBLISH_TOKEN

The batch runner can also target one distro family, or all families except
Ubuntu (useful when Ubuntu variants have already been published):

    ./scripts/publish-all-images.sh --only alpine
    ./scripts/publish-all-images.sh --only arch
    ./scripts/publish-all-images.sh --only void
    ./scripts/publish-all-images.sh --only fedora
    ./scripts/publish-all-images.sh --only others

The --only others selection publishes Alpine, Arch, Void and Fedora while
leaving Ubuntu out. Existing image/architecture pairs are still skipped.

Optional overrides:

    NELROOT_HUB_URL=https://your-staging-hub.example bash scripts/publish-all-images.sh
    ALPINE_VERSION=3.24.4 bash scripts/publish-all-images.sh
    VOID_RELEASE_DATE=20250202 bash scripts/publish-all-images.sh
    FEDORA_VERSION=45 FEDORA_COMPOSE=1.4 bash scripts/publish-all-images.sh

The Arch publisher requires zstd; Void and Fedora publishers require xz.
Arch uses the official bootstrap tarball and SHA256 list. Void uses official
ROOTFS tarballs and the upstream SHA256 list. Fedora uses the official
Container Base archive and its release CHECKSUM document. These compressed
upstream formats are normalized to the Hub schema-v1 tar.gz format before
publication. The upstream archive checksum is verified before extraction.

The command requires `curl`, `python3`, and the `nelroot` CLI on the
publishing machine. It uploads the 18 variants listed above; it does not
claim to mirror every Linux distribution or every architecture in existence.
The catalog can be searched after publishing:

    nelroot image hub-remote-search linux --hub https://nelroot-image-hub-production.up.railway.app

The batch is sequential and reports published, skipped, and failed counts.

## Additional official distribution publishers

- `scripts/publish-archlinux-bootstrap.sh`: official rolling Arch Linux bootstrap for `x86_64`. It verifies the upstream SHA256 list, extracts the bootstrap root directory, and repacks it as a Hub-compatible `tar.gz`.
- `scripts/publish-void-rootfs.sh`: official Void Linux ROOTFS for `x86_64`, `aarch64`, and `armv7l` (mapped to NELRoot `armv7`). The default build is the glibc variant dated `20250202`; `VOID_LIBC=musl` selects the musl variant when running the publisher directly. The release provides a SHA256 list; authenticity of that list can additionally be checked with Void's published minisign signature and release key.
- `scripts/publish-fedora-container.sh`: official Fedora Container Base for `x86_64`, `aarch64`, `ppc64le`, and `s390x`. It resolves the archive filename from Fedora's release CHECKSUM document and verifies its SHA256 before repacking.

Examples:

    bash scripts/publish-archlinux-bootstrap.sh
    bash scripts/publish-void-rootfs.sh aarch64
    VOID_LIBC=musl bash scripts/publish-void-rootfs.sh x86_64
    bash scripts/publish-fedora-container.sh x86_64
    bash scripts/publish-fedora-container.sh aarch64

These scripts publish to the first-party NELRoot Hub and do not use Docker Hub. They require the publishing token in `NELROOT_HUB_PUBLISH_TOKEN`.

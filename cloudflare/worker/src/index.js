const capabilities = {
  provider: "cloudflare-workers",
  apiVersion: "1",
  role: "control-plane",
  execution: {
    wasmCoreModules: true,
    wasi: false,
    linuxUserspace: false,
    linuxKernel: false,
    persistentGuestStorage: false,
  },
  services: {
    workers: true,
    durableObjects: false,
    workersKv: false,
    d1: false,
    r2: false,
    containers: false,
  },
  notes: [
    "This Worker exposes provider discovery and health only.",
    "WebAssembly support does not mean general WASI or Linux execution.",
    "No paid Cloudflare product is required by this starter Worker.",
  ],
};

export default {
  async fetch(request) {
    const url = new URL(request.url);

    if (request.method !== "GET") {
      return json({ error: "method_not_allowed" }, 405, {
        Allow: "GET",
      });
    }

    if (url.pathname === "/health") {
      return json({
        status: "ok",
        service: "nelroot-cloudflare-provider",
        apiVersion: "1",
      });
    }

    if (url.pathname === "/v1/capabilities") {
      return json(capabilities);
    }

    if (url.pathname === "/") {
      return json({
        name: "NELRoot Cloudflare Provider",
        apiVersion: "1",
        endpoints: ["/health", "/v1/capabilities"],
      });
    }

    return json({ error: "not_found" }, 404);
  },
};

function json(value, status = 200, extraHeaders = {}) {
  return new Response(JSON.stringify(value, null, 2), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      ...extraHeaders,
    },
  });
}

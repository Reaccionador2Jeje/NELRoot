#!/usr/bin/env node
"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const executable = process.platform === "win32" ? "nelroot.exe" : "nelroot";
const binaryPath = path.resolve(__dirname, "..", "vendor", executable);

if (!fs.existsSync(binaryPath)) {
  process.stderr.write(
    "[NELRoot] Native executable is missing. npm blocked the postinstall script. Allow it and reinstall with: npm install -g nelroot --allow-scripts=nelroot\n"
  );
  process.stderr.write("[NELRoot] If npm 12 keeps blocking scripts, allow this package for future global installs with: npm config set allow-scripts=nelroot --location=user\\n");
  process.exit(1);
}

const result = spawnSync(binaryPath, process.argv.slice(2), {
  stdio: "inherit",
  env: process.env,
  windowsHide: true
});

if (result.error) {
  process.stderr.write(`[NELRoot] Could not start native executable: ${result.error.message}\n`);
  process.exit(1);
}

if (result.signal) {
  process.kill(process.pid, result.signal);
} else {
  process.exit(result.status ?? 1);
}

"use strict";

const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const PACKAGE_ROOT = path.resolve(__dirname, "..");
const REPOSITORY = "Reaccionador2Jeje/NELRoot";
const VERSION = require(path.join(PACKAGE_ROOT, "package.json")).version;
const RELEASE_TAG = `v${VERSION}`;

function fail(message) {
  console.error(`[NELRoot] Installation failed: ${message}`);
  process.exit(1);
}

function target() {
  const arch = process.arch;
  const isTermux =
    Boolean(process.env.TERMUX_VERSION) ||
    (process.env.PREFIX || "").includes("com.termux");

  if (isTermux) {
    if (arch !== "arm64") fail("Android/Termux currently supports ARM64 only.");
    return { platform: "android", arch: "aarch64", archive: "tar.gz" };
  }

  if (process.platform === "linux") {
    if (arch !== "x64" && arch !== "arm64") {
      fail(`Linux architecture ${arch} is not supported by this release.`);
    }
    const glibc = process.report?.getReport?.().header?.glibcVersionRuntime;
    if (!glibc) {
      fail("The published Linux binaries require glibc; musl-based systems are not supported by this npm package yet.");
    }
    return { platform: "linux", arch: arch === "x64" ? "x86_64" : "aarch64", archive: "tar.gz" };
  }

  if (process.platform === "darwin") {
    if (arch !== "x64" && arch !== "arm64") {
      fail(`macOS architecture ${arch} is not supported.`);
    }
    return { platform: "macos", arch: arch === "x64" ? "x86_64" : "aarch64", archive: "tar.gz" };
  }

  if (process.platform === "win32") {
    if (arch !== "x64") fail("Windows currently supports x64 only.");
    return { platform: "windows", arch: "x86_64", archive: "zip" };
  }

  fail(`Operating system ${process.platform} is not supported.`);
}

async function download(url) {
  const response = await fetch(url, {
    headers: { "User-Agent": "NELRoot-npm-installer" },
    redirect: "follow"
  });
  if (!response.ok) {
    fail(`Download returned HTTP ${response.status}: ${url}`);
  }
  return Buffer.from(await response.arrayBuffer());
}

async function main() {
  const selected = target();
  const stem = `nelroot-${selected.platform}-${selected.arch}`;
  const archiveName = `${stem}.${selected.archive}`;
  const checksumName = `${stem}.sha256`;
  const base = `https://github.com/${REPOSITORY}/releases/download/${RELEASE_TAG}`;

  console.log(`[NELRoot] Installing native runtime ${VERSION} for ${selected.platform}-${selected.arch}...`);

  const [archive, checksumFile] = await Promise.all([
    download(`${base}/${archiveName}`),
    download(`${base}/${checksumName}`)
  ]);

  const expected = checksumFile.toString("utf8").trim().split(/\s+/)[0].toLowerCase();
  if (!/^[a-f0-9]{64}$/.test(expected)) fail("The release SHA-256 file is malformed.");

  const actual = crypto.createHash("sha256").update(archive).digest("hex");
  if (actual !== expected) fail("SHA-256 verification failed; the executable was not installed.");

  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "nelroot-npm-"));
  try {
    const archivePath = path.join(tempDir, archiveName);
    fs.writeFileSync(archivePath, archive);

    const args = selected.archive === "zip"
      ? ["-xf", archivePath, "-C", tempDir]
      : ["-xzf", archivePath, "-C", tempDir];

    const extraction = spawnSync("tar", args, { stdio: "inherit", windowsHide: true });
    if (extraction.error || extraction.status !== 0) {
      fail(`Could not extract the release archive with tar: ${extraction.error?.message || extraction.status}`);
    }

    const executableName = process.platform === "win32" ? "nelroot.exe" : "nelroot";
    const extractedBinary = path.join(tempDir, executableName);
    if (!fs.existsSync(extractedBinary) || !fs.statSync(extractedBinary).isFile()) {
      fail(`The release archive does not contain ${executableName}.`);
    }

    const vendorDir = path.join(PACKAGE_ROOT, "vendor");
    fs.mkdirSync(vendorDir, { recursive: true });
    const destination = path.join(vendorDir, executableName);
    fs.copyFileSync(extractedBinary, destination);
    if (process.platform !== "win32") fs.chmodSync(destination, 0o755);

    console.log("[NELRoot] Native executable downloaded and SHA-256 verified.");
  } finally {
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
}

main().catch((error) => fail(error.message));

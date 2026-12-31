// Asks for the next app version, saves it in the project, builds the app and
// copies the installers into <root>/build.
//
// Beside it, it builds the demo: an app of its own (src-tauri/tauri.demo.conf.json), always in
// demo mode (src-tauri/src/demo.rs), which can be installed next to the real one. The demo
// never reaches a server, so it has no update.
//
// Settings come from the environment or <root>/.env (see .env.example). The app talks to
// the server in DENTAL_SERVER_URL, by default the one on the same computer. Release builds
// refuse plain http to another computer (src-tauri/src/settings.rs), so for such a server
// this makes a debug build for testing: its update is only for the panel of that server.
//
// It also writes <root>/build/update: the signed release for the app's built-in
// updater. Copy that folder's files to the server's UPDATES_DIR to publish it
// (see dental-server/internal/releases). The update is signed with the private key
// in TAURI_SIGNING_PRIVATE_KEY (a path or the key itself), by default
// ~/.tauri/dental-updater.key; its public half is plugins.updater.pubkey in
// src-tauri/tauri.conf.json. Keep the private key safe and backed up: installed
// apps accept only updates signed with it.
//
// To publish from the admin panel instead, choose the one file in <root>/build/upload:
// the same installer with its release.json attached (see attachRelease). The one of a test
// build starts with "test-": never upload it to the server of real clinics.
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

// MSI product versions cannot go beyond these.
const MAX_MAJOR = 255;
const MAX_MINOR = 255;
const MAX_PATCH = 65535;

const root = path.resolve(import.meta.dirname, "..");
const tauriDir = path.join(root, "src-tauri");
const outputDir = path.join(root, "build");
// The release for the updater: what the server's UPDATES_DIR holds.
const updateDir = path.join(outputDir, "update");
const releaseFile = path.join(updateDir, "release.json");
const uploadDir = path.join(outputDir, "upload");
// The last bytes of the file for the admin panel, which reads the same format.
const RELEASE_MARKER = "DENTAL-RELEASE-1";
const DEFAULT_SIGNING_KEY = path.join(homedir(), ".tauri", "dental-updater.key");
// Updater platform names (Tauri's {{target}}-{{arch}}).
const UPDATER_ARCH = { x64: "x86_64", arm64: "aarch64", ia32: "i686" };

const DEFAULT_SERVER_PORT = 8080;
const LOCAL_SERVER = /^http:\/\/(localhost|127\.0\.0\.1):/;

const jsonVersion = /("version":\s*")[^"]+(")/;
const versionFiles = [
  [path.join(root, "package.json"), jsonVersion],
  [path.join(tauriDir, "tauri.conf.json"), jsonVersion],
  [path.join(tauriDir, "Cargo.toml"), /^(version = ")[^"]+(")/m],
];
const cargoLock = path.join(tauriDir, "Cargo.lock");
const envFile = path.join(root, ".env");
if (existsSync(envFile)) process.loadEnvFile(envFile);
const serverUrl = readServerUrl(process.env.DENTAL_SERVER_URL);
const isTestBuild = serverUrl.startsWith("http://") && !LOCAL_SERVER.test(serverUrl);
const releaseDir = path.join(tauriDir, "target");
// Test builds have their own folder, so that a running `pnpm start` does not lock the files.
const targetDir = path.join(releaseDir, isTestBuild ? "lan" : "");
const bundleDir = path.join(targetDir, isTestBuild ? "debug" : "release", "bundle");
const demoBundleDir = path.join(releaseDir, "release", "bundle");
const demoConfig = path.join(tauriDir, "tauri.demo.conf.json");
// The demo keeps its clock apart from the real app's (src-tauri/src/clock.rs).
const DEMO_REGISTRY_PATH = String.raw`Software\DentalSmartManagementDemo`;

function readServerUrl(address) {
  if (!address) return `http://localhost:${DEFAULT_SERVER_PORT}`;
  const url = address.includes("://") ? address : `http://${address}:${DEFAULT_SERVER_PORT}`;
  if (URL.canParse(url)) return url;
  console.error(`DENTAL_SERVER_URL is not a server address: ${address}`);
  process.exit(1);
}

const rl = createInterface({ input: process.stdin });
const lines = rl[Symbol.asyncIterator]();

async function ask(prompt) {
  process.stdout.write(prompt);
  const { value, done } = await lines.next();
  if (done) {
    console.error("\nNo input received, build cancelled.");
    process.exit(1);
  }
  return value.trim();
}

async function askNumber(label, max, fallback) {
  for (;;) {
    const answer = await ask(`${label} [${fallback}]: `);
    if (answer === "") return fallback;
    if (/^\d+$/.test(answer) && Number(answer) <= max) return Number(answer);
    console.error(`${label} must be a whole number from 0 to ${max}.`);
  }
}

function isHigher(next, current) {
  const difference = next.map((part, index) => part - current[index]).find((part) => part !== 0);
  return difference > 0;
}

async function askVersion(current) {
  for (;;) {
    const major = await askNumber("Major", MAX_MAJOR, current[0]);
    const minor = await askNumber("Minor", MAX_MINOR, current[1]);
    const nextPatch = major === current[0] && minor === current[1] ? current[2] + 1 : 0;
    const patch = await askNumber("Patch", MAX_PATCH, nextPatch);
    const next = [major, minor, patch];
    if (isHigher(next, current)) return next.join(".");
    console.error(`Version ${next.join(".")} must be higher than ${current.join(".")}.\n`);
  }
}

function build(flags, env) {
  const { status } = spawnSync(`pnpm exec tauri build ${flags}`, {
    cwd: root,
    stdio: "inherit",
    shell: true,
    env: { ...process.env, ...env },
  });
  if (status !== 0) fail("Build failed.", status ?? 1);
}

function findInstallers(bundleDir, productName, version) {
  const dir = path.join(bundleDir, "nsis");
  const installers = (existsSync(dir) ? readdirSync(dir) : [])
    .filter((name) => name.endsWith(".exe") && name.startsWith(`${productName}_${version}_`))
    .map((name) => path.join(dir, name));
  if (installers.length === 0) fail(`No installers of ${productName} found for version ${version} in ${bundleDir}.`);
  return installers;
}

function copyInstallers(installers, productName) {
  for (const installer of installers) {
    const destination = path.join(outputDir, `${productName}${path.extname(installer)}`);
    copyFileSync(installer, destination);
    console.log(`Installer: ${destination}`);
  }
}

// The installer, the release description, its length in bytes (32 bits, little-endian), the marker.
function attachRelease(installer, description) {
  const release = Buffer.from(description);
  const length = Buffer.alloc(4);
  length.writeUInt32LE(release.length);
  return Buffer.concat([installer, release, length, Buffer.from(RELEASE_MARKER)]);
}

async function askYesNo(prompt) {
  for (;;) {
    const answer = (await ask(`${prompt} [y/N]: `)).toLowerCase();
    if (answer === "" || answer === "n" || answer === "no") return false;
    if (answer === "y" || answer === "yes") return true;
  }
}

// Without the private key the updater artifacts cannot be signed: stop before asking anything.
const signingKey = process.env.TAURI_SIGNING_PRIVATE_KEY || (existsSync(DEFAULT_SIGNING_KEY) ? DEFAULT_SIGNING_KEY : "");
if (!signingKey) {
  console.error(
    `No update signing key: set TAURI_SIGNING_PRIVATE_KEY, or put the key at ${DEFAULT_SIGNING_KEY}.\n` +
      "Only the original key works: installed apps reject updates signed with any other.",
  );
  process.exit(1);
}

// The previous release's forced minimum stays in force unless this one raises it.
const previousRelease = existsSync(releaseFile) ? JSON.parse(readFileSync(releaseFile, "utf8")) : null;

const { version: currentVersion, productName } = JSON.parse(readFileSync(path.join(tauriDir, "tauri.conf.json"), "utf8"));
const { productName: demoName } = JSON.parse(readFileSync(demoConfig, "utf8"));
console.log(`Server: ${serverUrl}${isTestBuild ? " (test build)" : ""}\nCurrent version: ${currentVersion}\nPress Enter to accept the value in brackets.\n`);
const version = await askVersion(currentVersion.split(".").map(Number));
const forced = !isTestBuild && (await askYesNo("Force this update (older versions stop working until they update)?"));
const notes = isTestBuild ? "" : await ask("Release notes for users (one line, optional): ");
rl.close();
const minimumVersion = forced ? version : (previousRelease?.minimumVersion ?? "");

// A failed build was never released, so its version number stays available.
const originals = [...versionFiles.map(([file]) => file), cargoLock]
  .filter((file) => existsSync(file))
  .map((file) => [file, readFileSync(file)]);

function fail(message, exitCode = 1) {
  for (const [file, content] of originals) writeFileSync(file, content);
  console.error(`${message}\nThe version stays at ${currentVersion}.`);
  process.exit(exitCode);
}

for (const [file, pattern] of versionFiles) {
  writeFileSync(file, readFileSync(file, "utf8").replace(pattern, `$1${version}$2`));
}
console.log(`\nBuilding version ${version}...\n`);

build(isTestBuild ? "--debug" : "", {
  DENTAL_SERVER_URL: serverUrl,
  CARGO_TARGET_DIR: targetDir,
  TAURI_SIGNING_PRIVATE_KEY: signingKey,
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? "",
});
const installers = findInstallers(bundleDir, productName, version);
// The updater installs the NSIS setup (.exe), signed next to it as .exe.sig.
const updateInstaller = installers.find((file) => file.endsWith(".exe") && existsSync(`${file}.sig`));
if (!updateInstaller) fail(`No signed NSIS installer (.exe + .exe.sig) found for version ${version}.`);

console.log("\nBuilding the demo...\n");
build(`--config "${demoConfig}"`, {
  DENTAL_DEMO: "1",
  DENTAL_SERVER_URL: `http://localhost:${DEFAULT_SERVER_PORT}`,
  DENTAL_REGISTRY_PATH: DEMO_REGISTRY_PATH,
  CARGO_TARGET_DIR: releaseDir,
});
const demoInstallers = findInstallers(demoBundleDir, demoName, version);

// A test build leaves the last release for the updater alone.
if (!isTestBuild) rmSync(outputDir, { recursive: true, force: true });
mkdirSync(outputDir, { recursive: true });

console.log("");
copyInstallers(installers, productName);
copyInstallers(demoInstallers, demoName);

const updateFile = path.basename(updateInstaller);
const platform = `windows-${UPDATER_ARCH[process.arch] ?? process.arch}`;
const release = {
  version,
  minimumVersion,
  notes,
  pubDate: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  platforms: { [platform]: { file: updateFile, signature: readFileSync(`${updateInstaller}.sig`, "utf8").trim() } },
};
const description = JSON.stringify(release, null, 2) + "\n";

rmSync(uploadDir, { recursive: true, force: true });
mkdirSync(uploadDir);
const uploadFile = path.join(uploadDir, `${isTestBuild ? "test-" : ""}${updateFile}`);
writeFileSync(uploadFile, attachRelease(readFileSync(updateInstaller), description));
console.log(`Panel:     ${uploadFile} (the one file to choose in the admin panel)`);

if (!isTestBuild) {
  mkdirSync(updateDir);
  copyFileSync(updateInstaller, path.join(updateDir, updateFile));
  writeFileSync(releaseFile, description);
  console.log(`Update:    ${updateDir} (copy its files to the server's UPDATES_DIR to publish)`);
  console.log(
    minimumVersion
      ? `Forced:    versions older than ${minimumVersion} must update before they keep working.`
      : "Forced:    no; users are offered the update.",
  );
}
console.log(`Version ${version} is saved. Commit the changed version files.`);

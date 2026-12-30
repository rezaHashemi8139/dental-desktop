// `node scripts/speech-model.mjs [folder]`: puts the Persian speech model into the folder the server offers it from, its
// UPDATES_DIR (default: ../dental-server/updates), with speech.json, which describes it (dental-server's
// internal/releases/speech.go). Apps then ask their user to download it (src-tauri/src/speech_model.rs).
//
// To publish another model, change SOURCE, FILES and VERSION: the apps are offered it as an update. It must run
// with the same ENGINE (src-tauri/src/speech.rs), or the apps ignore it until they are updated themselves.
//
// Shenava Koochik v1.0 by Reza2kn, Apache-2.0: its LICENSE goes with it. Every file is checked by its hash.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const VERSION = "1.0.0";
const ENGINE = "nemo-ctc";
const SOURCE = {
  url: "https://github.com/mrsadri/persian-asr-models/releases/download/shenava-koochik-v1.0/shenava-koochik-v1.0-int8.tar.bz2",
  sha256: "1ed5c913f78e635be8808f45b3d954652809f540b34150c61827b89d50ffd34b",
  folder: "shenava",
};
// name: what the app calls it; file: its name on the server, which differs between versions.
const FILES = [
  {
    name: "model.onnx",
    packed: "model.int8.onnx",
    file: "shenava-koochik-v1.0-int8.onnx",
    sha256: "18449bbb87fe98418f80e399c1334858ef90a6b5abada22694baa62e906669d8",
  },
  {
    name: "tokens.txt",
    packed: "tokens.txt",
    file: "shenava-koochik-v1.0-tokens.txt",
    sha256: "8e192963f6e666dfa5721e5cbd4710bc1ef592460a45f08cefc94b2db16a6954",
  },
  {
    name: "LICENSE",
    packed: "LICENSE",
    file: "shenava-koochik-v1.0-LICENSE",
    sha256: "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
  },
];
// Windows' own tar unpacks bzip2; one from Git may come first in the PATH and may not.
const TAR = path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe");

const target = path.resolve(process.argv[2] ?? path.join(import.meta.dirname, "..", "..", "dental-server", "updates"));
const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const isRight = (file, hash) => existsSync(file) && sha256(readFileSync(file)) === hash;

async function fetchFiles() {
  console.log(`Downloading ${SOURCE.url}`);
  const response = await fetch(SOURCE.url);
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const archive = Buffer.from(await response.arrayBuffer());
  if (sha256(archive) !== SOURCE.sha256) throw new Error("not the expected file");

  const dir = mkdtempSync(path.join(tmpdir(), "dental-speech-"));
  try {
    const archiveFile = path.join(dir, "model.tar.bz2");
    writeFileSync(archiveFile, archive);
    spawnSync(TAR, ["-xjf", archiveFile, "-C", dir], { stdio: "inherit" });
    for (const { packed, file, sha256: hash } of FILES) {
      const unpacked = path.join(dir, SOURCE.folder, packed);
      if (!isRight(unpacked, hash)) throw new Error(`${packed} in the archive is not the expected file`);
      copyFileSync(unpacked, path.join(target, file));
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

mkdirSync(target, { recursive: true });
if (!FILES.every(({ file, sha256: hash }) => isRight(path.join(target, file), hash))) {
  try {
    await fetchFiles();
  } catch (error) {
    console.error(`The speech model could not be fetched: ${error.message}`);
    process.exit(1);
  }
}
const files = FILES.map(({ name, file, sha256: hash }) => ({ name, file, size: statSync(path.join(target, file)).size, sha256: hash }));
// Last: the server offers the model as soon as this file names it.
writeFileSync(path.join(target, "speech.json"), JSON.stringify({ version: VERSION, engine: ENGINE, files }, null, 2) + "\n");
console.log(`Speech model ${VERSION} is in ${target}`);

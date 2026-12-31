// `node scripts/speech-model.mjs [folder]`: puts the Persian speech model into the folder the server offers it from, its
// UPDATES_DIR (default: ../dental-server/updates), with speech.json, which describes it (dental-server's
// internal/releases/speech.go). Apps then ask their user to download it (src-tauri/src/speech_model.rs).
// The admin panel takes the same files, except speech.json, packed as one .tar.bz2.
//
// To publish another model, change SOURCE, FILES and VERSION: the apps are offered it as an update. It must run
// with the same ENGINE (src-tauri/src/speech.rs), or the apps ignore it until they are updated themselves.
//
// TinyASR's Persian model, Apache-2.0: its LICENSE goes with it. Every file is checked by its hash.
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { gunzipSync } from "node:zlib";

const VERSION = "2.0.0";
const ENGINE = "tinyasr";
// One revision, which never changes.
const SOURCE = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";
// name: what the app calls it; source: its name there; file: its name on the server, which differs between versions.
const FILES = [
  {
    name: "model.tzf",
    source: "models/fa.tzf.gz",
    file: "tinyasr-2.0.0-fa.tzf",
    sha256: "a80a02ad9ebf8d07b44ab748f7117a76406dab060b4db24d919095e4aab18d8e",
  },
  {
    name: "silero_vad.onnx",
    source: "models/silero_vad.onnx.gz",
    file: "tinyasr-2.0.0-silero_vad.onnx",
    sha256: "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
  },
  {
    name: "LICENSE",
    source: "LICENSE",
    file: "tinyasr-2.0.0-LICENSE",
    sha256: "58d1e17ffe5109a7ae296caafcadfdbe6a7d176f0bc4ab01e12a689b0499d8bd",
  },
];

const target = path.resolve(process.argv[2] ?? path.join(import.meta.dirname, "..", "..", "dental-server", "updates"));
const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const isRight = (file, hash) => existsSync(file) && sha256(readFileSync(file)) === hash;

async function fetchFile({ source, file, sha256: hash }) {
  const url = `${SOURCE}/${source}`;
  console.log(`Downloading ${url}`);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${source}: HTTP ${response.status}`);
  const content = Buffer.from(await response.arrayBuffer());
  const unpacked = source.endsWith(".gz") ? gunzipSync(content) : content;
  if (sha256(unpacked) !== hash) throw new Error(`${source} is not the expected file`);
  writeFileSync(path.join(target, file), unpacked);
}

mkdirSync(target, { recursive: true });
try {
  await Promise.all(FILES.filter(({ file, sha256: hash }) => !isRight(path.join(target, file), hash)).map(fetchFile));
} catch (error) {
  console.error(`The speech model could not be fetched: ${error.message}`);
  process.exit(1);
}
const files = FILES.map(({ name, file, sha256: hash }) => ({ name, file, size: statSync(path.join(target, file)).size, sha256: hash }));
// Last: the server offers the model as soon as this file names it.
writeFileSync(path.join(target, "speech.json"), JSON.stringify({ version: VERSION, engine: ENGINE, files }, null, 2) + "\n");
console.log(`Speech model ${VERSION} is in ${target}`);

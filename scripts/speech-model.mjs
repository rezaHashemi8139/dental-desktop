// Fetches the Persian speech model (src-tauri/src/speech.rs) into src-tauri/speech, once. It is too large
// for Git (174 MB). SPEECH_CONFIG puts that folder into the app, for `pnpm start` and `pnpm build`.
//
// Shenava Koochik v1.0 by Reza2kn, Apache-2.0: its LICENSE goes with it. Every file is checked by its hash.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const ARCHIVE_URL =
  "https://github.com/mrsadri/persian-asr-models/releases/download/shenava-koochik-v1.0/shenava-koochik-v1.0-int8.tar.bz2";
const ARCHIVE_SHA256 = "1ed5c913f78e635be8808f45b3d954652809f540b34150c61827b89d50ffd34b";
const ARCHIVE_FOLDER = "shenava";
const FILES = {
  "model.int8.onnx": "18449bbb87fe98418f80e399c1334858ef90a6b5abada22694baa62e906669d8",
  "tokens.txt": "8e192963f6e666dfa5721e5cbd4710bc1ef592460a45f08cefc94b2db16a6954",
  LICENSE: "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
};
// Windows' own tar unpacks bzip2; one from Git may come first in the PATH and may not.
const TAR = path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe");

const tauriDir = path.resolve(import.meta.dirname, "..", "src-tauri");
const modelDir = path.join(tauriDir, "speech");
export const SPEECH_CONFIG = path.join(tauriDir, "tauri.speech.json");

const sha256 = (data) => createHash("sha256").update(data).digest("hex");

function isComplete(dir) {
  return Object.entries(FILES).every(([name, hash]) => {
    const file = path.join(dir, name);
    return existsSync(file) && sha256(readFileSync(file)) === hash;
  });
}

export async function fetchSpeechModel() {
  if (isComplete(modelDir)) return;
  console.log(`Downloading the speech model (139 MB) from ${ARCHIVE_URL}`);
  const response = await fetch(ARCHIVE_URL);
  if (!response.ok) throw new Error(`the speech model could not be downloaded: HTTP ${response.status}`);
  const archive = Buffer.from(await response.arrayBuffer());
  if (sha256(archive) !== ARCHIVE_SHA256) throw new Error("the downloaded speech model is not the expected file");

  const dir = mkdtempSync(path.join(tmpdir(), "dental-speech-"));
  try {
    const archiveFile = path.join(dir, "model.tar.bz2");
    writeFileSync(archiveFile, archive);
    spawnSync(TAR, ["-xjf", archiveFile, "-C", dir], { stdio: "inherit" });
    const unpacked = path.join(dir, ARCHIVE_FOLDER);
    if (!isComplete(unpacked)) throw new Error("the speech model could not be unpacked");
    mkdirSync(modelDir, { recursive: true });
    for (const name of Object.keys(FILES)) copyFileSync(path.join(unpacked, name), path.join(modelDir, name));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

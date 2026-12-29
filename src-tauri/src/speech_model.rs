//! The speech model on this computer (speech.rs runs it): a large part that is not in the installer or in the
//! app's updates. The dental server offers it (dental-server/internal/releases/speech.go), a colleague agrees,
//! and it is downloaded once; another version on the server is offered again.
//!
//! In the app's data folder, `speech/<version>` holds the files of one version, and `speech/installed.json`,
//! written last, says which one counts: a version that did not come completely is never used.
//!
//! The server signs the description with the hash of every file, and nothing is used before both were checked.
//! Demo mode (demo.rs) never reaches the server: there the app itself knows the files and their hashes.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::api::{Api, ApiError};
use crate::message::Message;
use crate::secure;
use crate::speech::{ModelFiles, ENGINE};
use crate::update::Version;

/// The event the frontend listens to; its payload is a `SpeechStatus`.
pub const EVENT: &str = "speech-model";
const DIR: &str = "speech";
const INSTALLED_FILE: &str = "installed.json";
const MODEL_FILE: &str = "model.onnx";
const TOKENS_FILE: &str = "tokens.txt";
const LICENSE_FILE: &str = "LICENSE";
const PART_EXTENSION: &str = "part";
const HTTP_PARTIAL_CONTENT: u16 = 206;

/// The same model, compressed further, on a public site; the address names one revision, which never changes.
const DEMO_URL: &str =
    "https://huggingface.co/blackorbs/shenava-koochik-sherpa-onnx-int8/resolve/2d0936ec41bb776fe1f0e551c7cc1207d87bd3ef";
/// Below the server's versions: after the demo, the server's model is still offered.
const DEMO_VERSION: &str = "0.1.0";
/// The name here, the name there, the size and the hash.
const DEMO_FILES: [(&str, &str, u64, &str); 3] = [
    (MODEL_FILE, "model.int8.onnx", 131_954_245, "e5332172fb0ab1540575bc670b1f769dbc2d1fa527ab2a5543f816c7a913a424"),
    (TOKENS_FILE, TOKENS_FILE, 12_236, "8e192963f6e666dfa5721e5cbd4710bc1ef592460a45f08cefc94b2db16a6954"),
    (LICENSE_FILE, LICENSE_FILE, 11_358, "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"),
];

#[derive(Clone, Deserialize)]
struct Description {
    version: String,
    engine: String,
    files: Vec<FileDescription>,
}

#[derive(Clone, Deserialize)]
struct FileDescription {
    /// One of the names here.
    name: String,
    /// Its name where it is downloaded from.
    file: String,
    size: u64,
    /// In hexadecimal.
    sha256: String,
}

impl Description {
    fn for_demo() -> Self {
        let file = |(name, file, size, sha256): (&str, &str, u64, &str)| FileDescription {
            name: name.into(),
            file: file.into(),
            size,
            sha256: sha256.into(),
        };
        Self { version: DEMO_VERSION.into(), engine: ENGINE.into(), files: DEMO_FILES.map(file).into() }
    }

    /// The names become file names here, so nothing else is taken than what is expected.
    fn is_usable(&self) -> bool {
        let has = |name| self.files.iter().any(|file| file.name == name);
        self.engine == ENGINE
            && Version::parse(&self.version).is_some()
            && self.files.iter().all(|file| [MODEL_FILE, TOKENS_FILE, LICENSE_FILE].contains(&file.name.as_str()))
            && has(MODEL_FILE)
            && has(TOKENS_FILE)
    }

    fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}

#[derive(Serialize, Deserialize)]
struct Installed {
    version: String,
}

/// What the frontend shows (src/lib/speech-model.ts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechStatus {
    pub installed_version: Option<String>,
    /// Another version on the server, or the first one.
    pub offer: Option<Offer>,
    /// How much of the offer is here while it is downloaded, in whole percent.
    pub downloading: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub version: String,
    /// In bytes.
    pub size: u64,
}

pub struct SpeechModel {
    dir: PathBuf,
    offered: Mutex<Option<Description>>,
    downloading: Mutex<Option<u64>>,
    installing: tauri::async_runtime::Mutex<()>,
}

impl SpeechModel {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(DIR),
            offered: Mutex::new(None),
            downloading: Mutex::new(None),
            installing: tauri::async_runtime::Mutex::new(()),
        }
    }

    fn installed_version(&self) -> Option<String> {
        let installed: Installed = serde_json::from_slice(&std::fs::read(self.dir.join(INSTALLED_FILE)).ok()?).ok()?;
        Version::parse(&installed.version)?;
        self.files_of(&installed.version).map(|_| installed.version)
    }

    fn files_of(&self, version: &str) -> Option<ModelFiles> {
        let dir = self.dir.join(version);
        let files = ModelFiles { model: dir.join(MODEL_FILE), tokens: dir.join(TOKENS_FILE) };
        (files.model.is_file() && files.tokens.is_file()).then_some(files)
    }

    /// The model to use, if there is one.
    pub fn files(&self) -> Option<ModelFiles> {
        self.files_of(&self.installed_version()?)
    }

    /// What can be downloaded: the server's model, or in demo mode another one if there is none here.
    fn on_offer(&self, in_demo: bool) -> Option<Description> {
        if in_demo {
            return self.installed_version().is_none().then(Description::for_demo);
        }
        self.offered.lock().unwrap().clone()
    }

    pub fn status(&self, in_demo: bool) -> SpeechStatus {
        let installed_version = self.installed_version();
        let offer = self
            .on_offer(in_demo)
            .filter(|offered| installed_version.as_ref() != Some(&offered.version))
            .map(|offered| Offer { size: offered.size(), version: offered.version });
        SpeechStatus { offer, installed_version, downloading: *self.downloading.lock().unwrap() }
    }

    /// Asks the server which model it offers. What it said before stays if it cannot be asked.
    pub async fn check(&self, api: &Api, signing_public_key: &[u8; 32]) {
        match api.speech_model().await {
            Ok(signed) => {
                let offered = signed
                    .filter(|signed| secure::verify_speech_model(signing_public_key, &signed.description, &signed.signature).is_ok())
                    .and_then(|signed| serde_json::from_slice(&signed.description).ok())
                    .filter(Description::is_usable);
                *self.offered.lock().unwrap() = offered;
            }
            Err(e) => eprintln!("The speech model on offer is not known: {e}"),
        }
    }

    /// Downloads the version on offer and uses it from then on; `changed` is called at each new percent.
    /// An interrupted download goes on where it stopped, the next time.
    pub async fn install(&self, api: &Api, changed: impl Fn()) -> Result<(), Message> {
        let Ok(_installing) = self.installing.try_lock() else { return Err(Message::new("assistant.errors.busy")) };
        let in_demo = api.in_demo();
        let Some(offered) = self.on_offer(in_demo) else { return Err(Message::new("update.errors.noUpdate")) };
        let show = |percent: Option<u64>| {
            if std::mem::replace(&mut *self.downloading.lock().unwrap(), percent) != percent {
                changed();
            }
        };
        show(Some(0));
        let result = self.download(api, in_demo, &offered, |percent| show(Some(percent))).await;
        show(None);
        result.map_err(|e| {
            eprintln!("The speech model could not be downloaded: {e}");
            Message::error("speechModel.errors.failed", e)
        })
    }

    async fn download(&self, api: &Api, in_demo: bool, offered: &Description, show: impl Fn(u64)) -> Result<(), String> {
        let dir = self.dir.join(&offered.version);
        std::fs::create_dir_all(&dir).map_err(text)?;
        let total = offered.size().max(1);
        let mut before = 0;
        for file in &offered.files {
            let target = dir.join(&file.name);
            if !target.is_file() {
                fetch(api, in_demo, file, &target, |here| show((before + here) * 100 / total)).await?;
            }
            before += file.size;
        }
        let installed = Installed { version: offered.version.clone() };
        let part = self.dir.join(INSTALLED_FILE).with_extension(PART_EXTENSION);
        std::fs::write(&part, serde_json::to_vec(&installed).map_err(text)?).map_err(text)?;
        std::fs::rename(&part, self.dir.join(INSTALLED_FILE)).map_err(text)?;
        self.remove_others(&offered.version);
        Ok(())
    }

    /// The versions no longer used. One that is just being read stays until the next time.
    fn remove_others(&self, version: &str) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        for entry in entries.flatten().filter(|entry| entry.path().is_dir() && entry.file_name() != version) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Brings `file` to `target`, which appears only once it is complete and the expected one. Stops when demo mode
/// begins or ends, which also changes where files come from.
async fn fetch(api: &Api, in_demo: bool, file: &FileDescription, target: &Path, show: impl Fn(u64)) -> Result<(), String> {
    let part = target.with_added_extension(PART_EXTENSION);
    let mut here = std::fs::metadata(&part).map_or(0, |part| part.len());
    if here < file.size {
        let response = if in_demo {
            api.public_file(&format!("{DEMO_URL}/{}", file.file), here).await
        } else {
            api.update_file(&file.file, here).await
        };
        let mut response = response.map_err(text)?;
        let resumed = response.status().as_u16() == HTTP_PARTIAL_CONTENT;
        if !resumed {
            here = 0;
        }
        let mut to = OpenOptions::new().create(true).write(true).truncate(!resumed).append(resumed).open(&part).map_err(text)?;
        while let Some(chunk) = response.chunk().await.map_err(text)? {
            if api.in_demo() != in_demo {
                return Err("demo mode began or ended".into());
            }
            to.write_all(&chunk).map_err(text)?;
            here += chunk.len() as u64;
            show(here.min(file.size));
        }
    }
    let path = part.clone();
    let hash = tauri::async_runtime::spawn_blocking(move || sha256_of(&path)).await.map_err(text)?.map_err(text)?;
    if hash != file.sha256 {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{} is not the expected file", file.file));
    }
    std::fs::rename(&part, target).map_err(text)
}

fn sha256_of(path: &Path) -> std::io::Result<String> {
    const BLOCK_BYTES: usize = 1 << 20;
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut block = vec![0; BLOCK_BYTES];
    loop {
        let read = file.read(&mut block)?;
        if read == 0 {
            return Ok(hex::encode(hash.finalize()));
        }
        hash.update(&block[..read]);
    }
}

/// The server's answer: the description, as its file holds it, and the signature of these bytes.
#[derive(Deserialize)]
struct Answer {
    description: String,
    signature: String,
}

pub struct SignedDescription {
    pub description: Vec<u8>,
    pub signature: Vec<u8>,
}

impl SignedDescription {
    pub fn read(answer: &[u8]) -> Result<Self, ApiError> {
        use base64::engine::{general_purpose::STANDARD, Engine as _};
        let unreadable = |e: &dyn std::fmt::Display| ApiError::Server { code: "invalid_answer".into(), reason: e.to_string() };
        let answer: Answer = serde_json::from_slice(answer).map_err(|e| unreadable(&e))?;
        let bytes = |text: &str| STANDARD.decode(text).map_err(|e| unreadable(&e));
        Ok(Self { description: bytes(&answer.description)?, signature: bytes(&answer.signature)? })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Arc;

    use base64::engine::{general_purpose::STANDARD, Engine as _};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    use super::*;

    const MODEL: &[u8] = b"the speech model";
    const TOKENS: &[u8] = b"tokens";

    /// dental-server's internal/releases: what each path answers, and how many bytes before the line breaks.
    #[derive(Default)]
    struct Server {
        answers: Mutex<HashMap<String, Vec<u8>>>,
        breaks_after: Mutex<Option<usize>>,
    }

    impl Server {
        fn start() -> (Arc<Self>, Api) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let api = Api::new(format!("http://{}", listener.local_addr().unwrap()));
            let server = Arc::new(Self::default());
            let running = server.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    let lines: Vec<String> =
                        BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
                    let path = lines[0].split(' ').nth(1).unwrap();
                    let from = lines.iter().find_map(|line| line.to_lowercase().strip_prefix("range: bytes=")?.trim_end_matches('-').parse().ok());
                    let answer = running.answers.lock().unwrap().get(path).cloned();
                    let status = match (&answer, from) {
                        (None, _) => "404 Not Found",
                        (_, Some(_)) => "206 Partial Content",
                        _ => "200 OK",
                    };
                    let body = answer.unwrap_or_default().split_off(from.unwrap_or(0));
                    write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                    let sent = running.breaks_after.lock().unwrap().take().unwrap_or(body.len()).min(body.len());
                    let _ = stream.write_all(&body[..sent]);
                }
            });
            (server, api)
        }

        fn offer(&self, key: &SigningKey, version: &str, engine: &str, sha256: &str) {
            let file = |name: &str, content: &[u8], sha256: &str| json!({ "name": name, "file": name, "size": content.len(), "sha256": sha256 });
            let files = [file(MODEL_FILE, MODEL, sha256), file(TOKENS_FILE, TOKENS, &hex::encode(Sha256::digest(TOKENS)))];
            let description = json!({ "version": version, "engine": engine, "files": files }).to_string();
            let signature = key.sign(&[secure::SPEECH_MODEL_SIGNATURE_CONTEXT, description.as_bytes()].concat());
            let answer = json!({ "description": STANDARD.encode(description), "signature": STANDARD.encode(signature.to_bytes()) });
            let mut answers = self.answers.lock().unwrap();
            answers.insert("/updates/speech".into(), answer.to_string().into_bytes());
            answers.insert(format!("/updates/files/{MODEL_FILE}"), MODEL.to_vec());
            answers.insert(format!("/updates/files/{TOKENS_FILE}"), TOKENS.to_vec());
        }
    }

    fn model(name: &str) -> SpeechModel {
        let dir = std::env::temp_dir().join(format!("dental-speech-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        SpeechModel::new(&dir)
    }

    fn check(model: &SpeechModel, api: &Api, key: &SigningKey) -> Option<String> {
        tauri::async_runtime::block_on(model.check(api, &key.verifying_key().to_bytes()));
        model.status(false).offer.map(|offer| offer.version)
    }

    fn install(model: &SpeechModel, api: &Api) -> Result<(), String> {
        tauri::async_runtime::block_on(model.install(api, || {})).map_err(|e| e.key)
    }

    #[test]
    fn each_version_is_offered_until_it_is_here() {
        let (server, api) = Server::start();
        let key = SigningKey::from_bytes(&[7; 32]);
        let model = model("versions");
        let right = hex::encode(Sha256::digest(MODEL));
        assert_eq!(install(&model, &api), Err("update.errors.noUpdate".into()));

        server.offer(&key, "1.0.0", ENGINE, &right);
        assert_eq!(check(&model, &api, &key).as_deref(), Some("1.0.0"));
        assert_eq!(model.status(false).offer.unwrap().size, (MODEL.len() + TOKENS.len()) as u64);

        // The line breaks: half a model is never used, and the rest comes the next time.
        *server.breaks_after.lock().unwrap() = Some(5);
        assert_eq!(install(&model, &api), Err("speechModel.errors.failed".into()));
        assert!(model.files().is_none());
        assert_eq!(std::fs::read(model.dir.join("1.0.0/model.onnx.part")).unwrap(), &MODEL[..5]);
        assert_eq!(install(&model, &api), Ok(()));
        assert_eq!(std::fs::read(model.files().unwrap().model).unwrap(), MODEL);
        let done = SpeechStatus { installed_version: Some("1.0.0".into()), offer: None, downloading: None };
        assert_eq!(model.status(false), done);

        // Another one on the server is offered again, and takes the place of the old one.
        server.offer(&key, "1.1.0", ENGINE, &right);
        assert_eq!(check(&model, &api, &key).as_deref(), Some("1.1.0"));
        assert!(model.files().unwrap().model.starts_with(model.dir.join("1.0.0")), "used until the new one is here");
        assert_eq!(install(&model, &api), Ok(()));
        assert!(model.files().unwrap().model.starts_with(model.dir.join("1.1.0")) && !model.dir.join("1.0.0").exists());
        std::fs::remove_dir_all(model.dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_demo_offers_a_model_without_the_server() {
        let (server, api) = Server::start();
        let key = SigningKey::from_bytes(&[7; 32]);
        let model = model("demo");
        let offered = |in_demo| model.status(in_demo).offer.map(|offer| offer.version);
        assert!(Description::for_demo().is_usable());
        assert_eq!((offered(true).as_deref(), offered(false)), (Some(DEMO_VERSION), None));

        // The server's model is offered after the demo's, and is the one to use in a later demo.
        let install_files = |version: &str| {
            let dir = model.dir.join(version);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(MODEL_FILE), MODEL).unwrap();
            std::fs::write(dir.join(TOKENS_FILE), TOKENS).unwrap();
            std::fs::write(model.dir.join(INSTALLED_FILE), json!({ "version": version }).to_string()).unwrap();
        };
        install_files(DEMO_VERSION);
        server.offer(&key, "1.0.0", ENGINE, &hex::encode(Sha256::digest(MODEL)));
        assert_eq!(check(&model, &api, &key).as_deref(), Some("1.0.0"));
        assert_eq!(offered(true), None);
        assert_eq!(install(&model, &api), Ok(()));
        api.set_in_demo(true);
        assert_eq!(install(&model, &api), Err("update.errors.noUpdate".into()));
        assert!(model.files().unwrap().model.starts_with(model.dir.join("1.0.0")));
        std::fs::remove_dir_all(model.dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn nothing_unknown_is_offered_or_used() {
        let (server, api) = Server::start();
        let key = SigningKey::from_bytes(&[7; 32]);
        let model = model("unknown");
        for (signer, version, engine) in
            [(&SigningKey::from_bytes(&[8; 32]), "1.0.0", ENGINE), (&key, "1.0.0", "another"), (&key, "../1", ENGINE)]
        {
            server.offer(signer, version, engine, "00");
            assert_eq!(check(&model, &api, &key), None, "{version} {engine}");
        }
        server.offer(&key, "1.0.0", ENGINE, "00");
        assert!(check(&model, &api, &key).is_some());
        assert_eq!(install(&model, &api), Err("speechModel.errors.failed".into()), "another file than announced");
        assert!(model.files().is_none() && !model.dir.join("1.0.0/model.onnx.part").exists());
        std::fs::remove_dir_all(model.dir.parent().unwrap()).unwrap();
    }
}

//! Files the colleague sends from one app to the other. The receiver first asks him where to save the file; nothing
//! of it goes over or is stored before that. Then it follows in pieces like a photo's (media.rs): at most
//! `media::PIECES_AHEAD` more than the receiver said it has written. There is no limit on the size, so neither side
//! holds a file in memory. One file at a time in each direction.
//!
//! - Phone to computer: `SendFile` (a request) -> `FileAccepted` -> pieces with the request's number, `Received` ->
//!   `Done`. `Failed` at any time ends it; `StopFile` asks for that.
//! - Computer to phone: `FileOffer` -> `TakeFile` -> pieces with the offer's number, `FileReceived` ->
//!   `FileEnded { end: saved }`. `FileEnded` with another end, or `FileWithdrawn`, ends it at any time.
//!
//! A dropped link ends every file on both sides, and the unfinished one is deleted. Only an offer to the phone that waits
//! for its answer stays: Android cuts the network of an app behind its own save screen. `Connected` names it again. Pieces of a file that is over
//! are ignored. More bytes than announced end it as failed. An empty file has no pieces.

use serde::{Deserialize, Serialize};

/// A file the computer wants to send. `file` counts these from 1 in a phone session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedFile {
    pub file: u64,
    pub name: String,
    pub size: u64,
}

/// How a file from the computer ended on the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(any(test, feature = "phone"), derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum FileEnd {
    /// All of it is where the colleague wanted it.
    Saved,
    /// He did not want it.
    Declined,
    /// He stopped it on the way.
    Cancelled,
    Failed,
}

/// What Windows or Android runs or installs when it is opened: refused by both sides. The phone has the same list
/// (lib/files/file_names.dart).
const PROGRAMS: [&str; 47] = [
    "aab", "apk", "apkm", "apks", "appinstaller", "application", "appx", "appxbundle", "bat", "chm", "cmd", "com", "cpl", "dll", "exe", "gadget",
    "hta", "inf", "iso", "jar", "js", "jse", "lnk", "msc", "msh", "msi", "msix", "msixbundle", "msp", "mst", "pif", "ps1", "psd1", "psm1", "reg",
    "scf", "scr", "sys", "url", "vb", "vbe", "vbs", "vhd", "vhdx", "ws", "wsf", "wsh",
];

/// Whether a file of this name is a program or a script. Windows drops dots and spaces at the end of a name, so they
/// hide nothing here.
pub fn is_program(name: &str) -> bool {
    let name = name.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let Some((_, extension)) = name.rsplit_once('.') else { return false };
    PROGRAMS.contains(&extension.trim().to_ascii_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::channel::{FromPhone, Request};
    use crate::to_phone::{Numbered, ToPhone};

    #[test]
    fn programs_are_found_by_their_extension() {
        for name in ["setup.exe", "App.APK", "photo.jpg.exe", "a.exe. .", "x.vbs ", ".bat"] {
            assert!(is_program(name), "{name}");
        }
        for name in ["photo.jpg", "exe", "setup.exe.zip", "عکس بیمار.pdf", "", "...", "scan.dcm"] {
            assert!(!is_program(name), "{name}");
        }
        assert!(PROGRAMS.windows(2).all(|two| two[0] < two[1]), "sorted, none twice");
    }

    /// The phone app writes and reads these by hand (lib/bridge/link/phone_session.dart).
    #[test]
    fn the_frames_have_the_documented_form() {
        let big = 5 * 1024 * 1024 * 1024u64;
        for (frame, form) in [
            (Request { id: 7, frame: FromPhone::SendFile { name: "a.pdf".into(), size: big } }, json!({ "id": 7, "type": "sendFile", "name": "a.pdf", "size": big })),
            (Request { id: 0, frame: FromPhone::StopFile { request: 7 } }, json!({ "type": "stopFile", "request": 7 })),
            (Request { id: 0, frame: FromPhone::TakeFile { file: 1 } }, json!({ "type": "takeFile", "file": 1 })),
            (Request { id: 0, frame: FromPhone::FileReceived { file: 1, bytes: big } }, json!({ "type": "fileReceived", "file": 1, "bytes": big })),
            (Request { id: 0, frame: FromPhone::FileEnded { file: 1, end: FileEnd::Saved } }, json!({ "type": "fileEnded", "file": 1, "end": "saved" })),
        ] {
            assert_eq!(serde_json::from_value::<Request>(form).unwrap(), frame);
        }
        let offer = json!({ "type": "fileOffer", "file": 1, "name": "a.pdf", "size": big });
        assert!(matches!(serde_json::from_value::<Numbered>(offer).unwrap().frame, ToPhone::FileOffer(OfferedFile { file: 1, size, .. }) if size == big));
        assert!(matches!(serde_json::from_value(json!({ "type": "fileAccepted", "request": 7 })).unwrap(), ToPhone::FileAccepted { request: 7 }));
        let withdrawn = json!({ "type": "fileWithdrawn", "file": 1, "message": { "key": "mobile.files.cancelled" } });
        assert!(matches!(serde_json::from_value(withdrawn).unwrap(), ToPhone::FileWithdrawn { file: 1, .. }));
    }
}

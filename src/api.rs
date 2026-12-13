use std::{
    io::Read,
    sync::mpsc::{SyncSender, TrySendError},
    thread,
};

use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::{geometry::Profile, import::dxf_profiles};

pub const MAX_BODY_BYTES: u64 = 8 * 1024 * 1024;

pub struct ImportStudy {
    pub name: Option<String>,
    pub profiles: Vec<Profile>,
    pub target: ImportTarget,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportTarget {
    #[default]
    NewStudy,
    ActiveStudy,
}

#[derive(Deserialize)]
struct Batch {
    name: Option<String>,
    files: Vec<DxfFile>,
    #[serde(default)]
    target: ImportTarget,
}

#[derive(Deserialize)]
struct DxfFile {
    name: String,
    dxf: String,
}

pub fn start(
    port: u16,
    sender: SyncSender<ImportStudy>,
    ctx: egui::Context,
) -> Result<String, String> {
    let server = Server::http(("127.0.0.1", port)).map_err(|error| error.to_string())?;
    let address = server.server_addr().to_string();
    thread::Builder::new()
        .name("solidcraft-import".into())
        .spawn(move || {
            for mut request in server.incoming_requests() {
                let (code, body) = handle(&mut request, &sender);
                if code == 202 {
                    ctx.request_repaint();
                }
                let header =
                    Header::from_bytes("Content-Type", "application/json").expect("valid header");
                let _ = request.respond(
                    Response::from_string(body.to_string())
                        .with_status_code(code)
                        .with_header(header),
                );
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(address)
}

fn handle(request: &mut Request, sender: &SyncSender<ImportStudy>) -> (u16, Value) {
    if request.url() != "/api/studies/import" {
        return error(404, "Unknown endpoint");
    }
    if request.method() != &Method::Post {
        return error(405, "Use POST");
    }
    let is_json = request.headers().iter().any(|header| {
        header.field.equiv("Content-Type")
            && header
                .value
                .as_str()
                .split(';')
                .next()
                .is_some_and(|media_type| {
                    media_type.trim().eq_ignore_ascii_case("application/json")
                })
    });
    if !is_json {
        return error(415, "Send Content-Type: application/json");
    }
    if request
        .body_length()
        .is_some_and(|size| size as u64 > MAX_BODY_BYTES)
    {
        return error(413, "Request exceeds 8 MiB");
    }

    let mut bytes = Vec::new();
    if request
        .as_reader()
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return error(400, "Could not read request body");
    }
    let study = match decode_batch(&bytes) {
        Ok(study) => study,
        Err((code, message)) => return error(code, message),
    };
    let count = study.profiles.len();
    match sender.try_send(study) {
        Ok(()) => (202, json!({ "profiles": count })),
        Err(TrySendError::Full(_)) => error(503, "Import queue is full. Retry shortly"),
        Err(TrySendError::Disconnected(_)) => error(503, "Workspace is closing"),
    }
}

pub fn decode_batch(bytes: &[u8]) -> Result<ImportStudy, (u16, String)> {
    if bytes.len() as u64 > MAX_BODY_BYTES {
        return Err((413, "Request exceeds 8 MiB".into()));
    }
    let batch: Batch = serde_json::from_slice(bytes).map_err(|error| (400, error.to_string()))?;
    if batch.files.is_empty() || batch.files.len() > 64 {
        return Err((422, "Send between 1 and 64 DXF files".into()));
    }
    let mut profiles = Vec::new();
    for DxfFile { name, dxf } in batch.files {
        let parts = dxf_profiles(&name, &mut dxf.as_bytes())
            .map_err(|message| (422, format!("{name} · {message}")))?;
        profiles.extend(parts);
    }
    let name = batch
        .name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    Ok(ImportStudy {
        name,
        profiles,
        target: batch.target,
    })
}

fn error(code: u16, message: impl Into<String>) -> (u16, Value) {
    (code, json!({ "error": message.into() }))
}

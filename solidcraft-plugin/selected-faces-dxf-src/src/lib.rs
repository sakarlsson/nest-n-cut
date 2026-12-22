mod unroll;

wit_bindgen::generate!({ path: "wit", world: "command-plugin" });

use craft::plugin::types::{FieldFailure, PluginError};
use craft::plugin::{clock, commands, files, user_storage};
use exports::craft::plugin::entry::Guest;
use serde_json::{Value, json};

const MAX_FACES: usize = 64;
const MAX_BATCH_BYTES: usize = 1024 * 1024;

struct Plugin;

fn invalid(field: &str, reason: impl ToString) -> PluginError {
    PluginError::InvalidInput(FieldFailure {
        field: field.into(),
        reason: reason.to_string(),
    })
}

fn run(command: &str, params: Value) -> Result<Value, PluginError> {
    let response = commands::run(command, &params.to_string())?;
    serde_json::from_str(&response).map_err(|error| invalid(command, error))
}

fn project_face(face: &Value, number: usize) -> Result<Value, PluginError> {
    if face["type"].as_str() != Some("face") {
        return Err(invalid("faces", "select model faces"));
    }
    let body = face["body"]
        .as_str()
        .ok_or_else(|| invalid("faces", "face has no body"))?;
    let index = face["index"]
        .as_u64()
        .ok_or_else(|| invalid("faces", "face has no index"))?;
    if face["planar"].as_bool() != Some(true) {
        let info = run(
            "inspect.face_kernel_info",
            json!({"body": body, "face": index}),
        )?;
        if info["cylinder"].is_object() || info["cone"].is_object() {
            let edges = run("model.edges", json!({"body": body}))?;
            let dxf = if info["cylinder"].is_object()
                && ["loops", "seam_edges"]
                    .into_iter()
                    .any(|field| info[field].as_u64().is_some_and(|count| count > 1))
            {
                let faces = run("model.faces", json!({"body": body}))?;
                unroll::perforated_profile(&info, &edges, &faces)
            } else {
                unroll::profile(&info, &edges)
            }
            .map_err(|reason| invalid("faces", format!("{body} face {index}: {reason}")))?;
            return Ok(json!({"name": format!("{body} face {index} unrolled"), "dxf": dxf}));
        }
        let kind = info["kind"].as_str();
        let possibly_flat = face["planar"].is_null() && matches!(kind, Some("spline" | "nurbs"));
        if !matches!(kind, Some("plane" | "plane_through")) && !possibly_flat {
            return Err(invalid(
                "faces",
                format!(
                    "{body} face {index}: exact unroll supports planar, cylindrical and conical faces"
                ),
            ));
        }
    }
    let point = face["point"]
        .as_array()
        .filter(|point| point.len() == 3 && point.iter().all(Value::is_number))
        .ok_or_else(|| invalid("faces", "face pick point needs three coordinates"))?;
    let sketch = run(
        "sketch.create",
        json!({
            "name": format!("Temporary Nest & Cut face {number}"),
            "plane": {"face": point, "body": body, "index": index},
            "project_edges": true
        }),
    )?;
    let sketch_id = sketch["sketch"]
        .as_u64()
        .ok_or_else(|| invalid("sketch.create", "no sketch id returned"))?;
    let exported = run(
        "sketch.export_dxf",
        json!({"sketch": sketch_id, "units": "mm", "join": true, "layers": "roles"}),
    )?;
    run("sketch.cancel", json!({}))?;
    let dxf = exported["dxf"]
        .as_str()
        .filter(|_| exported["entities"].as_u64().is_some_and(|count| count > 0))
        .ok_or_else(|| invalid("faces", format!("no DXF geometry for {body} face {index}")))?;
    Ok(json!({"name": format!("{body} face {index}"), "dxf": dxf}))
}

fn next_batch_name() -> Result<String, PluginError> {
    let timestamp = clock::now();
    if timestamp == 0 {
        return Err(invalid(
            "clock",
            "approve clock access when installing the plugin",
        ));
    }
    let previous = user_storage::get("batch_sequence")?;
    let sequence = previous
        .as_deref()
        .map_or(Ok(0), str::parse::<u64>)
        .map_err(|error| invalid("batch_sequence", error))?
        .checked_add(1)
        .ok_or_else(|| invalid("batch_sequence", "sequence exhausted"))?;
    user_storage::set("batch_sequence", &sequence.to_string())?;
    Ok(format!("solidcraft-{timestamp}-{sequence:020}.nest.json"))
}

impl Guest for Plugin {
    fn execute(entry: String, params: String) -> Result<String, PluginError> {
        if entry != "export" {
            return Err(invalid("entry", format!("unknown entry {entry}")));
        }
        let params: Value =
            serde_json::from_str(&params).map_err(|error| invalid("params", error))?;
        let selection = match params["faces"].as_array() {
            Some(faces) => faces.clone(),
            None => {
                let selected = run("selection.get", json!({"detail": true}))?;
                selected["items"].as_array().cloned().unwrap_or_default()
            }
        };
        if !(1..=MAX_FACES).contains(&selection.len()) {
            return Err(invalid(
                "faces",
                format!("select between 1 and {MAX_FACES} model faces"),
            ));
        }
        if run("plugin.preview", json!({}))?["preview"].as_bool() == Some(true) {
            return Ok(json!({"preview": true, "faces": selection.len()}).to_string());
        }
        let too_large = || {
            invalid(
                "faces",
                "this batch is over 1 MiB; send fewer faces at a time",
            )
        };
        let mut drawings = Vec::with_capacity(selection.len());
        let mut dxf_bytes = 0;
        for (index, face) in selection.iter().enumerate() {
            let drawing = project_face(face, index + 1)?;
            dxf_bytes += drawing["dxf"].as_str().unwrap_or_default().len();
            if dxf_bytes > MAX_BATCH_BYTES {
                return Err(too_large());
            }
            drawings.push(drawing);
        }
        let batch = json!({"target": "active_study", "files": drawings}).to_string();
        if batch.len() > MAX_BATCH_BYTES {
            return Err(too_large());
        }
        let filename = next_batch_name()?;
        files::write_file("inbox", &filename, batch.as_bytes())?;
        Ok(json!({"queued_faces": drawings.len(), "batch": filename}).to_string())
    }
}

export!(Plugin);

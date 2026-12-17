//! JSON C ABI for the Flutter worker isolate. The engine stays on its owning thread.
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    ffi::{c_char, CStr, CString},
    path::Path,
    sync::{mpsc, OnceLock},
};
use synap_runtime::{Engine, Plugin, VersionedName, STDLIB};
use synap_store::{MasterCustody, Volume};

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

type Job = (Value, mpsc::Sender<Result<Value, String>>);

fn request_on_worker(request: Value) -> Result<Value, String> {
    static WORKER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("synap-engine".into())
            .spawn(move || {
                for (request, reply) in rx {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        dispatch(request)
                    }))
                    .unwrap_or_else(|_| Err("native engine panicked".into()));
                    let _ = reply.send(result);
                }
            })
            .expect("start engine thread");
        tx
    });
    let (tx, rx) = mpsc::channel();
    worker
        .send((request, tx))
        .map_err(|_| "engine worker stopped")?;
    rx.recv().map_err(|_| "engine worker stopped".to_owned())?
}

fn required<'a>(request: &'a Value, name: &str) -> Result<&'a str, String> {
    request[name]
        .as_str()
        .ok_or_else(|| format!("missing string `{name}`"))
}

fn dispatch(request: Value) -> Result<Value, String> {
    let operation = required(&request, "op")?;
    if operation == "open" {
        return ENGINE.with(|cell| {
            let mut engine = cell.borrow_mut();
            if engine.is_some() {
                return Err("library is already open".into());
            }
            let path = Path::new(required(&request, "path")?);
            let volume = if path.exists() {
                Volume::open(path, None).map_err(|e| e.to_string())?
            } else {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                Volume::create(path, MasterCustody::Embedded)
                    .map_err(|e| e.to_string())?
                    .volume
            };
            *engine =
                Some(Engine::open(volume, &[STDLIB.as_bytes()], 0).map_err(|e| e.to_string())?);
            Ok(json!({"ok": true}))
        });
    }
    if operation == "close" {
        ENGINE.with(|cell| {
            cell.borrow_mut().take();
        });
        return Ok(json!({"ok": true}));
    }
    if operation == "validate_data" {
        let plugin =
            Plugin::load(required(&request, "source")?.as_bytes()).map_err(|e| e.to_string())?;
        return Ok(json!({"id": plugin.id(), "api": plugin.api(),
            "revision": plugin.fingerprint().to_string()}));
    }
    ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        let engine = slot.as_mut().ok_or("library is not open")?;
        match operation {
            "catalog" => engine.catalog().map_err(|e| e.to_string()),
            "data_sources" => {
                let plugins = engine
                    .registry()
                    .definitions()
                    .plugins()
                    .iter()
                    .filter(|plugin| plugin.id() != "std")
                    .map(|plugin| {
                        let source =
                            std::str::from_utf8(plugin.source()).map_err(|e| e.to_string())?;
                        Ok(json!({"id": plugin.id(), "source": source,
                            "revision": engine.plugin_version(plugin.id()).map(|hash| hash.to_string())}))
                    })
                    .collect::<Result<Vec<Value>, String>>()?;
                Ok(json!({"plugins": plugins}))
            }
            "get" => engine
                .get_entity(
                    required(&request, "id")?
                        .parse()
                        .map_err(|e| format!("{e}"))?,
                )
                .map_err(|e| e.to_string()),
            "read" => synap_runtime::read_group(engine, &request).map_err(|e| e.to_string()),
            "plugin" => engine
                .plugin_via_draft(
                    required(&request, "source")?.as_bytes(),
                    request["install"].as_bool().unwrap_or(false),
                )
                .map_err(|e| e.to_string()),
            "construct" => {
                let schema = VersionedName::parse(required(&request, "schema")?)
                    .map_err(|e| format!("{e}"))?;
                let args = synap_runtime::from_json(&request["args"]).map_err(|e| e.to_string())?;
                let id = engine.create(&schema, &args).map_err(|e| e.to_string())?;
                Ok(json!({"id": id.to_string()}))
            }
            "call" => {
                let entity = required(&request, "id")?
                    .parse()
                    .map_err(|e| format!("{e}"))?;
                let name = VersionedName::parse(required(&request, "trait")?)
                    .map_err(|e| format!("{e}"))?;
                let trait_id = synap_core::TraitId::parse(name.name.as_str(), name.major)
                    .map_err(|e| format!("{e}"))?;
                let args = synap_runtime::from_json(&request["args"]).map_err(|e| e.to_string())?;
                engine
                    .write(entity, &trait_id, required(&request, "method")?, &args)
                    .map_err(|e| e.to_string())?;
                Ok(json!({"ok": true}))
            }
            "edit" => {
                let id = required(&request, "id")?;
                let entity = engine
                    .get_entity(id.parse().map_err(|e| format!("{e}"))?)
                    .map_err(|e| e.to_string())?;
                if entity["heads"] != 1 || entity["deleted"] == true {
                    return Err("entity is deleted or has conflicting versions".into());
                }
                if request
                    .get("expected_history")
                    .is_some_and(|value| value != &entity["history"])
                {
                    return Err("entity changed while editing; reopen it before saving".into());
                }
                let changes = request["changes"]
                    .as_array()
                    .ok_or("changes must be an array")?;
                let ops = changes
                    .iter()
                    .map(|change| {
                        serde_json::from_value(json!({
                            "op": "call", "entity": id, "trait": change["trait"],
                            "method": change["method"], "args": change["args"]
                        }))
                    })
                    .collect::<Result<Vec<synap_runtime::BatchOp>, _>>()
                    .map_err(|e| e.to_string())?;
                let draft = engine.open_draft().map_err(|e| e.to_string())?;
                let result = (|| {
                    engine
                        .batch_in_draft(&draft, ops)
                        .map_err(|e| e.to_string())?;
                    match engine
                        .apply_draft(&draft, false)
                        .map_err(|e| e.to_string())?
                    {
                        synap_runtime::DraftApply::Applied => Ok(json!({"ok": true})),
                        synap_runtime::DraftApply::Warning { .. } => {
                            Err("entity changed while saving".into())
                        }
                    }
                })();
                if result.is_err() {
                    let _ = engine.discard_draft(&draft);
                }
                result
            }
            _ => Err(format!("unknown operation `{operation}`")),
        }
    })
}

/// # Safety
/// `request` must point to a valid NUL-terminated UTF-8 string for this call.
/// Free the returned owned string exactly once using `synap_free`.
#[no_mangle]
pub unsafe extern "C" fn synap_request(request: *const c_char) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        if request.is_null() {
            return Err("null request".to_string());
        }
        let text = unsafe { CStr::from_ptr(request) }
            .to_str()
            .map_err(|e| e.to_string())?;
        if text.len() > 2 * 1024 * 1024 {
            return Err("request exceeds 2 MiB".into());
        }
        request_on_worker(serde_json::from_str(text).map_err(|e| e.to_string())?)
    });
    let response = match result {
        Ok(Ok(value)) => json!({"result": value}),
        Ok(Err(message)) => json!({"error": message}),
        Err(_) => json!({"error": "native engine panicked"}),
    };
    CString::new(response.to_string())
        .expect("JSON has no NUL")
        .into_raw()
}

/// # Safety
/// `response` must be a pointer returned by `synap_request`, freed exactly once.
#[no_mangle]
pub unsafe extern "C" fn synap_free(response: *mut c_char) {
    if !response.is_null() {
        drop(unsafe { CString::from_raw(response) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_notes_tasks_atomic_edit_and_restart() {
        let path = std::env::temp_dir().join(format!(
            "synap-bridge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let send = |request| request_on_worker(request).unwrap();
        send(json!({"op": "open", "path": path}));
        let package: Value = serde_json::from_str(include_str!(
            "../../../app/assets/plugins/notes-database.synap"
        ))
        .unwrap();
        let source = package["source"].as_str().unwrap();
        let validated = send(json!({"op": "validate_data", "source": source}));
        assert_eq!(validated["id"], "synap.notes");
        send(json!({"op": "plugin", "source": source, "install": true}));
        let note = send(json!({"op": "construct", "schema": "synap.notes/note@1",
            "args": {"title": "日记", "body": "第一天", "date": "2026-12-11"}}));
        let task = send(
            json!({"op": "construct", "schema": "synap.notes/task@1", "args": {"title": "写 UI"}}),
        );
        let entity = send(json!({"op": "get", "id": note["id"]}));
        assert_eq!(entity["traits"]["std/HasText@1"]["body"], "第一天");
        let edit = |method: &str| {
            json!({"op": "edit", "id": note["id"], "expected_history": entity["history"], "changes": [
                {"trait": "std/Titled@1", "method": "set_title", "args": {"title": "修改日记"}},
                {"trait": "std/HasText@1", "method": method, "args": {"body": "第二天"}}
            ]})
        };
        assert!(request_on_worker(edit("missing_method")).is_err());
        assert_eq!(
            send(json!({"op": "get", "id": note["id"]}))["traits"]["std/Titled@1"]["title"],
            "日记"
        );
        send(edit("set_body"));
        assert!(request_on_worker(edit("set_body")).is_err());
        send(
            json!({"op": "call", "id": task["id"], "trait": "std/Checkable@1", "method": "set_done", "args": {"done": true}}),
        );
        let query = json!({"op": "read", "queries": {"notes": {"projection": "synap.notes/by_date", "prefix": ["2026-12-11"], "window": {"kind": "page", "limit": 50}}}});
        assert_eq!(
            send(query.clone())["results"]["notes"]["rows"][0]["value"]["title"],
            "修改日记"
        );
        send(json!({"op": "close"}));
        send(json!({"op": "open", "path": path}));
        assert_eq!(
            send(query)["results"]["notes"]["rows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            send(json!({"op": "get", "id": task["id"]}))["traits"]["std/Checkable@1"]["done"],
            true
        );
        let exported = send(json!({"op": "data_sources"}));
        assert_eq!(exported["plugins"][0]["id"], "synap.notes");
        assert_eq!(exported["plugins"][0]["revision"], validated["revision"]);
        let source = exported["plugins"][0]["source"].as_str().unwrap();
        assert_eq!(Plugin::load(source.as_bytes()).unwrap().id(), "synap.notes");
        send(json!({"op": "close"}));
        let imported_path = path.with_extension("imported");
        send(json!({"op": "open", "path": imported_path}));
        send(json!({"op": "plugin", "source": source, "install": true}));
        send(
            json!({"op": "construct", "schema": "synap.notes/task@1", "args": {"title": "分享后重新导入"}}),
        );
        send(json!({"op": "close"}));
        std::fs::remove_file(imported_path).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

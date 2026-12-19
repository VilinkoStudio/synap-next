//! In-process C ABI. The caller owns each session and each returned UTF-8 string.
//! These entry points don't run an HTTP listener or depend on a Flutter runtime.

use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use synap_engine::{MainWatcher, Session};
use synap_surface::{DraftCommand, Library, LibraryError, MetadataQuery, VaultFacts};
use tokio::sync::watch;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    Catalog,
    PluginSource {
        id: String,
    },
    StagePlugin {
        source: String,
    },
    FinishPlugin {
        draft: String,
        root: String,
        apply: bool,
    },
    View {
        id: String,
    },
    Read {
        queries: Value,
    },
    Get {
        id: String,
    },
    GetMany {
        ids: Vec<String>,
    },
    Schema {
        id: String,
    },
    Create {
        schema: String,
        args: Value,
    },
    Call {
        id: String,
        facet: String,
        method: String,
        args: Value,
    },
    Delete {
        id: String,
    },
    Search {
        query: String,
    },
}

fn error(code: &str, message: impl ToString) -> Value {
    json!({"error":{"code":code,"message":message.to_string()}})
}

/// Only the draft created by this window may be published or discarded.
pub struct NativeSession {
    engine: Session,
    review: std::sync::Mutex<Option<String>>,
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        if let Some(id) = self
            .review
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = self.engine.library.draft(DraftCommand::Discard { id });
        }
    }
}

fn execute(handle: &NativeSession, request: Request) -> Result<Value, Value> {
    let session = &handle.engine;
    let lib = &session.library;
    let wire = |e: LibraryError| e.to_json();
    match request {
        Request::Status => Ok(json!({
            "version": synap_engine::VERSION,
            "created": session.created,
            "name": session.server_name,
            "root": lib.root().map_err(|e| error("internal", e))?,
            "custody": lib.custody().map_err(|e| error("internal", e))?,
        })),
        Request::Catalog => lib.metadata(MetadataQuery::Catalog, None).map_err(wire),
        Request::PluginSource { id } => lib
            .metadata(MetadataQuery::PluginSource(id), None)
            .map_err(wire),
        Request::StagePlugin { source } => {
            let mut pending = handle
                .review
                .lock()
                .map_err(|_| error("internal", "Review unavailable"))?;
            if pending.is_some() {
                return Err(error("busy", "Finish the pending plugin review first"));
            }
            let opened = lib.draft(DraftCommand::Open).map_err(wire)?;
            let id = opened["id"]
                .as_str()
                .ok_or_else(|| error("internal", "Missing draft ID"))?;
            *pending = Some(id.to_owned());
            let staged = lib.plugin(&source, true, Some(id)).and_then(|mut report| {
                // The desktop needs counts, never the contents of migrated notes.
                report["entities"]["sample"] = json!([]);
                report["projections"] = Value::Null;
                report["catalog"] = lib.metadata(MetadataQuery::Catalog, Some(id))?;
                Ok(report)
            });
            match staged {
                Ok(report) => Ok(report),
                Err(e) => {
                    lib.draft(DraftCommand::Discard { id: id.to_owned() })
                        .map_err(wire)?;
                    *pending = None;
                    Err(wire(e))
                }
            }
        }
        Request::FinishPlugin { draft, root, apply } => {
            let mut pending = handle
                .review
                .lock()
                .map_err(|_| error("internal", "Review unavailable"))?;
            if pending.as_deref() != Some(&draft) {
                return Err(error("invalid_draft", "Plugin review expired"));
            }
            let result = if apply {
                let result = lib
                    .draft(DraftCommand::ApplyIfCurrent {
                        id: draft,
                        root,
                        rebase: false,
                    })
                    .map_err(wire)?;
                if result["applied"] != true {
                    return Err(error("conflict", "Plugin changes could not be applied"));
                }
                result
            } else {
                lib.draft(DraftCommand::Discard { id: draft })
                    .map_err(wire)?
            };
            *pending = None;
            Ok(result)
        }
        Request::View { id } => lib.metadata(MetadataQuery::View(id), None).map_err(wire),
        Request::Read { queries } => lib.read_group(&queries).map_err(wire),
        Request::Get { id } => lib.get_entity(&id).map_err(wire),
        Request::GetMany { ids } => lib.get_many(&ids, &Default::default(), None).map_err(wire),
        Request::Schema { id } => lib.metadata(MetadataQuery::Schema(id), None).map_err(wire),
        Request::Create { schema, args } => {
            let id = lib.create_entity(&schema, args).map_err(wire)?;
            Ok(json!({"id": id}))
        }
        Request::Call {
            id,
            facet,
            method,
            args,
        } => {
            lib.call_entity(&id, &facet, &method, args).map_err(wire)?;
            Ok(Value::Null)
        }
        Request::Delete { id } => {
            lib.delete_entity(&id).map_err(wire)?;
            Ok(Value::Null)
        }
        Request::Search { query } => Ok(Value::Array(lib.search(&query, 50, None).map_err(wire)?)),
    }
}

fn response(f: impl FnOnce() -> Result<Value, Value>) -> *mut c_char {
    let value = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(data)) => json!({"data":data}),
        Ok(Err(err)) => err,
        Err(_) => error("internal", "Unexpected engine failure"),
    };
    // JSON escapes embedded NULs even when the note contains them.
    CString::new(value.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Returns a JSON response owned by the caller, even before opening a vault.
#[no_mangle]
pub extern "C" fn synap_engine_version() -> *mut c_char {
    response(|| Ok(json!(synap_engine::VERSION)))
}

/// Compile a standalone UI example against the standard definitions in memory.
/// No vault, draft, plugin directory or installation is involved.
///
/// # Safety
/// The caller must supply a live NUL-terminated UTF-8 source and free the JSON result.
#[no_mangle]
pub unsafe extern "C" fn synap_preview(source: *const c_char) -> *mut c_char {
    response(|| {
        if source.is_null() {
            return Err(error("invalid_source", "Missing source"));
        }
        let source = unsafe { CStr::from_ptr(source) }.to_bytes();
        let registry = synap_runtime::Registry::load([synap_runtime::STDLIB.as_bytes(), source])
            .map_err(|e| error("invalid_view", e))?;
        let views = registry
            .views()
            .filter(|(plugin, _)| plugin.id() != "std")
            .map(|(_, view)| {
                json!({
                    "id": view.id.to_string(),
                    "density": view.densities.iter().map(|d| d.as_str()).collect::<Vec<_>>(),
                    "render": synap_runtime::to_json(&view.render)
                })
            })
            .collect::<Vec<_>>();
        Ok(Value::Array(views))
    })
}

/// # Safety
/// `path` must be a live NUL-terminated UTF-8 string and `out` writable for one pointer.
/// A non-null session must be closed once. Free the response even on failure.
#[no_mangle]
pub unsafe extern "C" fn synap_open(
    path: *const c_char,
    out: *mut *mut NativeSession,
) -> *mut c_char {
    response(|| {
        if out.is_null() {
            return Err(error("invalid_path", "Missing output"));
        }
        unsafe { *out = std::ptr::null_mut() };
        if path.is_null() {
            return Err(error("invalid_path", "Missing vault path"));
        }
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|e| error("invalid_path", e))?;
        let session = synap_engine::open_session(Path::new(path), "Synap")
            .map_err(|e| error("open_failed", e))?;
        unsafe {
            *out = Box::into_raw(Box::new(NativeSession {
                engine: session,
                review: Default::default(),
            }))
        };
        Ok(Value::Null)
    })
}

/// # Safety
/// Keep the session and NUL-terminated UTF-8 request alive throughout the call.
/// Free each response once with synap_free.
#[no_mangle]
pub unsafe extern "C" fn synap_request(
    session: *const NativeSession,
    request: *const c_char,
) -> *mut c_char {
    response(|| {
        let session =
            unsafe { session.as_ref() }.ok_or_else(|| error("closed", "No open vault"))?;
        if request.is_null() {
            return Err(error("invalid_query", "Missing request"));
        }
        let input = unsafe { CStr::from_ptr(request) }.to_bytes();
        let request = serde_json::from_slice(input).map_err(|e| error("invalid_query", e))?;
        execute(session, request)
    })
}

/// This receiver owns no session reference. Closing the vault wakes a blocked reader.
pub struct MainWatch {
    roots: std::sync::Mutex<watch::Receiver<Option<String>>>,
    stop: watch::Sender<bool>,
    runtime: tokio::runtime::Runtime,
}

/// # Safety
/// The session must be live. Release a non-null result once with synap_unwatch.
#[no_mangle]
pub unsafe extern "C" fn synap_watch(session: *const NativeSession) -> *mut MainWatch {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return std::ptr::null_mut();
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(MainWatch {
        roots: std::sync::Mutex::new(session.engine.library.subscribe_main()),
        stop: watch::channel(false).0,
        runtime,
    }))
}

/// # Safety
/// Block on a worker thread with a live watch. The caller owns the JSON result.
#[no_mangle]
pub unsafe extern "C" fn synap_wait(handle: *const MainWatch) -> *mut c_char {
    response(|| {
        let handle = unsafe { handle.as_ref() }.ok_or_else(|| error("closed", "No watch"))?;
        let mut roots = handle
            .roots
            .try_lock()
            .map_err(|_| error("busy", "Watch already in use"))?;
        let mut stop = handle.stop.subscribe();
        if *stop.borrow() {
            return Ok(Value::Null);
        }
        handle.runtime.block_on(async {
            tokio::select! {
                _ = stop.changed() => Ok(Value::Null),
                result = roots.changed() => match result {
                    Ok(()) => Ok(json!({"root": *roots.borrow_and_update()})),
                    Err(_) => Ok(Value::Null),
                }
            }
        })
    })
}

/// # Safety
/// The watch must be live. May run concurrently with synap_wait.
#[no_mangle]
pub unsafe extern "C" fn synap_cancel_watch(handle: *const MainWatch) {
    if let Some(handle) = unsafe { handle.as_ref() } {
        handle.stop.send_replace(true);
    }
}

/// # Safety
/// Release once after all waits and cancellations have returned.
#[no_mangle]
pub unsafe extern "C" fn synap_unwatch(handle: *mut MainWatch) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// # Safety
/// Pass a JSON result from this library exactly once.
#[no_mangle]
pub unsafe extern "C" fn synap_free(response: *mut c_char) {
    if !response.is_null() {
        drop(unsafe { CString::from_raw(response) });
    }
}

/// # Safety
/// Close only the handle from synap_open, once all requests have completed.
#[no_mangle]
pub unsafe extern "C" fn synap_close(session: *mut NativeSession) {
    if !session.is_null() {
        // EngineLibrary::drop stops the worker and joins its thread.
        let _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(session) })));
    }
}

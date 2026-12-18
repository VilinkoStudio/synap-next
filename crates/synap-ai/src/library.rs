//! In-process [`ToolHost`] backed directly by [`synap_surface::Library`].
//!
//! Native hosts (FFI) and `synap-node`'s embedded queue worker run in the same
//! process as the opened vault. This type is only the blocking-pool transport:
//! argument decoding, the `Library` call and the success/error envelope all
//! come from [`synap_tools::execute`], the same mapping MCP and HTTP expose, so
//! the three surfaces cannot drift.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};
use synap_surface::{DraftCommand, Library, LibraryError, MetadataQuery};
use synap_tools::{
    execute::ToolCall, AttachArgs, CallArgs, ConstructArgs, GetArgs, PluginArgs, QueryArgs,
    ToolError, ToolHost,
};

/// A [`ToolHost`] that dispatches directly to an in-process [`Library`].
///
/// [`Library`] methods are synchronous (they forward to the single library
/// thread), so every call runs on Tokio's blocking pool via
/// [`tokio::task::spawn_blocking`].
#[derive(Clone)]
pub struct LibraryToolHost {
    library: Arc<dyn Library>,
    server_name: String,
}

impl std::fmt::Debug for LibraryToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryToolHost")
            .field("server_name", &self.server_name)
            .finish()
    }
}

impl LibraryToolHost {
    /// Wrap an opened [`Library`] as an in-process tool host.
    #[must_use]
    pub fn new(library: Arc<dyn Library>) -> Self {
        Self {
            library,
            server_name: "synap-in-process".to_owned(),
        }
    }

    /// Override the label reported by `status`.
    #[must_use]
    pub fn with_server_name(mut self, name: impl Into<String>) -> Self {
        self.server_name = name.into();
        self
    }

    /// Read the lightweight UI catalog at main (`None`) or one explicit draft.
    ///
    /// Useful for warming up an ingest harness without pulling the full plugin
    /// authoring guide on every user input.
    ///
    /// # Errors
    ///
    /// Returns [`ToolError`] if the vault rejects the draft id or the blocking
    /// task fails to join.
    pub async fn catalog_in(&self, draft: Option<&str>) -> Result<Value, ToolError> {
        let draft = draft.map(str::to_owned);
        self.run(move |lib| lib.metadata(MetadataQuery::Catalog, draft.as_deref()))
            .await
    }

    async fn run<F>(&self, work: F) -> Result<Value, ToolError>
    where
        F: FnOnce(&dyn Library) -> Result<Value, LibraryError> + Send + 'static,
    {
        let library = Arc::clone(&self.library);
        tokio::task::spawn_blocking(move || work(library.as_ref()))
            .await
            .map_err(|err| ToolError::new(format!("library task aborted: {err}")))?
            .map_err(ToolError::from_library)
    }

    /// Run one decoded call through the shared execution mapping.
    async fn execute(&self, call: ToolCall) -> Result<Value, ToolError> {
        let library = Arc::clone(&self.library);
        tokio::task::spawn_blocking(move || synap_tools::execute::run(library.as_ref(), call))
            .await
            .map_err(|err| ToolError::new(format!("library task aborted: {err}")))?
    }
}

#[async_trait]
impl ToolHost for LibraryToolHost {
    async fn status(&self) -> Result<Value, ToolError> {
        let server_name = self.server_name.clone();
        self.run(move |lib| {
            let root = lib.root().map_err(LibraryError::internal)?;
            let custody = lib.custody().map_err(LibraryError::internal)?;
            Ok(json!({
                "server": server_name,
                "vault_open": true,
                "root": root,
                "custody": custody,
            }))
        })
        .await
    }

    async fn describe(&self) -> Result<Value, ToolError> {
        self.describe_in(None).await
    }

    async fn describe_in(&self, draft: Option<&str>) -> Result<Value, ToolError> {
        let draft = draft.map(str::to_owned);
        self.run(move |lib| lib.metadata(MetadataQuery::Describe, draft.as_deref()))
            .await
    }

    async fn search(&self, args: synap_tools::SearchArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Search(args)).await
    }

    async fn query(&self, args: QueryArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Query(Box::new(args))).await
    }

    async fn get(&self, args: GetArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Get(args)).await
    }

    async fn construct(&self, args: ConstructArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Construct(args)).await
    }

    async fn attach(&self, args: AttachArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Attach(args)).await
    }

    async fn call(&self, args: CallArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Call(args)).await
    }

    async fn plugin(&self, args: PluginArgs) -> Result<Value, ToolError> {
        self.execute(ToolCall::Plugin(args)).await
    }

    async fn draft(&self, command: DraftCommand) -> Result<Value, ToolError> {
        self.execute(ToolCall::Draft(command)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use synap_surface::VaultFacts;

    #[derive(Default)]
    struct StubLibrary {
        log: Mutex<Vec<String>>,
    }

    impl VaultFacts for StubLibrary {
        fn root(&self) -> Result<Option<String>, String> {
            Ok(Some("abc123".to_owned()))
        }

        fn custody(&self) -> Result<String, String> {
            Ok("embedded".to_owned())
        }
    }

    impl Library for StubLibrary {
        fn delete_in(&self, _: &str, _: Option<&str>) -> Result<(), LibraryError> {
            unreachable!("the AI tool host deletes through draft.batch")
        }

        fn stage_remove_view(&self, _: &str, _: &str) -> Result<Value, LibraryError> {
            unreachable!("the tool host does not remove views")
        }

        fn create_entity(&self, schema: &str, args: Value) -> Result<String, LibraryError> {
            self.create_in(schema, args, None)
        }

        fn call_entity(
            &self,
            entity: &str,
            trait_name: &str,
            method: &str,
            args: Value,
        ) -> Result<(), LibraryError> {
            self.call_in(entity, trait_name, method, args, None)
        }

        fn search(
            &self,
            query: &str,
            limit: usize,
            draft: Option<&str>,
        ) -> Result<Vec<Value>, LibraryError> {
            Ok(vec![
                json!({"query": query, "limit": limit, "draft": draft}),
            ])
        }

        fn rows(
            &self,
            projection: &str,
            key: Option<Value>,
            limit: usize,
        ) -> Result<Vec<Value>, LibraryError> {
            self.rows_in(projection, key, limit, None)
        }

        fn metadata(
            &self,
            query: MetadataQuery,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("metadata:{query:?}:{draft:?}"));
            Ok(json!({ "schemas": [], "draft": draft }))
        }

        fn get_entity(&self, entity: &str) -> Result<Value, LibraryError> {
            self.get_in(entity, None)
        }

        fn plugin(
            &self,
            _source: &str,
            install: bool,
            draft: Option<&str>,
        ) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("plugin:{install}:{draft:?}"));
            Ok(json!({ "ok": true }))
        }

        fn create_in(
            &self,
            schema: &str,
            _args: Value,
            draft: Option<&str>,
        ) -> Result<String, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("create:{schema}:{draft:?}"));
            Ok("0193a-entity".to_owned())
        }

        fn attach_in(
            &self,
            entity: &str,
            trait_name: &str,
            schema: Option<&str>,
            _args: Value,
            draft: Option<&str>,
        ) -> Result<String, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("attach:{entity}:{trait_name}:{schema:?}:{draft:?}"));
            Ok("0193a-attached".to_owned())
        }

        fn call_in(
            &self,
            entity: &str,
            trait_name: &str,
            method: &str,
            _args: Value,
            draft: Option<&str>,
        ) -> Result<(), LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("call:{entity}:{trait_name}:{method}:{draft:?}"));
            Ok(())
        }

        fn read_group_in(&self, _queries: Value, _: Option<&str>) -> Result<Value, LibraryError> {
            Ok(json!({}))
        }

        fn rows_in(
            &self,
            projection: &str,
            _key: Option<Value>,
            limit: usize,
            draft: Option<&str>,
        ) -> Result<Vec<Value>, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("rows:{projection}:{limit}:{draft:?}"));
            Ok(vec![json!({ "title": "row1" })])
        }

        fn get_in(&self, entity: &str, draft: Option<&str>) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("get:{entity}:{draft:?}"));
            Ok(json!({ "id": entity }))
        }

        fn draft(&self, command: DraftCommand) -> Result<Value, LibraryError> {
            self.log
                .lock()
                .expect("lock poisoned")
                .push(format!("draft:{command:?}"));
            Ok(json!({ "id": "d1" }))
        }
    }

    #[tokio::test]
    async fn forwards_every_tool_and_preserves_http_shapes() {
        let lib = Arc::new(StubLibrary::default());
        let host = LibraryToolHost::new(lib.clone()).with_server_name("mobile-local");

        let status = host.status().await.expect("status");
        assert_eq!(status["server"], "mobile-local");
        assert_eq!(status["root"], "abc123");
        assert_eq!(status["custody"], "embedded");

        let created = host
            .construct(ConstructArgs {
                schema: "mem/note@1".to_owned(),
                args: json!({"title": "hi"}),
                draft: Some("d1".to_owned()),
            })
            .await
            .expect("construct");
        assert_eq!(created["id"], "0193a-entity");

        let attached = host
            .attach(AttachArgs {
                entity: "0193a-entity".to_owned(),
                trait_id: "std/Checkable@1".to_owned(),
                schema: Some("std/check@1".to_owned()),
                args: json!({}),
                draft: Some("d1".to_owned()),
            })
            .await
            .expect("attach");
        assert_eq!(attached["id"], "0193a-attached");
        assert!(lib
            .log
            .lock()
            .expect("lock poisoned")
            .iter()
            .any(|line| line
                == "attach:0193a-entity:std/Checkable@1:Some(\"std/check@1\"):Some(\"d1\")"));

        let called = host
            .call(CallArgs {
                entity: "0193a-entity".to_owned(),
                trait_id: "std/Titled@1".to_owned(),
                method: "set_title".to_owned(),
                args: json!({"title": "updated"}),
                draft: Some("d1".to_owned()),
            })
            .await
            .expect("call");
        assert_eq!(called["id"], "0193a-entity");

        let rows = host
            .query(QueryArgs {
                projection: "mem/recent".to_owned(),
                limit: Some(10),
                key: None,
                window: None,
                direction: None,
                range: None,
                text_prefix: None,
                draft: Some("d1".to_owned()),
            })
            .await
            .expect("query");
        assert_eq!(rows.as_array().expect("array").len(), 1);

        let found = host
            .dispatch("search", json!({"query":"旅行","draft":"d1"}))
            .await
            .unwrap();
        assert_eq!(found, json!([{"query":"旅行","limit":20,"draft":"d1"}]));

        let cat = host.catalog_in(Some("d1")).await.expect("catalog");
        assert_eq!(cat["draft"], "d1");

        let too_large = host
            .query(QueryArgs {
                projection: "mem/recent".to_owned(),
                limit: Some(1001),
                key: None,
                window: None,
                direction: None,
                range: None,
                text_prefix: None,
                draft: None,
            })
            .await
            .expect_err("limit above 1000 must fail");
        assert_eq!(too_large.status, Some(400));
    }
}

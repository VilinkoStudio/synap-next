//! 目标解析是各 surface 共用的唯一规则：只有真正缺省才是 main。
//!
//! 这些用例同时是 T13 的“错误样例”：空串与纯空白都是 400
//! `invalid_query` / `draft id must not be empty`，未知 id 交给库报
//! `draft_missing`，有效 id 原样传递；发布一律带审核根。

use synap_surface::{
    capabilities, draft_target, page_limit, required_draft_id, DraftAction, DraftCommand,
    ErrorCode, LibraryError, CAPABILITIES, DEFAULT_ROWS_LIMIT, MAX_PAGE_LIMIT,
};

fn blank_error() -> LibraryError {
    LibraryError::invalid("draft id must not be empty")
}

#[test]
fn only_a_missing_target_means_main() {
    assert_eq!(draft_target(None).unwrap(), None);

    for blank in ["", " ", "\t", "  \n "] {
        let err = draft_target(Some(blank)).unwrap_err();
        assert_eq!(err.status, blank_error().status, "{blank:?}");
        assert_eq!(err.message, blank_error().message, "{blank:?}");
        assert_eq!(err.code, ErrorCode::InvalidQuery, "{blank:?}");
    }
}

#[test]
fn a_valid_target_is_never_trimmed_into_an_alias() {
    for id in ["d1", " d1", "d1 ", " d1 ", "draft/d1"] {
        assert_eq!(draft_target(Some(id)).unwrap(), Some(id), "{id:?}");
    }
    // A padded id is not the id `d1`; the surface passes it through untouched
    // and the library reports it as unknown instead of resolving an alias.
    assert_ne!(draft_target(Some(" d1 ")).unwrap(), Some("d1"));
}

#[test]
fn a_required_target_distinguishes_missing_from_blank() {
    let missing = required_draft_id(None).unwrap_err();
    assert_eq!(missing.status, 400);
    assert_eq!(missing.message, "draft id is required");
    assert_eq!(missing.code, ErrorCode::InvalidQuery);

    for blank in ["", "   "] {
        let err = required_draft_id(Some(blank)).unwrap_err();
        assert_eq!(err.status, 400, "{blank:?}");
        assert_eq!(err.message, "draft id must not be empty", "{blank:?}");
    }

    assert_eq!(required_draft_id(Some("d1")).unwrap(), "d1");
    assert_eq!(required_draft_id(Some(" d1 ")).unwrap(), " d1 ");
}

#[test]
fn every_lifecycle_command_requires_a_non_blank_target() {
    let actions = [
        DraftAction::Changeset,
        DraftAction::Undo,
        DraftAction::Apply,
        DraftAction::Discard,
        DraftAction::Batch,
    ];
    for action in actions {
        let missing = DraftCommand::from_parts(
            action,
            None,
            None,
            false,
            20,
            Some("root"),
            Some(serde_json::json!([])),
        );
        assert_eq!(
            missing.unwrap_err().message,
            "draft id is required",
            "{action}"
        );

        for blank in ["", "   "] {
            let err = DraftCommand::from_parts(
                action,
                Some(blank),
                None,
                false,
                20,
                Some("root"),
                Some(serde_json::json!([])),
            )
            .unwrap_err();
            assert_eq!(err.status, 400, "{action} {blank:?}");
            assert_eq!(
                err.message, "draft id must not be empty",
                "{action} {blank:?}"
            );
        }
    }

    // `open`/`list` take no target at all.
    for action in [DraftAction::Open, DraftAction::List] {
        let command = DraftCommand::from_parts(action, None, None, false, 20, None, None).unwrap();
        assert_eq!(command.action(), action);
    }
}

#[test]
fn publishing_always_carries_the_reviewed_root() {
    // An apply without a token never falls back to the draft's current root.
    let missing =
        DraftCommand::from_parts(DraftAction::Apply, Some("d1"), None, false, 20, None, None)
            .unwrap_err();
    assert_eq!(missing.status, 400);
    assert_eq!(missing.code, ErrorCode::InvalidQuery);
    assert_eq!(
        missing.message,
        "expected_root is required to publish a reviewed draft"
    );
    for blank in [Some(""), Some("   ")] {
        assert!(DraftCommand::from_parts(
            DraftAction::Apply,
            Some("d1"),
            None,
            false,
            20,
            blank,
            None
        )
        .is_err());
    }

    let command = DraftCommand::from_parts(
        DraftAction::Apply,
        Some("d1"),
        None,
        true,
        20,
        Some("abc123"),
        None,
    )
    .unwrap();
    assert_eq!(
        command,
        DraftCommand::ApplyIfCurrent {
            id: "d1".to_owned(),
            rebase: true,
            root: "abc123".to_owned(),
        }
    );
    assert_eq!(command.action(), DraftAction::Apply);
}

#[test]
fn a_valid_command_carries_the_exact_id() {
    let command = DraftCommand::from_parts(
        DraftAction::Batch,
        Some(" d1 "),
        None,
        false,
        20,
        None,
        Some(serde_json::json!([])),
    )
    .unwrap();
    assert_eq!(
        command,
        DraftCommand::Batch {
            id: " d1 ".to_owned(),
            ops: serde_json::json!([]),
        }
    );
}

#[test]
fn limits_share_one_default_and_one_upper_bound() {
    assert_eq!(page_limit(None, DEFAULT_ROWS_LIMIT).unwrap(), 50);
    assert_eq!(page_limit(Some(1), DEFAULT_ROWS_LIMIT).unwrap(), 1);
    assert_eq!(
        page_limit(Some(MAX_PAGE_LIMIT), DEFAULT_ROWS_LIMIT).unwrap(),
        MAX_PAGE_LIMIT
    );

    let zero = page_limit(Some(0), DEFAULT_ROWS_LIMIT).unwrap_err();
    assert_eq!((zero.status, zero.code), (400, ErrorCode::InvalidQuery));
    assert_eq!(zero.message, "limit must be at least 1");

    let too_big = page_limit(Some(MAX_PAGE_LIMIT + 1), DEFAULT_ROWS_LIMIT).unwrap_err();
    assert_eq!(
        (too_big.status, too_big.code),
        (400, ErrorCode::InvalidQuery)
    );
    assert_eq!(too_big.message, "limit must be at most 1000");
}

#[test]
fn error_codes_are_stable_and_carry_their_flags() {
    for code in [
        ErrorCode::InvalidQuery,
        ErrorCode::UnknownProjection,
        ErrorCode::StaleCursor,
        ErrorCode::QueryTooLarge,
        ErrorCode::DraftChanged,
        ErrorCode::MainMoved,
        ErrorCode::DraftMissing,
        ErrorCode::NotFound,
        ErrorCode::Forbidden,
        ErrorCode::NotOpen,
        ErrorCode::AppliedReload,
        ErrorCode::Internal,
    ] {
        assert_eq!(ErrorCode::parse(code.as_str()), Some(code));
    }
    assert_eq!(ErrorCode::parse("unknown-code"), None);

    let changed = LibraryError::draft_changed("d1");
    assert_eq!(
        (changed.status, changed.code),
        (409, ErrorCode::DraftChanged)
    );
    assert!(!changed.retryable && !changed.committed);
    assert_eq!(changed.details.as_ref().unwrap()["draft"], "d1");

    let moved = LibraryError::main_moved("d1");
    assert_eq!((moved.status, moved.code), (409, ErrorCode::MainMoved));

    let reload = LibraryError::applied_reload("reload failed");
    assert_eq!(reload.status, 500);
    assert_eq!(reload.code, ErrorCode::AppliedReload);
    assert!(reload.committed, "the write reached main");
    assert!(!reload.retryable, "must not be retried as a write");

    let wire = changed.to_json();
    assert_eq!(wire["error"]["code"], "draft_changed");
    assert_eq!(wire["error"]["message"], changed.message);
    assert_eq!(wire["error"]["retryable"], false);
    assert_eq!(wire["error"]["committed"], false);
    assert_eq!(wire["error"]["details"]["draft"], "d1");

    // Status defaults never claim a domain reason they do not know.
    assert_eq!(ErrorCode::from_status(404), ErrorCode::NotFound);
    assert_eq!(ErrorCode::from_status(409), ErrorCode::StaleCursor);
    assert_eq!(ErrorCode::from_status(418), ErrorCode::Internal);
}

#[test]
fn capability_table_is_unique_and_matches_the_wire_shape() {
    let mut names: Vec<&str> = CAPABILITIES.iter().map(|cap| cap.operation).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), CAPABILITIES.len(), "duplicate operation name");

    for cap in &CAPABILITIES {
        assert!(
            cap.http || cap.ffi || cap.node || cap.ai,
            "{} is declared for no host",
            cap.operation
        );
        assert!(
            cap.main
                || cap.draft
                || cap.operation.starts_with("draft.")
                || cap.operation == "vault.maintenance",
            "{} names a target",
            cap.operation
        );
    }

    let apply = CAPABILITIES
        .iter()
        .find(|cap| cap.operation == "draft.apply")
        .unwrap();
    assert!(!apply.main && apply.draft, "apply targets one draft");

    let wire = capabilities();
    let rows = wire["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["operation"] == "rows")
        .unwrap();
    assert_eq!(rows["targets"], serde_json::json!(["main", "draft"]));
    assert_eq!(
        rows["hosts"],
        serde_json::json!(["http", "ffi", "node", "ai"])
    );

    let delete = wire["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["operation"] == "delete")
        .unwrap();
    assert_eq!(delete["hosts"], serde_json::json!(["http", "ffi", "node"]));
}

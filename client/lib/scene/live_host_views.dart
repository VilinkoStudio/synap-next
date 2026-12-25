import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart' show setEquals;
import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/record_actions.dart';
import '../backend/synap_backend.dart';
import '../backend/workspace_pages.dart';
import '../design/markdown/markdown_syntax.dart';
import '../design/markdown/markdown_view.dart';
import '../design/synap_kit.dart';
import '../design/synap_logo.dart';
import '../design/synap_tokens.dart';
import '../shell/delete_confirmation.dart';
import '../shell/scene_actions.dart';
import '../shell/scrolled_title.dart';
import '../store/range_store.dart';
import '../store/ui_settings.dart';
import '../views/create_form.dart' show openEntryForm;
import '../writing/writing.dart';
import '../writing/writing_store.dart' show bodyOf, headOf;
import '../writing/writing_view.dart';
import '../views/generic_trait_view.dart'
    show
        fieldLabel,
        formatTime,
        formatTimeShort,
        isHlc,
        isTypedRef,
        prettify,
        refIdOf,
        shortId;
import 'declarative_view.dart';
import 'host_containers.dart';
import 'view_types.dart';
import 'synap_frame.dart';
import 'view_matcher.dart';

part 'live_host/stage.dart';
part 'live_host/projection_view.dart';
part 'live_host/entity_page.dart';
part 'live_host/record_uses.dart';
part 'live_host/entity_fields.dart';
part 'live_host/host_check_panel.dart';
part 'live_host/text_edit_dialog.dart';
part 'live_host/lens_menu.dart';
part 'live_host/embed_slots.dart';
part 'live_host/view_composition.dart';
part 'live_host/row_evidence.dart';
part 'live_host/row_body.dart';
part 'live_host/row_actions.dart';
part 'live_host/row_chrome.dart';
part 'live_host/reference_windows.dart';
part 'live_host/stream.dart';

/// Lens 菜单里「默认八槽卡框」的显式选择：与 `null`（自动匹配）区分开。
///
/// 012 §三.1 把默认卡框放在匹配阶梯最后一档；用户显式切到它时，声明式 view 必须
/// 整体让位（而不是清掉 pin 后又自动命中最高特异性的那条 view）。
const String kDefaultFrameLens = '__default__';

class _LiveWorkspaceScope extends InheritedWidget {
  const _LiveWorkspaceScope({required this.viewport, required super.child});

  final WorkspaceViewport? viewport;

  static WorkspaceViewport? maybeOf(BuildContext context) => context
      .dependOnInheritedWidgetOfExactType<_LiveWorkspaceScope>()
      ?.viewport;

  @override
  bool updateShouldNotify(_LiveWorkspaceScope oldWidget) =>
      !identical(viewport, oldWidget.viewport);
}

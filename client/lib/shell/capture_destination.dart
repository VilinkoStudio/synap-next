import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/workspace_pages.dart';
import '../design/synap_tokens.dart';
import '../store/projection_rows.dart';

const captureLibraryLabel = '资料库';
const captureUnspecifiedLabel = '不指定';

/// 一处写作的位置：页面和打开的记录。回到这里就接着写。
String writingPlace(WorkspaceViewport viewport) =>
    '${viewport.currentPage?.id ?? ''}\u0000${viewport.currentEntityId ?? ''}';

String captureDestinationLabel(String? id, Map<String, String> contexts) {
  if (id == null || id.isEmpty) return captureLibraryLabel;
  return contexts[id] ?? id;
}

String captureSavedLabel(String? into) =>
    into == null || into.isEmpty ? '已记入$captureLibraryLabel' : '已记入「$into」';

/// The picker also offers contexts without a sidebar entry.
Future<Map<String, String>> loadCaptureContexts(
  LiveSessionController session,
) async {
  final backend = session.backend;
  if (backend == null || !session.projections.contains(workspaceContexts)) {
    return {};
  }
  final rows = await readProjectionRows(
    backend,
    projection: workspaceContexts,
    fromRow: contextNameFromRow,
  );
  return {
    for (final entry in rows)
      entry.key: entry.value.isEmpty ? entry.key : entry.value,
  };
}

Future<String?> showCaptureDestinationSheet(
  BuildContext context, {
  required String? selected,
  required Map<String, String> contexts,
}) {
  final choices = contexts.entries.toList();
  return showModalBottomSheet<String>(
    context: context,
    useSafeArea: true,
    builder: (ctx) => SafeArea(
      child: ListView(
        shrinkWrap: true,
        children: [
          ListTile(
            title: const Text(captureUnspecifiedLabel),
            subtitle: const Text(captureLibraryLabel),
            selected: selected == null || selected.isEmpty,
            onTap: () => Navigator.pop(ctx, ''),
          ),
          for (final entry in choices)
            ListTile(
              title: Text(entry.value, overflow: TextOverflow.ellipsis),
              selected: entry.key == selected,
              onTap: () => Navigator.pop(ctx, entry.key),
            ),
        ],
      ),
    ),
  );
}

class CaptureDestinationButton extends StatelessWidget {
  const CaptureDestinationButton({
    super.key,
    required this.label,
    required this.onPressed,
    this.enabled = true,
  });

  final String label;
  final VoidCallback? onPressed;
  final bool enabled;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Align(
      alignment: Alignment.centerLeft,
      child: Tooltip(
        message: '记入情景',
        child: InkWell(
          onTap: enabled ? onPressed : null,
          borderRadius: BorderRadius.circular(t.controlRadius),
          hoverColor: t.hoverBg,
          child: Padding(
            padding: const EdgeInsets.fromLTRB(8, 6, 6, 6),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Flexible(
                  child: Text(
                    '记入 $label',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: t
                        .textStyle(SynapTextRole.caption)
                        .copyWith(fontSize: 12.5, color: t.textSecondary),
                  ),
                ),
                const SizedBox(width: 2),
                Icon(Icons.expand_more_rounded, size: 15, color: t.textMuted),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

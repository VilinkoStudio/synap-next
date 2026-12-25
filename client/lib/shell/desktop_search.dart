import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'workspace_directory.dart';

class WorkspaceSearch extends StatefulWidget {
  const WorkspaceSearch({
    super.key,
    required this.items,
    required this.onOpen,
    required this.onClose,
  });
  final List<DirectoryItem> items;
  final ValueChanged<String> onOpen;
  final VoidCallback onClose;
  @override
  State<WorkspaceSearch> createState() => _WorkspaceSearchState();
}

class _WorkspaceSearchState extends State<WorkspaceSearch> {
  String query = '';
  int _highlighted = 0;
  final _focus = FocusNode();
  final _input = TextEditingController();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) _focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _focus.dispose();
    _input.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final results = widget.items
        .where(
          (e) => '${e.title} ${e.id}'.toLowerCase().contains(
            query.trim().toLowerCase(),
          ),
        )
        .take(8)
        .toList();
    final t = SynapTokens.of(context);
    void move(int by) {
      if (results.isEmpty) return;
      setState(() => _highlighted = (_highlighted + by) % results.length);
    }

    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.escape): widget.onClose,
        const SingleActivator(LogicalKeyboardKey.arrowDown): () => move(1),
        const SingleActivator(LogicalKeyboardKey.arrowUp): () => move(-1),
      },
      child: Material(
        color: t.surfaceBg,
        elevation: 12,
        shadowColor: Colors.black.withValues(alpha: t.isDark ? 0.6 : 0.3),
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(t.cardRadius + 2),
          side: BorderSide(color: t.border, width: t.borderWidth),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(14, 7, 8, 7),
              child: Row(
                children: [
                  Icon(Icons.search_rounded, size: 18, color: t.textMuted),
                  Expanded(
                    child: SynapTextField(
                      controller: _input,
                      focusNode: _focus,
                      bare: true,
                      hintText: '搜索页面…',
                      onChanged: (s) => setState(() {
                        query = s;
                        _highlighted = 0;
                      }),
                      onSubmitted: (_) {
                        if (results.isNotEmpty) {
                          widget.onOpen(results[_highlighted].id);
                        }
                      },
                    ),
                  ),
                  SynapIconButton(
                    tooltip: '关闭搜索',
                    icon: Icons.close_rounded,
                    size: 17,
                    onPressed: widget.onClose,
                  ),
                ],
              ),
            ),
            const SynapDivider(),
            Flexible(
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(6),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (results.isEmpty)
                      Padding(
                        padding: const EdgeInsets.all(12),
                        child: Text(
                          '没有匹配的页面',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      ),
                    for (final (i, e) in results.indexed)
                      SynapNavTile(
                        icon: e.icon,
                        label: e.title,
                        selected: i == _highlighted,
                        trailing: e.listed
                            ? null
                            : Text(
                                '未在侧栏列出',
                                style: t.textStyle(SynapTextRole.caption),
                              ),
                        onTap: () => widget.onOpen(e.id),
                      ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

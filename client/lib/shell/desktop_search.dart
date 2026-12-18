import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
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
  final _focus = FocusNode();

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
        .take(6);
    return CallbackShortcuts(
      bindings: {
        const SingleActivator(LogicalKeyboardKey.escape): widget.onClose,
      },
      child: Material(
        color: Theme.of(context).colorScheme.surface,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              focusNode: _focus,
              onChanged: (s) => setState(() => query = s),
              onSubmitted: (_) {
                if (results.isNotEmpty) widget.onOpen(results.first.id);
              },
              decoration: InputDecoration(
                prefixIcon: const Icon(Icons.search),
                hintText: '搜索页面…',
                suffixIcon: IconButton(
                  tooltip: '关闭搜索',
                  icon: const Icon(Icons.close),
                  onPressed: widget.onClose,
                ),
              ),
            ),
            if (results.isEmpty) const ListTile(title: Text('没有匹配的页面')),
            for (final e in results)
              ListTile(
                dense: true,
                leading: Icon(e.icon),
                title: Text(
                  e.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
                subtitle: e.listed ? null : const Text('未在侧栏列出'),
                onTap: () => widget.onOpen(e.id),
              ),
          ],
        ),
      ),
    );
  }
}

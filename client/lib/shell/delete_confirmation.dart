import 'package:flutter/material.dart';

enum DeleteTarget {
  view('删除视图', '只删除这个视图。原始记录和生成视图的规则都会保留。'),
  page('删除入口', '只删除这个侧栏入口，原记录仍可搜索和打开。'),
  context('删除情景', '这个情景的所有入口都会删除，包括已隐藏的入口。情景里的记录会保留。'),
  note('删除笔记', '这篇笔记将从时间线、所有情景和侧栏中消失。'),
  record('删除记录', '这条记录将从时间线、所有情景和侧栏中消失。'),
  membership('移出情景', '只从当前情景中移出，原记录和其他情景中的归属都会保留。');

  const DeleteTarget(this.label, this.effect);
  final String label;
  final String effect;
}

Future<bool> confirmDeletion(
  BuildContext context,
  DeleteTarget target, {
  required String title,
}) async {
  final name = title.trim();
  final removeOnly = target == DeleteTarget.membership;
  return await showDialog<bool>(
        context: context,
        builder: (context) {
          final colors = Theme.of(context).colorScheme;
          return AlertDialog(
            scrollable: true,
            title: Text('${target.label}？'),
            content: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                if (name.isNotEmpty) ...[
                  Text(
                    name,
                    maxLines: 3,
                    overflow: TextOverflow.ellipsis,
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                  const SizedBox(height: 8),
                ],
                Text(target.effect),
                if (!removeOnly) const Text('此操作无法撤销。'),
              ],
            ),
            actions: [
              TextButton(
                autofocus: true,
                onPressed: () => Navigator.pop(context, false),
                child: const Text('取消'),
              ),
              FilledButton(
                style: removeOnly
                    ? null
                    : FilledButton.styleFrom(
                        backgroundColor: colors.error,
                        foregroundColor: colors.onError,
                      ),
                onPressed: () => Navigator.pop(context, true),
                child: Text(target.label),
              ),
            ],
          );
        },
      ) ??
      false;
}

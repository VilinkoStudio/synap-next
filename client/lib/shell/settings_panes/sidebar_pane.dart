import 'package:flutter/material.dart';

import '../../backend/live_session.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 分页：侧栏（完整页面目录 + 是否在侧栏列出）
class SidebarPane extends StatelessWidget {
  const SidebarPane({super.key, required this.session});

  final LiveSessionController session;

  Future<void> _toggle(String id, bool listed) async {
    try {
      await session.setPageListed(id, listed);
    } catch (_) {
      // 写入失败时目录订阅不会变化，开关保持原值。
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return ListenableBuilder(
      listenable: session,
      builder: (context, _) {
        final pages = session.allPages;
        return Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text('侧栏页面', style: t.sectionLabelStyle),
            const SizedBox(height: 6),
            Text(
              '完整页面目录来自 synap.workspace/all_pages。关掉的页面会从侧栏隐藏，但数据与投影仍然可用。',
              style: t.textStyle(SynapTextRole.caption),
            ),
            const SizedBox(height: 12),
            if (pages.isEmpty)
              Text(
                '当前节点没有提供页面目录（synap.workspace/all_pages）。',
                style: t.textStyle(SynapTextRole.body),
              )
            else
              for (final page in pages)
                Padding(
                  padding: const EdgeInsets.only(bottom: 8),
                  child: SynapSurface(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 12,
                      vertical: 8,
                    ),
                    child: Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                page.title,
                                style: t.textStyle(SynapTextRole.body),
                              ),
                              if (page.tags.isNotEmpty)
                                Text(
                                  page.tags.map((tag) => '#$tag').join(' '),
                                  style: t.textStyle(SynapTextRole.caption),
                                ),
                            ],
                          ),
                        ),
                        SynapSwitch(
                          value: page.listed,
                          onChanged: (listed) => _toggle(page.id, listed),
                        ),
                      ],
                    ),
                  ),
                ),
          ],
        );
      },
    );
  }
}

import 'package:flutter/material.dart';

import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import '../scene/scene_model.dart';

/// 全局统一入口与场景快速跳转（003 §三 `std/Capturable` + `⌘K` 命令条）。
///
/// 桌面端以居中悬浮面板弹出，移动端以自适应弹层呈现。
Future<void> showQuickCaptureModal(
  BuildContext context, {
  required WorkspaceState state,
}) {
  return showDialog<void>(
    context: context,
    barrierColor: Colors.black.withValues(alpha: 0.32),
    builder: (ctx) => _QuickCaptureDialog(state: state),
  );
}

class _QuickCaptureDialog extends StatefulWidget {
  const _QuickCaptureDialog({required this.state});

  final WorkspaceState state;

  @override
  State<_QuickCaptureDialog> createState() => _QuickCaptureDialogState();
}

class _QuickCaptureDialogState extends State<_QuickCaptureDialog> {
  final TextEditingController _ctrl = TextEditingController();
  String? _overrideKind;
  bool _attachActiveContext = true;

  @override
  void dispose() {
    _ctrl.dispose();
    super.dispose();
  }

  /// 确定性 `Capturable` 意图识别演示（003 §三：不依赖大模型即可给出建议）。
  String _inferredKind(String text) {
    final s = text.trim();
    if (s.isEmpty) return 'note';
    if (RegExp(r'^(待办|todo|TODO|记得|去|买)').hasMatch(s)) return 'todo';
    if (RegExp(r'(¥|\$|元|块|午饭|晚饭|拉面|机票|酒店|花了)').hasMatch(s) &&
        RegExp(r'\d').hasMatch(s)) {
      return 'expense';
    }
    if (RegExp(r'(手冲|冲煮|粉水比|水温|豆子|V60|咖啡)').hasMatch(s)) {
      return 'coffee';
    }
    return 'note';
  }

  String get _selectedKind => _overrideKind ?? _inferredKind(_ctrl.text);

  void _submit() {
    final text = _ctrl.text.trim();
    if (text.isEmpty) return;
    final created = widget.state.quickCapture(
      rawText: text,
      kind: _selectedKind,
      attachActiveContext: _attachActiveContext,
    );
    Navigator.of(context).pop();
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        behavior: SnackBarBehavior.floating,
        width: 360,
        content: Text(
          '已记入「${created.title}」'
          '${created.contextIds.isNotEmpty ? ' · 已归入活跃情景' : ''}',
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final query = _ctrl.text.trim().toLowerCase();
    final matchedScenes = widget.state.scenes
        .where((s) =>
            query.isEmpty ||
            s.title.toLowerCase().contains(query) ||
            s.subtitle.toLowerCase().contains(query))
        .take(4)
        .toList();
    final activeCtx = widget.state.activeContext;

    return Dialog(
      insetPadding: const EdgeInsets.symmetric(horizontal: 20, vertical: 36),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 560),
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              SynapTextField(
                controller: _ctrl,
                autofocus: true,
                prefixIcon: Icons.bolt_rounded,
                hintText: '输入任意内容（如“午饭 48”“待办 订车票”“手冲耶加雪菲”）或跳转场景…',
                onChanged: (_) => setState(() {}),
                onSubmitted: (_) => _submit(),
              ),
              const SizedBox(height: 12),

              // Capturable 识别类型选择
              Row(
                children: [
                  Text('识别为', style: t.textStyle(SynapTextRole.caption)),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final (k, label, icon) in const [
                          ('note', '随手记', Icons.sticky_note_2_outlined),
                          ('todo', '待办', Icons.check_circle_outline_rounded),
                          ('expense', '支出', Icons.payments_outlined),
                          ('coffee', '咖啡冲煮', Icons.coffee_outlined),
                        ])
                          SynapBadge(
                            label: label,
                            icon: icon,
                            tone: _selectedKind == k
                                ? SynapTone.accent
                                : SynapTone.neutral,
                            onTap: () => setState(() => _overrideKind = k),
                          ),
                      ],
                    ),
                  ),
                ],
              ),

              if (activeCtx != null) ...[
                const SizedBox(height: 10),
                Row(
                  children: [
                    SynapCheckbox(
                      value: _attachActiveContext,
                      onChanged: (v) => setState(() => _attachActiveContext = v),
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        '自动归入活跃情景：${activeCtx.title}',
                        style: t.textStyle(SynapTextRole.caption)
                            .copyWith(color: t.textSecondary),
                      ),
                    ),
                  ],
                ),
              ],

              const SizedBox(height: 12),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  SynapButton(
                    label: '取消',
                    kind: SynapButtonKind.ghost,
                    compact: true,
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                  const SizedBox(width: 8),
                  SynapButton(
                    label: '记下来 (Enter)',
                    icon: Icons.keyboard_return_rounded,
                    kind: SynapButtonKind.primary,
                    compact: true,
                    onPressed: _ctrl.text.trim().isEmpty ? null : _submit,
                  ),
                ],
              ),

              if (matchedScenes.isNotEmpty) ...[
                const SizedBox(height: 14),
                const SynapDivider(),
                const SizedBox(height: 10),
                Text('或直接切换场景', style: t.sectionLabelStyle),
                const SizedBox(height: 6),
                for (final s in matchedScenes)
                  SynapNavTile(
                    icon: s.icon,
                    dotColor: s.dotColor,
                    label: s.title,
                    selected: widget.state.activeSceneId == s.id,
                    compact: true,
                    trailing: Text(
                      s.isContext ? '情景' : '场景',
                      style: t.textStyle(SynapTextRole.caption),
                    ),
                    onTap: () {
                      widget.state.selectScene(s.id);
                      Navigator.of(context).pop();
                    },
                  ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

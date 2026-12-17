import 'package:flutter/material.dart';

import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';

/// 从服务器模型列表中挑选一个模型名。
class ModelPickerDialog extends StatefulWidget {
  const ModelPickerDialog({
    super.key,
    required this.models,
    required this.initialModel,
  });

  final List<String> models;
  final String initialModel;

  @override
  State<ModelPickerDialog> createState() => _ModelPickerDialogState();
}

class _ModelPickerDialogState extends State<ModelPickerDialog> {
  final TextEditingController _searchCtrl = TextEditingController();
  String _query = '';

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final q = _query.trim().toLowerCase();
    final filtered = q.isEmpty
        ? widget.models
        : widget.models.where((m) => m.toLowerCase().contains(q)).toList();

    return Dialog(
      backgroundColor: Colors.transparent,
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 460, maxHeight: 520),
        child: SynapSurface(
          padding: const EdgeInsets.all(18),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Icon(Icons.memory_rounded, size: 18, color: t.accent),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      '选择模型 (${filtered.length}/${widget.models.length})',
                      style: t.textStyle(SynapTextRole.subtitle),
                    ),
                  ),
                  IconButton(
                    icon: Icon(
                      Icons.close_rounded,
                      size: 18,
                      color: t.textMuted,
                    ),
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
              const SizedBox(height: 10),
              SynapTextField(
                controller: _searchCtrl,
                prefixIcon: Icons.search_rounded,
                hintText: '搜索模型名称…',
                autofocus: true,
                onChanged: (v) => setState(() => _query = v),
              ),
              const SizedBox(height: 10),
              Expanded(
                child: filtered.isEmpty
                    ? Center(
                        child: Text(
                          '没有匹配的模型',
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      )
                    : ListView.separated(
                        itemCount: filtered.length,
                        separatorBuilder: (_, __) => const SizedBox(height: 2),
                        itemBuilder: (context, index) {
                          final model = filtered[index];
                          final selected = model == widget.initialModel;
                          return SynapNavTile(
                            icon: selected
                                ? Icons.check_circle_rounded
                                : Icons.circle_outlined,
                            label: model,
                            selected: selected,
                            compact: true,
                            onTap: () => Navigator.of(context).pop(model),
                          );
                        },
                      ),
              ),
              const SizedBox(height: 10),
              Row(
                mainAxisAlignment: MainAxisAlignment.end,
                children: [
                  SynapButton(
                    label: '取消',
                    kind: SynapButtonKind.secondary,
                    compact: true,
                    onPressed: () => Navigator.of(context).pop(),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }
}

part of '../live_host_views.dart';

class _LiveTraitCard extends StatelessWidget {
  const _LiveTraitCard({
    required this.traitId,
    required this.traitDef,
    required this.value,
    required this.onOpenEntity,
  });

  final String traitId;
  final Map<String, dynamic>? traitDef;
  final dynamic value;
  final ValueChanged<String> onOpenEntity;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final doc = traitDef?['doc'];
    final header = doc is String && doc.isNotEmpty ? doc : traitId;

    // 与正文同列平铺：它是同一条记录的补充，不是另一张卡。
    return Padding(
      padding: const EdgeInsets.symmetric(
        horizontal: SynapLayout.inset,
        vertical: 6,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(header, style: t.textStyle(SynapTextRole.caption)),
              ),
              if (header != traitId) ...[
                const SizedBox(width: 12),
                SynapBadge(label: traitId, plain: true),
              ],
            ],
          ),
          const SizedBox(height: 10),
          if (value is Map && value.containsKey('error'))
            Text(
              '抽取失败：${value['error']}',
              style: t
                  .textStyle(SynapTextRole.caption)
                  .copyWith(color: t.danger),
            )
          else if (value is Map)
            for (final k in value.keys.map((e) => '$e').toList()..sort())
              Padding(
                padding: const EdgeInsets.only(bottom: 6),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    SizedBox(
                      width: 104,
                      child: Padding(
                        padding: const EdgeInsets.only(top: 3),
                        child: Text(
                          fieldLabel(traitId, k),
                          style: t.textStyle(SynapTextRole.caption),
                        ),
                      ),
                    ),
                    Expanded(
                      child: _SynapValueWidget(
                        value: value[k],
                        onOpenEntity: onOpenEntity,
                      ),
                    ),
                  ],
                ),
              )
          else
            _SynapValueWidget(value: value, onOpenEntity: onOpenEntity),
        ],
      ),
    );
  }
}

/// 011 规范值渲染：支持 `$ref` 胶囊跳转、`$hlc` 时间格式化、标量、列表与嵌套 Map。
class _SynapValueWidget extends StatelessWidget {
  const _SynapValueWidget({required this.value, required this.onOpenEntity});

  final dynamic value;
  final ValueChanged<String> onOpenEntity;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final v = value;
    if (v == null) return Text('-', style: t.textStyle(SynapTextRole.caption));
    if (v is bool) {
      return SynapBadge(
        label: v ? '是' : '否',
        tone: v ? SynapTone.ok : SynapTone.neutral,
      );
    }
    if (v is num) {
      return Text(
        '$v',
        style: t
            .textStyle(SynapTextRole.body)
            .copyWith(fontFeatures: const [FontFeature.tabularFigures()]),
      );
    }
    if (v is String) {
      return SelectableText(v, style: t.textStyle(SynapTextRole.body));
    }
    if (isTypedRef(v)) {
      final ref = refIdOf(v)!;
      return SynapBadge(
        label: '记录 ${shortId(ref)}…',
        icon: Icons.link_rounded,
        tone: SynapTone.accent,
        onTap: () => onOpenEntity(ref),
      );
    }
    if (isHlc(v)) {
      final ms = (v[r'$hlc'] as List).first;
      if (ms is int) {
        return Text(formatTime(ms), style: t.textStyle(SynapTextRole.body));
      }
    }
    if (v is List) {
      if (v.isEmpty) {
        return Text('空列表', style: t.textStyle(SynapTextRole.caption));
      }
      if (v.every((e) => e is String)) {
        return Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final s in v.cast<String>())
              SynapBadge(label: s, tone: SynapTone.neutral),
          ],
        );
      }
      if (v.every(isTypedRef)) {
        return Wrap(
          spacing: 6,
          runSpacing: 6,
          children: [
            for (final e in v)
              _SynapValueWidget(value: e, onOpenEntity: onOpenEntity),
          ],
        );
      }
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (final item in v.take(6))
            Padding(
              padding: const EdgeInsets.only(bottom: 4),
              child: _SynapValueWidget(value: item, onOpenEntity: onOpenEntity),
            ),
          if (v.length > 6)
            Text(
              '…还有 ${v.length - 6} 项',
              style: t.textStyle(SynapTextRole.caption),
            ),
        ],
      );
    }
    return SelectableText('$v', style: t.textStyle(SynapTextRole.code));
  }
}

/// 详情页各段的小标题，与正文左缘对齐。
class _SectionLabel extends StatelessWidget {
  const _SectionLabel(this.text);
  final String text;

  @override
  Widget build(BuildContext context) => Padding(
    padding: const EdgeInsets.symmetric(horizontal: SynapLayout.inset),
    child: Text(text, style: SynapTokens.of(context).sectionLabelStyle),
  );
}

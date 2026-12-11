import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_file_dialog/flutter_file_dialog.dart';
import 'package:flutter/material.dart';

import '../backend/live_session.dart';
import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'plugin_review_dialog.dart';

enum _Kind {
  schemas('数据类型'),
  traits('能力'),
  components('组件'),
  implementations('能力实现'),
  projections('投影'),
  views('视图');

  const _Kind(this.label);
  final String label;
}

typedef _Definition = ({_Kind kind, String id, Map<String, dynamic> row});

class PluginCatalogPane extends StatefulWidget {
  const PluginCatalogPane({super.key, required this.session});
  final LiveSessionController session;

  @override
  State<PluginCatalogPane> createState() => _PluginCatalogPaneState();
}

class _PluginCatalogPaneState extends State<PluginCatalogPane> {
  final _search = TextEditingController();
  String? _plugin;
  bool _all = false;
  bool _busy = false;
  String? _message;
  String get _vault => widget.session.mode == BackendMode.localFfi
      ? widget.session.localVaultDir
      : widget.session.nodeUrl;

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  Future<void> _run(Future<void> Function() action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      await action();
    } catch (error) {
      if (mounted) setState(() => _message = error.toString());
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _review(
    PluginManagement management,
    String title,
    Future<Map<String, dynamic>> Function(String) stage,
  ) async {
    final applied = await showDialog<bool>(
      context: context,
      barrierDismissible: false,
      builder: (_) => PluginReviewDialog(
        management: management,
        title: title,
        vault: _vault,
        stage: stage,
      ),
    );
    if (applied != true || !mounted) return;
    try {
      await widget.session.refreshCatalog();
      if (mounted) {
        setState(() {
          _message = '已应用到当前库';
          if (!widget.session.plugins.any((p) => p['id'] == _plugin)) {
            _plugin = null;
          }
        });
      }
    } catch (error) {
      if (mounted) setState(() => _message = '已应用，目录刷新失败：$error');
    }
  }

  Future<void> _install(PluginManagement management) => _run(() async {
    final file = await openFile();
    if (file == null || !mounted) return;
    final source = utf8.decode(await file.readAsBytes());
    if (!mounted) return;
    await _review(
      management,
      '安装预览 · ${file.name}',
      (draft) => management.stagePlugin(draft, source),
    );
  });

  Future<void> _export(PluginManagement management, String id) =>
      _run(() async {
        final source = await management.pluginSource(id);
        if (!mounted) return;
        final name =
            '${id.replaceAll(RegExp(r'[<>:"/\\|?*\x00-\x1f]'), '_')}.lua';
        final bytes = utf8.encode(source);
        if (!kIsWeb &&
            (defaultTargetPlatform == TargetPlatform.android ||
                defaultTargetPlatform == TargetPlatform.iOS)) {
          final path = await FlutterFileDialog.saveFile(
            params: SaveFileDialogParams(data: bytes, fileName: name),
          );
          if (path == null) return;
        } else {
          final location = await getSaveLocation(suggestedName: name);
          if (location == null) return;
          await XFile.fromData(
            bytes,
            name: name,
            mimeType: 'text/plain',
          ).saveTo(location.path);
        }
        if (mounted) setState(() => _message = '已导出 $id 的插件源码');
      });

  void _navigate({String? plugin, bool all = false}) {
    setState(() {
      _plugin = plugin;
      _all = all;
      _message = null;
      _search.clear();
    });
  }

  @override
  Widget build(BuildContext context) {
    final session = widget.session;
    final catalog = session.catalog;
    final backend = session.backend;
    final management = backend is PluginManagement
        ? backend as PluginManagement
        : null;
    if (!session.isLive) return const Text('连接本地库或远端节点后，可以查看、导出和安装插件。');
    if (catalog == null || backend == null) {
      if (session.connecting) return const LinearProgressIndicator();
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(session.error ?? '尚未连接到库'),
          SynapButton(label: '重新连接', onPressed: session.connect),
        ],
      );
    }
    final t = SynapTokens.of(context);
    final rows = <_Definition>[
      for (final kind in _Kind.values)
        for (final row
            in (catalog[kind.name] as List? ?? [])
                .whereType<Map<String, dynamic>>())
          (kind: kind, id: (row['id'] ?? row['name']) as String, row: row),
    ];
    final query = _search.text.trim().toLowerCase();
    final browsing = _plugin != null || _all;
    final selected = rows
        .where(
          (def) =>
              (_all || def.row['plugin'] == _plugin) &&
              (query.isEmpty ||
                  [
                    def.id,
                    def.row['label'],
                    def.row['doc'],
                    def.row['plugin'],
                  ].join(' ').toLowerCase().contains(query)),
        )
        .toList();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (browsing)
          Align(
            alignment: Alignment.centerLeft,
            child: SynapButton(
              icon: Icons.arrow_back,
              kind: SynapButtonKind.ghost,
              compact: true,
              label: '插件列表',
              onPressed: _busy ? null : () => _navigate(),
            ),
          ),
        Text(
          _all ? '全部定义' : _plugin ?? '已安装插件 · ${session.plugins.length}',
          style: t.textStyle(SynapTextRole.subtitle),
        ),
        Text(_vault, style: t.textStyle(SynapTextRole.caption)),
        const SizedBox(height: 12),
        Wrap(
          spacing: 8,
          runSpacing: 8,
          children: [
            if (!browsing) ...[
              SynapButton(
                icon: Icons.add,
                label: '从文件安装',
                kind: SynapButtonKind.primary,
                onPressed: _busy || management == null
                    ? null
                    : () => _install(management),
              ),
              SynapButton(
                label: '全部定义',
                icon: Icons.search,
                onPressed: _busy ? null : () => _navigate(all: true),
              ),
              SynapButton(
                label: '刷新',
                compact: true,
                kind: SynapButtonKind.ghost,
                onPressed: _busy ? null : () => _run(session.refreshCatalog),
              ),
            ] else if (_plugin case final id?)
              SynapButton(
                label: '导出插件',
                icon: Icons.file_download_outlined,
                onPressed: _busy || management == null
                    ? null
                    : () => _export(management, id),
              ),
          ],
        ),
        if (_message != null)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 8),
            child: SelectableText(_message!),
          ),
        const SizedBox(height: 12),
        if (!browsing) ...[
          if ((catalog['issues'] as List? ?? []).isNotEmpty)
            ExpansionTile(
              title: Text('库诊断 · ${(catalog['issues'] as List).length}'),
              children: [
                for (final issue in catalog['issues'])
                  ListTile(
                    title: Text('${issue['subject']}'),
                    subtitle: Text('${issue['message']}'),
                  ),
              ],
            ),
          for (final p in session.plugins) _pluginRow(p, rows),
        ] else ...[
          if (_plugin != null)
            for (final p in session.plugins.where((p) => p['id'] == _plugin))
              for (final old in (p['versions'] as List? ?? []).where(
                (v) => v['deprecated'] == true,
              ))
                SelectableText(
                  "旧修订 ${old['version']} · ${old['entities']} 条记录仍在使用",
                ),
          SynapTextField(
            controller: _search,
            hintText: '搜索定义名称或说明',
            prefixIcon: Icons.search,
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: 12),
          if (selected.isEmpty) Text(query.isEmpty ? '暂无定义' : '没有匹配的定义'),
          for (final kind in _Kind.values)
            if (selected.any((d) => d.kind == kind)) ...[
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 6),
                child: Text(kind.label, style: t.sectionLabelStyle),
              ),
              for (final def in selected.where((d) => d.kind == kind))
                ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  title: Text(def.id),
                  subtitle: _subtitle(def),
                  trailing: const Icon(Icons.chevron_right),
                  onTap: _busy
                      ? null
                      : () => _run(() => _detail(backend, management, def)),
                ),
            ],
        ],
      ],
    );
  }

  Widget _pluginRow(Map<String, dynamic> p, List<_Definition> rows) {
    final id = p['id'] as String;
    final defs = rows.where((def) => def.row['plugin'] == id);
    final counts = [
      for (final kind in _Kind.values)
        if (defs.any((def) => def.kind == kind))
          '${defs.where((def) => def.kind == kind).length} ${kind.label}',
    ];
    final older = (p['versions'] as List? ?? []).any(
      (v) => v['deprecated'] == true,
    );
    return ListTile(
      contentPadding: EdgeInsets.zero,
      leading: const Icon(Icons.extension_outlined),
      title: Text(id),
      subtitle: Text([...counts, if (older) '有记录使用旧修订'].join(' · ')),
      trailing: const Icon(Icons.chevron_right),
      onTap: _busy ? null : () => _navigate(plugin: id),
    );
  }

  Widget? _subtitle(_Definition def) {
    final text = switch (def.kind) {
      _Kind.schemas => "${def.row['entities'] ?? 0} 条记录",
      _Kind.views => [
        def.row['label'],
        def.row['slot'],
        ...(def.row['density'] as List? ?? []),
      ].whereType<String>().join(' · '),
      _Kind.projections => "来源 · ${def.row['from']}",
      _ => def.row['doc'] as String? ?? '',
    };
    return text.isEmpty
        ? null
        : Text(text, maxLines: 2, overflow: TextOverflow.ellipsis);
  }

  Future<void> _detail(
    SynapBackend backend,
    PluginManagement? management,
    _Definition def,
  ) async {
    final detail = switch (def.kind) {
      _Kind.schemas => await backend.schemaInfo(def.id),
      _Kind.traits => await backend.traitInfo(def.id),
      _Kind.projections => await backend.projectionInfo(def.id),
      _Kind.views => await backend.viewInfo(def.id),
      _Kind.components when management != null =>
        await management.componentInfo(def.id),
      _ => def.row,
    };
    if (!mounted) return;
    final remove = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        scrollable: true,
        title: Text(def.id),
        content: _DefinitionDetail(detail),
        actions: [
          if (def.kind == _Kind.views && management != null)
            SynapButton(
              label: '移除视图…',
              kind: SynapButtonKind.danger,
              onPressed: () => Navigator.pop(context, true),
            ),
          SynapButton(label: '关闭', onPressed: () => Navigator.pop(context)),
        ],
      ),
    );
    if (remove == true && mounted && management != null) {
      await _review(
        management,
        '移除视图 · ${def.id}',
        (draft) => management.stageRemoveView(draft, def.id),
      );
    }
  }
}

class _DefinitionDetail extends StatelessWidget {
  const _DefinitionDetail(this.detail);
  final Map<String, dynamic> detail;

  static const labels = {
    'plugin': '所属插件',
    'doc': '说明',
    'entities': '记录数',
    'fields': '字段',
    'components': '组件',
    'traits': '能力',
    'construct': '构造参数',
    'read': '读取字段',
    'write': '写入方法',
    'from': '数据来源',
    'slot': '显示位置',
    'density': '显示密度',
    'match': '匹配条件',
    'label': '显示名称',
    'schema': '数据类型',
    'trait': '能力',
    'methods': '方法',
    'revision': '修订',
  };

  @override
  Widget build(BuildContext context) {
    return SizedBox(
      width: 440,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          for (final e in labels.entries)
            if (detail[e.key] case final value?
                when value != '' &&
                    !(value is Iterable && value.isEmpty) &&
                    !(value is Map && value.isEmpty))
              Padding(
                padding: const EdgeInsets.only(bottom: 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      e.value,
                      style: Theme.of(context).textTheme.labelSmall,
                    ),
                    SelectableText(
                      _display(
                        e.key == 'construct' && value is Map
                            ? value['args']
                            : value,
                      ),
                    ),
                  ],
                ),
              ),
          if (detail['render'] != null)
            ExpansionTile(
              title: const Text('视图结构'),
              children: [
                SelectableText(
                  const JsonEncoder.withIndent('  ').convert(detail['render']),
                ),
              ],
            ),
        ],
      ),
    );
  }

  String _display(dynamic value) {
    if (value is Map) {
      return value.entries
          .where((e) => e.value != null)
          .map(
            (e) =>
                '${e.key}  ${e.value is Map ? jsonEncode(e.value) : _display(e.value)}',
          )
          .join('\n');
    }
    if (value is List) return value.join(' · ');
    return '$value';
  }
}
